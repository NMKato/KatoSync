// Created by Nikolas Kato on 27.12.2026
//! Both ends of a connection with real signatures, in virtual time.
use super::super::project_contract::{FileAnswer, Page, RunAnswer, RunInfo, RunState};
use super::*;
use crate::mesh_rc67_presence_qa::READ_ONLY_NAMES;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer};
use serde_json::json;
use std::cell::{Cell, RefCell};
use tokio::{io::DuplexStream, time::sleep};
use tokio_tungstenite::tungstenite::protocol::Role;

const START: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const KID: &str = "rc70_server_pinned_qa_01";
const READ: &str = "katosync_read_file";

thread_local! {
    /// Work that was dropped before it had finished. Every test runs in its own thread.
    static DROPPED: Cell<u32> = const { Cell::new(0) };
}
struct Unfinished(bool);
impl Drop for Unfinished {
    fn drop(&mut self) {
        DROPPED.set(DROPPED.get() + u32::from(self.0));
    }
}

struct App {
    began: Instant,
    jump: Cell<u64>,
    signed_out: Cell<bool>,
    removed: Cell<bool>,
    confirmed: RefCell<Vec<(u64, u64)>>,
    readings: RefCell<Vec<Reading>>,
}
impl App {
    fn time(&self) -> u64 {
        START + self.began.elapsed().as_millis() as u64
    }
}
impl Host for &App {
    fn now(&self) -> Result<u64, String> {
        Ok(self.time() + self.jump.get())
    }
    fn current(&self) -> Result<(), String> {
        if self.signed_out.get() {
            return Err("REMOTE_MCP_OWNER_CHANGED".into());
        }
        Ok(())
    }
    fn confirmed(&self, now: u64, expires: u64) -> Result<(), String> {
        self.confirmed.borrow_mut().push((now, expires));
        Ok(())
    }
    fn available(&self, _: &ApprovedProject) -> bool {
        !self.removed.get()
    }
    fn answered(&self, reading: Reading) {
        self.readings.borrow_mut().push(reading);
    }
    /// The path says how long the work takes: "7000" are seven seconds.
    fn work(
        &self,
        _: &ApprovedProject,
        call: Call,
        budget: Budget,
    ) -> impl Future<Output = Result<Answer, Failure>> + Send + 'static {
        async move {
            let mut unfinished = Unfinished(true);
            let path = call.subject().to_owned();
            let text = match path.as_str() {
                "large" => "x".repeat(70_000),
                "panic" => panic!("on purpose"),
                "missing" => return Err(Failure::PathNotFound),
                "run" => "fertig".into(),
                time => {
                    sleep(Duration::from_millis(time.parse().unwrap())).await;
                    "Grüße 🦊\u{2028}\t\"\\\u{1}".into()
                }
            };
            assert!(!budget.stop.load(Ordering::Relaxed));
            unfinished.0 = false;
            let page = Page {
                text,
                start_line: 1,
                lines: 1,
                total_lines: 1,
                shortened: false,
            };
            if path == "run" {
                let run = RunInfo {
                    run_id: Uuid::nil(),
                    command_id: "npm-test".into(),
                    state: RunState::Finished,
                    exit_code: Some(0),
                    ago: 2,
                    seconds: 1,
                };
                return Ok(Answer::Run(RunAnswer {
                    run,
                    first_line: 1,
                    page,
                    protected: 0,
                }));
            }
            Ok(Answer::ReadFile(FileAnswer {
                path,
                bytes: 3,
                sha256: None,
                page,
                protected: 1,
            }))
        }
    }
}

struct Connector<'a> {
    app: &'a App,
    socket: WebSocketStream<DuplexStream>,
    ticket: &'a Ticket,
    key: SigningKey,
    device: SigningKey,
    sequence: u64,
    device_sequence: u64,
    /// When the device showed that it is present.
    heartbeats: Vec<u64>,
}
impl Connector<'_> {
    fn sign(&self, frame: &Value) -> String {
        let header = json!({"alg":"EdDSA","kid":KID,"typ":"katosync-rc67-duplex-relay+jws"});
        let [header, payload] = [&header, frame].map(|v| URL_SAFE_NO_PAD.encode(v.to_string()));
        let signature = self.key.sign(format!("{header}.{payload}").as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        format!("{header}.{payload}.{signature}")
    }
    fn frame(&mut self, kind: &str, request: &str, body: Value) -> Value {
        self.sequence += 1;
        let (ticket, now) = (self.ticket, self.app.time());
        json!({
            "version":1,"direction":"cloud_to_device","kind":kind,"ownerId":ticket.owner_id,
            "tenantId":ticket.tenant_id,"grantId":ticket.grant_id,"deviceId":ticket.device_id,
            "sessionId":ticket.session_id,"requestId":request,"sequence":self.sequence,
            "issuedAtMs":now,"expiresAtMs":now+15_000,"body":body
        })
    }
    async fn send(&mut self, text: String) {
        self.socket.send(Message::Text(text)).await.unwrap();
    }
    fn question(&mut self, path: &str) -> Value {
        let body = json!({
            "toolName":READ,"projectId":"katosync","oauthClientId":self.ticket.oauth_client_id,
            "arguments":{"path":path,"startLine":1,"maxLines":500},
            "authorityRevision":self.ticket.authority_revision
        });
        self.frame("tool.request", &Uuid::new_v4().to_string(), body)
    }
    async fn ask(&mut self, path: &str) -> Value {
        let question = self.question(path);
        self.send(self.sign(&question)).await;
        question["requestId"].clone()
    }
    /// The next message with a valid signature and sequence, or `None` at the end.
    async fn read(&mut self) -> Option<Value> {
        let Some(Ok(Message::Text(text))) = self.socket.next().await else {
            return None;
        };
        let (signed, signature) = text.rsplit_once('.').unwrap();
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
        let signature = Signature::from_slice(&signature).unwrap();
        let device = self.device.verifying_key();
        device.verify_strict(signed.as_bytes(), &signature).unwrap();
        let payload = signed.split_once('.').unwrap().1;
        let payload = URL_SAFE_NO_PAD.decode(payload).unwrap();
        let frame: Value = serde_json::from_slice(&payload).unwrap();
        // The connector compares the text with its own way of writing the same JSON.
        assert_eq!(payload.len(), frame.to_string().len());
        let issued = frame["issuedAtMs"].as_u64().unwrap();
        // A script may read a message a little later.
        assert!((0..5_000).contains(&(self.app.time() - issued)));
        assert_eq!(frame["expiresAtMs"], issued + 15_000);
        assert_eq!(frame["sessionId"], json!(self.ticket.session_id));
        let sequence = frame["sequence"].as_u64().unwrap();
        assert!(sequence > self.device_sequence);
        self.device_sequence = sequence;
        Some(frame)
    }
    async fn confirm(&mut self, frame: &Value) {
        let sequence = &frame["sequence"];
        let packet = if frame["kind"] == "presence.heartbeat" {
            self.heartbeats.push(self.app.time());
            let body = json!({"type":"rc70.presence.accepted",
                "challengeId":self.ticket.challenge_id,"acceptedSequence":sequence});
            let proof = self.frame("mesh.notice", &Uuid::new_v4().to_string(), body);
            json!({"type":"rc69.presence.accepted","sessionId":self.ticket.session_id,
                "acceptedSequence":sequence,"expiresAtMs":self.app.time()+15_000,
                "nativeToolNames":frame["body"]["nativeToolNames"],"remoteExecutionAllowed":false,
                "serverProofJws":self.sign(&proof),"serverKid":KID})
        } else {
            let id = frame["requestId"].as_str().unwrap();
            let body = json!({"type":"rc70.result.accepted","requestId":id,
                "acceptedSequence":sequence});
            let proof = self.frame("mesh.notice", id, body);
            json!({"type":"rc69.result.accepted","requestId":id,"acceptedSequence":sequence,
                "serverProofJws":self.sign(&proof),"serverKid":KID})
        };
        self.send(packet.to_string()).await;
    }
    /// The next answer. Heartbeats on the way are confirmed.
    async fn answer(&mut self) -> Option<Value> {
        loop {
            let frame = self.read().await?;
            if frame["kind"] != "presence.heartbeat" {
                return Some(frame);
            }
            self.confirm(&frame).await;
        }
    }
    /// Asks and returns what came back: the text of an answer or its error.
    async fn outcome(&mut self, path: &str) -> String {
        let id = self.ask(path).await;
        self.outcome_of(id).await
    }
    async fn outcome_of(&mut self, id: Value) -> String {
        let answer = self.answer().await.unwrap();
        assert_eq!(
            (&answer["kind"], &answer["requestId"]),
            (&json!("tool.result"), &id)
        );
        self.confirm(&answer).await;
        let body = &answer["body"];
        assert_eq!(body["toolName"], READ);
        let (text, status) = match &body["error"] {
            Value::Null => (&body["result"]["text"], "completed"),
            error => (error, "failed"),
        };
        assert_eq!(
            (&body["status"], body.as_object().unwrap().len()),
            (&json!(status), 3)
        );
        text.as_str().unwrap().into()
    }
}

/// A ticket for `length` milliseconds that is renewed after `readmit`.
fn ticket(readmit: u64, length: u64) -> Ticket {
    let id = Uuid::new_v4;
    serde_json::from_value(json!({
        "version":1,"protocol":"rc67-beta-native-v1","ownerId":id(),"tenantId":id(),
        "grantId":id(),"deviceId":id(),"sessionId":id(),"ticket":"b".repeat(64),
        "challengeId":id(),"deviceKeyId":"registered-device-key-01","revokeEpoch":3,
        "ticketExpiresAtMs":START+30_000,"expiresAtMs":START+length,"readmitAtMs":START+readmit,
        "route":"/api/device-relay/socket","remoteExecutionAllowed":false,"projectTools":true,
        "nativeToolNames":["katosync_list_projects","katosync_later","katosync_git_status",READ],
        "admittedProjectIds":["katosync"],"oauthClientId":id(),"authorityRevision":"ab".repeat(32)
    }))
    .unwrap()
}

/// Runs the connection against a script and returns how it ended, and when.
async fn connect(
    ticket: Ticket,
    script: impl AsyncFnOnce(&App, &mut Connector<'_>),
) -> (Result<(), String>, u64, App) {
    let [key, device] = [23, 19].map(|seed| SigningKey::from_bytes(&[seed; 32]));
    let app = App {
        began: Instant::now(),
        jump: Cell::new(0),
        signed_out: Cell::new(false),
        removed: Cell::new(false),
        confirmed: RefCell::default(),
        readings: RefCell::default(),
    };
    let pin = PinnedServerContext {
        kid: KID,
        verifying_key: key.verifying_key(),
        owner_id: ticket.owner_id,
        tenant_id: ticket.tenant_id,
        grant_id: ticket.grant_id,
        device_id: ticket.device_id,
        session_id: ticket.session_id,
    };
    let registry = json!({"schemaVersion":1,"projects":[
        {"id":"katosync","rootPath":std::env::temp_dir(),"focus":{"status":"active"}}]});
    let projects = git_status::approve_projects(&registry, &["katosync".into()]).unwrap();
    let (near, far) = tokio::io::duplex(1 << 20);
    let near = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
    let mut connector = Connector {
        app: &app,
        socket: WebSocketStream::from_raw_socket(far, Role::Server, None).await,
        ticket: &ticket,
        key,
        device: device.clone(),
        sequence: 1,
        device_sequence: 0,
        heartbeats: Vec::new(),
    };
    let session = Session {
        host: &app,
        client: ticket.oauth_client_id.unwrap(),
        ticket: &ticket,
        pin: &pin,
        key: &device,
        projects: &projects,
    };
    let device = async {
        let end = run(session, near, 1).await;
        (end, app.time() - START)
    };
    let ((end, at), ()) = tokio::join!(device, async {
        script(&app, &mut connector).await;
        drop(connector);
    });
    (end, at, app)
}
fn failed(code: &str) -> Result<(), String> {
    Err(code.into())
}

#[tokio::test(start_paused = true)]
async fn stays_present_until_it_is_time_for_a_new_ticket() {
    let script = async |app: &App, connector: &mut Connector<'_>| {
        let first = connector.read().await.unwrap();
        assert_eq!(app.time(), START);
        // Only what this app knows, in the order of the ticket.
        assert_eq!(
            first["body"]["nativeToolNames"],
            json!(["katosync_git_status", READ])
        );
        assert_eq!(first["body"]["revokeEpoch"], 3);
        connector.confirm(&first).await;
        assert!(connector.answer().await.is_none());
        assert_eq!(connector.heartbeats.len(), 14 * 60 / 5);
        for pair in connector.heartbeats.windows(2) {
            assert!((5_000..5_300).contains(&(pair[1] - pair[0])), "{pair:?}");
        }
    };
    let (end, at, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
    assert_eq!(end, Ok(()));
    assert!((14 * MINUTE..14 * MINUTE + 1_100).contains(&at), "{at}");
    let confirmed = app.confirmed.borrow();
    assert_eq!(confirmed.len(), 14 * 60 / 5);
    assert_eq!(confirmed[0], (START, START + 15_000));
}

#[tokio::test(start_paused = true)]
async fn answers_a_long_question_without_missing_a_heartbeat() {
    let script = async |app: &App, connector: &mut Connector<'_>| {
        sleep(Duration::from_secs(3)).await;
        let answer = connector.outcome("9000").await;
        assert_eq!(answer, "Grüße 🦊\u{2028}\t\"\\\u{1}");
        assert_eq!(app.time(), START + 12_000);
        assert_eq!(connector.outcome("missing").await, "PATH_NOT_FOUND");
        assert_eq!(connector.outcome("run").await, "fertig");
        assert_eq!(connector.heartbeats.len(), 3);
    };
    let (end, _, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
    assert_eq!(end, failed(DISCONNECTED));
    let reading = |subject: &str, error_code| Reading {
        at: START + 12_000,
        tool: READ,
        project_id: "katosync".into(),
        subject: subject.into(),
        error_code,
    };
    assert_eq!(
        *app.readings.borrow(),
        [
            reading("9000", None),
            reading("missing", Some("PATH_NOT_FOUND")),
            // The owner knows the command, not the number of its run.
            reading("npm-test", None)
        ]
    );
    assert_eq!(DROPPED.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn problems_with_one_question_do_not_end_the_connection() {
    let script = async |app: &App, connector: &mut Connector<'_>| {
        for (path, code) in [
            ("large", "LOCAL_ERROR"),
            ("panic", "LOCAL_ERROR"),
            ("../outside", "LOCAL_ERROR"),
        ] {
            assert_eq!(connector.outcome(path).await, code, "{path}");
        }
        let asked = app.time();
        assert_eq!(connector.outcome("60000").await, "TIME_LIMIT");
        // The connector waits for 14 seconds.
        assert_eq!(app.time() - asked, 10_500);

        let mut late = connector.question("1");
        for key in ["issuedAtMs", "expiresAtMs"] {
            late[key] = json!(late[key].as_u64().unwrap() - 12_100);
        }
        connector.send(connector.sign(&late)).await;
        assert_eq!(
            connector.outcome_of(late["requestId"].clone()).await,
            "TIME_LIMIT"
        );

        let id = connector.ask("2000").await;
        sleep(Duration::from_secs(1)).await;
        app.removed.set(true);
        assert_eq!(connector.outcome_of(id).await, "PROJECT_UNAVAILABLE");
        // Work on a project that is already gone does not even start.
        let asked = app.time();
        assert_eq!(connector.outcome("9000").await, "PROJECT_UNAVAILABLE");
        assert_eq!(app.time(), asked);
        app.removed.set(false);
        assert_ne!(connector.outcome("1").await, "PROJECT_UNAVAILABLE");
    };
    let (end, _, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
    assert_eq!(end, failed(DISCONNECTED));
    assert_eq!(app.readings.borrow().len(), 8);
}

#[tokio::test(start_paused = true)]
async fn a_new_question_ends_the_work_on_an_older_one() {
    let script = async |app: &App, connector: &mut Connector<'_>| {
        connector.ask("9000").await;
        sleep(Duration::from_secs(2)).await;
        assert_eq!(DROPPED.get(), 0);
        connector.outcome("1000").await;
        assert_eq!((DROPPED.get(), app.time()), (1, START + 3_000));
    };
    let (_, _, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
    assert_eq!(app.readings.borrow().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn refuses_everything_that_was_not_approved_or_not_signed() {
    let other = json!(Uuid::new_v4());
    let changes: [(&str, Value); 17] = [
        ("/body/projectId", json!("other")),
        // Offered by the connector, but this app has not announced it.
        ("/body/toolName", json!("katosync_later")),
        // Known to this app, but not offered.
        ("/body/toolName", json!("katosync_git_diff")),
        ("/body/oauthClientId", other.clone()),
        ("/body/authorityRevision", json!("cd".repeat(32))),
        ("/ownerId", other.clone()),
        ("/tenantId", other.clone()),
        ("/grantId", other.clone()),
        ("/deviceId", other.clone()),
        ("/sessionId", other),
        ("/requestId", json!("1")),
        ("/sequence", json!(2)),
        ("/version", json!(2)),
        ("/direction", json!("device_to_cloud")),
        ("/kind", json!("mesh.notice")),
        ("/expiresAtMs", json!(START + 15_001)),
        ("/issuedAtMs", json!(START + 6_000)),
    ];
    for (place, value) in changes {
        let script = async |_: &App, connector: &mut Connector<'_>| {
            let first = connector.read().await.unwrap();
            connector.confirm(&first).await;
            let mut question = connector.question("1");
            *question.pointer_mut(place).unwrap() = value.clone();
            if place == "/issuedAtMs" {
                question["expiresAtMs"] = json!(START + 21_000);
            }
            connector.send(connector.sign(&question)).await;
            assert!(connector.answer().await.is_none(), "{place}");
        };
        let (end, at, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
        assert_eq!((end, at), (failed(REJECTED), 0), "{place}");
        assert!(app.readings.borrow().is_empty());
    }
    type Change = fn(&mut Connector<'_>) -> Message;
    let packets: [(Change, &str); 5] = [
        (
            |connector| {
                let question = connector.question("1");
                connector.key = SigningKey::from_bytes(&[24; 32]);
                Message::Text(connector.sign(&question))
            },
            REJECTED,
        ),
        // Its end lies beyond the end of the connection.
        (
            |connector| {
                let question = connector.question("1");
                assert!(connector.ticket.expires_at_ms < question["expiresAtMs"].as_u64().unwrap());
                Message::Text(connector.sign(&question))
            },
            REJECTED,
        ),
        (|_| Message::Binary(b"{}".to_vec()), INVALID),
        (|_| Message::Text(r#"{"type":"other"}"#.into()), INVALID),
        (
            |_| Message::Text(r#"{"type":"rc69.result.accepted","acceptedSequence":1}"#.into()),
            INVALID,
        ),
    ];
    for (index, (packet, code)) in packets.into_iter().enumerate() {
        let script = async |_: &App, connector: &mut Connector<'_>| {
            let message = packet(connector);
            connector.socket.send(message).await.unwrap();
            assert!(connector.answer().await.is_none());
        };
        let length = if index == 1 { 14_000 } else { 15 * MINUTE };
        let (end, at, _) = connect(ticket(length - 5_000, length), script).await;
        assert_eq!((end, at), (failed(code), 0), "{index}");
    }
    assert_eq!(DROPPED.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn every_message_counts_only_once() {
    let question = async |_: &App, connector: &mut Connector<'_>| {
        let question = connector.question("9000");
        for _ in 0..2 {
            connector.send(connector.sign(&question)).await;
        }
        assert!(connector.answer().await.is_none());
    };
    let heartbeat = async |_: &App, connector: &mut Connector<'_>| {
        let first = connector.read().await.unwrap();
        for _ in 0..2 {
            connector.confirm(&first).await;
        }
        assert!(connector.answer().await.is_none());
    };
    let answer = async |_: &App, connector: &mut Connector<'_>| {
        connector.ask("1").await;
        let answer = connector.answer().await.unwrap();
        for _ in 0..2 {
            connector.confirm(&answer).await;
        }
        assert!(connector.answer().await.is_none());
    };
    let new = || ticket(14 * MINUTE, 15 * MINUTE);
    let ends = [
        (connect(new(), question).await, REJECTED),
        (connect(new(), heartbeat).await, INVALID),
        (connect(new(), answer).await, INVALID),
    ];
    for (count, ((end, at, _), code)) in ends.into_iter().enumerate() {
        assert_eq!(end, failed(code), "{count}");
        assert!(at < 100, "{count}: {at}");
    }
}

#[tokio::test(start_paused = true)]
async fn presence_counts_from_the_moment_it_was_sent() {
    let script = async |_: &App, connector: &mut Connector<'_>| {
        let first = connector.read().await.unwrap();
        sleep(Duration::from_secs(2)).await;
        connector.confirm(&first).await;
        connector.read().await;
    };
    let (_, _, app) = connect(ticket(14 * MINUTE, 15 * MINUTE), script).await;
    let confirmed = app.confirmed.borrow();
    assert_eq!(confirmed[0], (START + 2_000, START + 15_000));
}

#[tokio::test(start_paused = true)]
async fn silence_ends_the_connection() {
    let silent = async |_: &App, connector: &mut Connector<'_>| {
        while connector.read().await.is_some() {}
    };
    let (end, at, _) = connect(ticket(14 * MINUTE, 15 * MINUTE), silent).await;
    assert_eq!(end, failed(TIMEOUT));
    assert!((10_000..11_300).contains(&at), "{at}");

    let unconfirmed = async |_: &App, connector: &mut Connector<'_>| {
        connector.ask("1").await;
        while connector.answer().await.is_some() {}
    };
    let (end, at, _) = connect(ticket(14 * MINUTE, 15 * MINUTE), unconfirmed).await;
    assert_eq!(end, failed(TIMEOUT));
    assert!((10_000..11_300).contains(&at), "{at}");
}

#[tokio::test(start_paused = true)]
async fn a_question_at_the_end_is_still_answered() {
    let script = async |_: &App, connector: &mut Connector<'_>| {
        while connector.heartbeats.len() < 12 {
            let frame = connector.read().await.unwrap();
            connector.confirm(&frame).await;
        }
        sleep(Duration::from_secs(4)).await;
        connector.outcome("5000").await;
        // The next question of the same chat follows shortly after the answer.
        sleep(Duration::from_millis(600)).await;
        connector.outcome("1000").await;
        assert!(connector.answer().await.is_none());
    };
    let (end, at, app) = connect(ticket(MINUTE, 2 * MINUTE), script).await;
    assert_eq!((end, app.readings.borrow().len()), (Ok(()), 2));
    assert!((66_500..68_500).contains(&at), "{at}");
}

#[tokio::test(start_paused = true)]
async fn a_chat_that_never_stops_asking_cannot_delay_the_renewal_forever() {
    let script = async |_: &App, connector: &mut Connector<'_>| loop {
        let id = connector.ask("900").await;
        let Some(answer) = connector.answer().await else {
            return;
        };
        assert_eq!(answer["requestId"], id);
        connector.confirm(&answer).await;
    };
    let (end, at, app) = connect(ticket(MINUTE, 2 * MINUTE), script).await;
    assert_eq!(end, Ok(()));
    assert!((104_000..106_000).contains(&at), "{at}");
    assert!(app.readings.borrow().len() > 100);
}

#[tokio::test(start_paused = true)]
async fn sleep_sign_out_and_a_closed_line_end_everything() {
    let jumped = async |app: &App, connector: &mut Connector<'_>| {
        connector.ask("9000").await;
        sleep(Duration::from_secs(1)).await;
        app.jump.set(8 * 60 * MINUTE);
        while connector.answer().await.is_some() {}
    };
    let signed_out = async |app: &App, connector: &mut Connector<'_>| {
        connector.ask("9000").await;
        sleep(Duration::from_secs(1)).await;
        app.signed_out.set(true);
        while connector.answer().await.is_some() {}
    };
    let closed = async |_: &App, connector: &mut Connector<'_>| {
        connector.ask("9000").await;
        sleep(Duration::from_secs(1)).await;
        connector.socket.close(None).await.unwrap();
    };
    let new = || ticket(14 * MINUTE, 15 * MINUTE);
    let ends = [
        (
            connect(new(), jumped).await,
            "REMOTE_MCP_RELAY_CLOCK_CHANGED",
        ),
        (connect(new(), signed_out).await, "REMOTE_MCP_OWNER_CHANGED"),
        (connect(new(), closed).await, DISCONNECTED),
    ];
    for (count, ((end, at, app), code)) in ends.into_iter().enumerate() {
        assert_eq!(end, failed(code));
        assert!((1_000..2_100).contains(&at), "{code}: {at}");
        assert!(app.readings.borrow().is_empty(), "{count}");
    }
    // Aborted work ends as soon as the runtime gets to it.
    sleep(Duration::from_millis(1)).await;
    assert_eq!(DROPPED.get(), 3);
}

#[test]
fn reads_the_ticket_and_the_question_shared_with_the_connector() {
    let shared = include_str!("../../tests/fixtures/project_tools_contract.json");
    let contract: Value = serde_json::from_str(shared).unwrap();
    let ticket: Ticket = serde_json::from_value(contract["ticket"].clone()).unwrap();
    assert!(ticket.project_tools);
    assert_eq!(known_tools(&ticket), TOOLS);
    assert!(TOOLS.iter().all(|tool| READ_ONLY_NAMES.contains(tool)));
    let body: QuestionBody = serde_json::from_value(contract["question"].clone()).unwrap();
    assert_eq!(body.oauth_client_id, ticket.oauth_client_id.unwrap());
    let call = Call::read(&body.tool_name, body.arguments).unwrap();
    assert_eq!(call.subject(), "README.md");
    let codes = [
        Failure::PathNotFound,
        Failure::PathProtected,
        Failure::OtherRepository,
        Failure::NotAFile,
        Failure::NotADirectory,
        Failure::NotText,
        Failure::FileTooLarge,
        Failure::InvalidPattern,
        Failure::UnknownRevision,
        Failure::TimeLimit,
        Failure::CommandUnknown,
        Failure::CommandRunning,
        Failure::TooManyRuns,
        Failure::RunUnknown,
        Failure::ProgramMissing,
        Failure::ProjectUnavailable,
        Failure::LocalError,
    ];
    assert_eq!(contract["failureCodes"], json!(codes.map(Failure::code)));
}
