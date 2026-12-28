// Created by Nikolas Kato on 27.12.2026
//! The connection over which chats ask about approved projects. It keeps the device present,
//! works on one question at a time and ends early enough for a new ticket.
use super::git_status::{self, ApprovedProject, Frame};
use super::project_contract::{Answer, Budget, Call, Failure, TOOLS};
use super::{renewal_due, verify_presence_ack, Ticket, FRESH_MS};
use crate::mesh_rc67_presence_qa::{sign_presence_jws, sign_project_answer_frame, PresenceContext};
use crate::mesh_rc72_signed_server_qa::{
    verify_signed_server_notice, ExpectedServerNotice, PinnedServerContext,
};
use ed25519_dalek::SigningKey;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    task::JoinHandle,
    time::{timeout, Instant},
};
use tokio_tungstenite::{
    tungstenite::{self, Message},
    WebSocketStream,
};
use uuid::Uuid;

const HEARTBEAT_MS: u64 = 5_000;
/// The connector confirms every message at once. Silence means the line is dead.
const CONFIRM_MS: u64 = 10_000;
/// It waits 14 seconds for an answer, counted from its signature. Work ends before that.
const WORK_MS: u64 = 10_000;
const DUE_MS: u64 = 12_500;
/// A chat often asks several questions in a row. The next one follows within this time.
const QUIET_MS: u64 = 1_000;
/// With less time left the connector sends no further question.
const LAST_QUESTION_MS: u64 = 16_000;

const REJECTED: &str = "REMOTE_MCP_GIT_REQUEST_REJECTED";
const INVALID: &str = "REMOTE_MCP_RELAY_PACKET_INVALID";
const TIMEOUT: &str = "REMOTE_MCP_RELAY_TIMEOUT";
const DISCONNECTED: &str = "REMOTE_MCP_RELAY_DISCONNECTED";

/// The app around the connection.
pub(super) trait Host {
    /// The connector's time.
    fn now(&self) -> Result<u64, String>;
    /// Fails as soon as the user has ended the connection or signed out.
    fn current(&self) -> Result<(), String>;
    /// The connector has accepted this device until `expires`.
    fn confirmed(&self, now: u64, expires: u64) -> Result<(), String>;
    /// The project is still part of the app and at the same place.
    fn available(&self, project: &ApprovedProject) -> bool;
    fn answered(&self, reading: Reading);
    fn work(
        &self,
        project: &ApprovedProject,
        call: Call,
        budget: Budget,
    ) -> impl Future<Output = Result<Answer, Failure>> + Send + 'static;
}

/// One answered question, for the list in the app.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Reading {
    pub at: u64,
    pub tool: &'static str,
    pub project_id: String,
    pub subject: String,
    pub error_code: Option<&'static str>,
}

pub(super) struct Session<'a, H> {
    pub host: H,
    pub client: Uuid,
    pub ticket: &'a Ticket,
    pub pin: &'a PinnedServerContext<'a>,
    pub key: &'a SigningKey,
    pub projects: &'a [ApprovedProject],
}

/// The offered tools this app knows, in the order of the ticket.
pub(super) fn known_tools(ticket: &Ticket) -> Vec<&'static str> {
    let known = |name: &String| TOOLS.into_iter().find(|tool| tool == name);
    ticket.native_tool_names.iter().filter_map(known).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuestionBody {
    tool_name: String,
    project_id: String,
    arguments: Value,
    oauth_client_id: Uuid,
    authority_revision: String,
}
struct Question<'a> {
    id: Uuid,
    tool: &'static str,
    project: &'a ApprovedProject,
    subject: String,
}
struct Job<'a> {
    question: Question<'a>,
    task: Task,
}
/// Work on a question. It ends as soon as nobody waits for it any more.
struct Task {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<Answer, Failure>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.abort();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AnswerFrame<'a> {
    version: u8,
    direction: &'static str,
    kind: &'static str,
    owner_id: Uuid,
    tenant_id: Uuid,
    grant_id: Uuid,
    device_id: Uuid,
    session_id: Uuid,
    request_id: Uuid,
    sequence: u64,
    issued_at_ms: u64,
    expires_at_ms: u64,
    body: AnswerBody<'a>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AnswerBody<'a> {
    tool_name: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'static str>,
}

enum Event {
    Tick,
    Finished(Result<Answer, Failure>),
    Packet(Option<Result<Message, tungstenite::Error>>),
}

/// Returns `Ok` when it is time for a new ticket.
pub(super) async fn run<H: Host, S: AsyncRead + AsyncWrite + Unpin>(
    session: Session<'_, H>,
    socket: WebSocketStream<S>,
    challenge_sequence: u64,
) -> Result<(), String> {
    let (host, ticket) = (&session.host, session.ticket);
    let (began, clock) = (host.now()?, Instant::now());
    let mut line = Line {
        session: &session,
        socket,
        tools: known_tools(ticket),
        server_sequence: challenge_sequence,
        sequence: 0,
        heartbeat: None,
        answers: HashMap::new(),
        job: None,
        quiet_at: began,
    };
    let mut heartbeat_at = began;
    let mut event = Event::Tick;
    loop {
        // Waiting may have taken long, even a night with the lid closed.
        host.current()?;
        let now = host.now()?;
        let elapsed = clock.elapsed().as_millis() as u64;
        let renew = renewal_due(now, began, elapsed, ticket.readmit_at_ms)?;
        if line.unconfirmed(now) {
            return Err(TIMEOUT.into());
        }
        match event {
            Event::Tick | Event::Packet(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Event::Finished(result) => line.finish(result, now).await?,
            Event::Packet(Some(Ok(Message::Text(packet)))) => line.receive(&packet, now).await?,
            Event::Packet(Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                return Err(DISCONNECTED.into())
            }
            Event::Packet(Some(Ok(_))) => return Err(INVALID.into()),
        }
        if renew && line.may_end(now) {
            let _ = timeout(Duration::from_secs(1), line.socket.close(None)).await;
            return Ok(());
        }
        if now >= heartbeat_at && line.heartbeat.is_none() {
            line.heartbeat(now).await?;
            heartbeat_at = now + HEARTBEAT_MS;
        }
        let wait = heartbeat_at.saturating_sub(now).clamp(250, 1_000);
        event = tokio::select! {
            result = finished(&mut line.job) => Event::Finished(result),
            packet = line.socket.next() => Event::Packet(packet),
            () = tokio::time::sleep(Duration::from_millis(wait)) => Event::Tick,
        };
    }
}

async fn finished(job: &mut Option<Job<'_>>) -> Result<Answer, Failure> {
    match job {
        Some(job) => (&mut job.task.handle)
            .await
            .unwrap_or(Err(Failure::LocalError)),
        None => std::future::pending().await,
    }
}

struct Line<'a, H, S> {
    session: &'a Session<'a, H>,
    socket: WebSocketStream<S>,
    tools: Vec<&'static str>,
    /// Last sequence of each side.
    server_sequence: u64,
    sequence: u64,
    /// Sent and not yet confirmed: sequence and time.
    heartbeat: Option<(u64, u64)>,
    answers: HashMap<u64, (Uuid, u64)>,
    job: Option<Job<'a>>,
    quiet_at: u64,
}
impl<'a, H: Host, S: AsyncRead + AsyncWrite + Unpin> Line<'a, H, S> {
    fn unconfirmed(&self, now: u64) -> bool {
        let answers = self.answers.values().map(|(_, sent)| sent);
        let heartbeat = self.heartbeat.iter().map(|(_, sent)| sent);
        answers
            .chain(heartbeat)
            .any(|sent| now.saturating_sub(*sent) >= CONFIRM_MS)
    }

    fn may_end(&self, now: u64) -> bool {
        self.job.is_none()
            && self.answers.is_empty()
            && (now >= self.quiet_at || now + LAST_QUESTION_MS >= self.session.ticket.expires_at_ms)
    }

    async fn send(&mut self, frame: String) -> Result<(), String> {
        let sending = self.socket.send(Message::Text(frame));
        timeout(Duration::from_secs(5), sending)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| DISCONNECTED.into())
    }

    async fn heartbeat(&mut self, now: u64) -> Result<(), String> {
        self.sequence += 1;
        let (session, ticket) = (self.session, self.session.ticket);
        let frame = sign_presence_jws(
            &PresenceContext {
                owner_id: ticket.owner_id,
                tenant_id: ticket.tenant_id,
                grant_id: ticket.grant_id,
                device_id: ticket.device_id,
                session_id: ticket.session_id,
                request_id: Uuid::new_v4(),
                challenge_id: ticket.challenge_id,
                key_id: &ticket.device_key_id,
                sequence: self.sequence,
                issued_at_ms: now as i64,
                challenge_expires_at_ms: ticket.expires_at_ms as i64,
                revoke_epoch: ticket.revoke_epoch,
                native_tool_names: &self.tools,
            },
            session.key,
        )?;
        self.heartbeat = Some((self.sequence, now));
        self.send(frame).await
    }

    async fn receive(&mut self, packet: &str, now: u64) -> Result<(), String> {
        // Confirmations are JSON, questions are signed tokens.
        if packet.starts_with('{') {
            self.confirmation(packet, now)
        } else {
            self.question(packet, now).await
        }
    }

    fn confirmation(&mut self, packet: &str, now: u64) -> Result<(), String> {
        let (session, ticket) = (self.session, self.session.ticket);
        let doc: Value = serde_json::from_str(packet).map_err(|_| INVALID)?;
        match doc["type"].as_str() {
            Some("rc69.presence.accepted") => {
                let (sequence, sent) = self.heartbeat.take().ok_or(INVALID)?;
                let accepted = verify_presence_ack(
                    packet,
                    session.pin,
                    ticket.challenge_id,
                    sequence,
                    self.server_sequence,
                    now,
                    &self.tools,
                )?;
                self.server_sequence = accepted.server_sequence;
                let expires = accepted.expires_at_ms.min(ticket.expires_at_ms);
                session.host.confirmed(now, expires.min(sent + FRESH_MS))
            }
            Some("rc69.result.accepted") => {
                let sequence = doc["acceptedSequence"].as_u64().ok_or(INVALID)?;
                let (request_id, _) = self.answers.remove(&sequence).ok_or(INVALID)?;
                let accepted = verify_signed_server_notice(
                    doc["serverProofJws"].as_str().ok_or(INVALID)?,
                    session.pin,
                    ExpectedServerNotice::ResultAccepted {
                        request_id,
                        device_sequence: sequence,
                    },
                    self.server_sequence,
                    now,
                )?;
                self.server_sequence = accepted.server_sequence;
                self.quiet_at = now + QUIET_MS;
                Ok(())
            }
            _ => Err(INVALID.into()),
        }
    }

    async fn question(&mut self, packet: &str, now: u64) -> Result<(), String> {
        let (session, ticket) = (self.session, self.session.ticket);
        let frame: Frame<QuestionBody> = git_status::open_frame(packet, session.pin)?;
        let id = frame.admit(session.pin, self.server_sequence, now, ticket.expires_at_ms)?;
        let body = frame.body;
        let tool = self.tools.iter().find(|tool| **tool == body.tool_name);
        let project = session.projects.iter().find(|p| p.id == body.project_id);
        let (Some(&tool), Some(project)) = (tool, project) else {
            return Err(REJECTED.into());
        };
        if body.oauth_client_id != session.client
            || ticket.authority_revision.as_ref() != Some(&body.authority_revision)
        {
            return Err(REJECTED.into());
        }
        self.server_sequence = frame.sequence;
        // The connector asks one question at a time, so it no longer waits for an older one.
        self.job = None;
        let left = (frame.issued_at_ms + DUE_MS)
            .saturating_sub(now)
            .min(WORK_MS);
        let call = Call::read(tool, body.arguments);
        let question = Question {
            id,
            tool,
            project,
            subject: call
                .as_ref()
                .map_or(String::new(), |call| call.subject().into()),
        };
        let call = match call {
            Err(failure) => Err(failure),
            Ok(_) if left < 500 => Err(Failure::TimeLimit),
            Ok(_) if !session.host.available(project) => Err(Failure::ProjectUnavailable),
            Ok(call) => Ok(call),
        };
        let call = match call {
            Err(failure) => return self.reply(&question, Err(failure), now).await,
            Ok(call) => call,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let budget = Budget {
            until: std::time::Instant::now() + Duration::from_millis(left),
            stop: Arc::clone(&stop),
        };
        let work = session.host.work(project, call, budget);
        // A dead network drive cannot be interrupted, but the answer still goes out in time.
        let limit = Duration::from_millis(left + 500);
        let handle = tokio::spawn(async move {
            let result = timeout(limit, work).await;
            result.unwrap_or(Err(Failure::TimeLimit))
        });
        self.job = Some(Job {
            question,
            task: Task { stop, handle },
        });
        Ok(())
    }

    async fn finish(&mut self, result: Result<Answer, Failure>, now: u64) -> Result<(), String> {
        let Some(Job { question, .. }) = self.job.take() else {
            return Ok(());
        };
        // The project may have been removed or replaced while the work was going on.
        let result = if self.session.host.available(question.project) {
            result
        } else {
            Err(Failure::ProjectUnavailable)
        };
        self.reply(&question, result, now).await
    }

    async fn reply(
        &mut self,
        question: &Question<'_>,
        result: Result<Answer, Failure>,
        now: u64,
    ) -> Result<(), String> {
        self.sequence += 1;
        let (frame, failure) = match self.sign(question, &result, now) {
            Ok(frame) => (frame, result.as_ref().err().copied()),
            // Too large for the connector, which would end the connection.
            Err(_) => {
                let failure = Failure::LocalError;
                (self.sign(question, &Err(failure), now)?, Some(failure))
            }
        };
        self.answers.insert(self.sequence, (question.id, now));
        self.send(frame).await?;
        let subject = match &result {
            Ok(Answer::Run(run)) => &run.run.command_id,
            _ => &question.subject,
        };
        self.session.host.answered(Reading {
            at: now,
            tool: question.tool,
            project_id: question.project.id.clone(),
            subject: subject.clone(),
            error_code: failure.map(Failure::code),
        });
        Ok(())
    }

    fn sign(
        &self,
        question: &Question<'_>,
        result: &Result<Answer, Failure>,
        now: u64,
    ) -> Result<String, &'static str> {
        let ticket = self.session.ticket;
        sign_project_answer_frame(
            &AnswerFrame {
                version: 1,
                direction: "device_to_cloud",
                kind: "tool.result",
                owner_id: ticket.owner_id,
                tenant_id: ticket.tenant_id,
                grant_id: ticket.grant_id,
                device_id: ticket.device_id,
                session_id: ticket.session_id,
                request_id: question.id,
                sequence: self.sequence,
                issued_at_ms: now,
                expires_at_ms: now + FRESH_MS,
                body: AnswerBody {
                    tool_name: question.tool,
                    status: if result.is_ok() {
                        "completed"
                    } else {
                        "failed"
                    },
                    result: result.as_ref().ok(),
                    error: result.as_ref().err().map(|failure| failure.code()),
                },
            },
            &ticket.device_key_id,
            self.session.key,
        )
    }
}

#[cfg(test)]
#[path = "project_session_tests.rs"]
mod tests;
