// Created by Nikolas Kato on 28.12.2026
//! Runs of real programs. Git starts them on every system, also as a small shell script.
use super::super::project_commands::approve;
use super::super::project_mask::PLACEHOLDER;
use super::*;
use std::{fs, path::PathBuf, sync::atomic::AtomicBool};

const NOW: Duration = Duration::ZERO;
const SOON: Duration = Duration::from_secs(20);

struct Device {
    chat: Chat,
    project: ApprovedProject,
    approved: Arc<Mutex<Vec<ApprovedCommand>>>,
}
impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.project.root);
    }
}
fn project() -> ApprovedProject {
    let root = std::env::temp_dir().join(format!("katosync-runs-{}", Uuid::new_v4()));
    fs::create_dir_all(root.join("unten/größe")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    ApprovedProject {
        id: "katosync".into(),
        root,
    }
}
fn budget() -> Budget {
    Budget {
        until: Instant::now() + Duration::from_secs(20),
        stop: Arc::new(AtomicBool::new(false)),
    }
}
/// A shell script as an own command of Git, so it also runs on Windows.
fn script(text: &str) -> String {
    format!("git -c 'alias.los=!{text}' los")
}
impl Device {
    fn new() -> Self {
        let runs = Box::leak(Box::new(Runs::new()));
        Self::with(runs, Uuid::new_v4(), Uuid::new_v4())
    }
    fn with(runs: &'static Runs, owner: Uuid, client: Uuid) -> Self {
        let approved = Arc::<Mutex<Vec<ApprovedCommand>>>::default();
        let now = Arc::clone(&approved);
        let chat = Chat {
            runs,
            owner,
            client,
            approved: Box::new(move || now.lock().unwrap().clone()),
        };
        Self {
            chat,
            project: project(),
            approved,
        }
    }
    fn approve_in(&self, line: &str, folder: &str) -> ApprovedCommand {
        let mut approved = self.approved.lock().unwrap();
        let command = approve(&self.project, line, folder, &approved).unwrap();
        approved.push(command.clone());
        command
    }
    async fn run(&self, line: &str, seconds: u64) -> RunAnswer {
        let command_id = self.approve_in(line, "").id;
        self.again(&command_id, seconds).await.unwrap()
    }
    async fn again(&self, id: &str, wait_seconds: u64) -> Result<RunAnswer, Failure> {
        let input = RunCommand {
            command_id: id.into(),
            wait_seconds,
        };
        self.chat.start(&self.project, &input, &budget()).await
    }
    async fn read(&self, run_id: Uuid, from: Option<usize>, max_lines: usize) -> RunAnswer {
        let input = ReadOutput {
            run_id,
            start_line: from,
            max_lines,
            wait_seconds: 0,
        };
        self.chat
            .read(&self.project, &input, &budget())
            .await
            .unwrap()
    }
    /// Waits as often as a chat would.
    async fn finished(&self, run_id: Uuid) -> RunAnswer {
        let run = self.chat.run(&self.project, run_id).unwrap();
        run.ended_within(SOON).await;
        self.read(run_id, None, LAST_LINES).await
    }
    async fn stop(&self, run_id: Uuid) -> RunAnswer {
        let stop = StopCommand { run_id };
        self.chat
            .stop(&self.project, &stop, &budget())
            .await
            .unwrap()
    }
    fn trace(&self) -> PathBuf {
        self.project.root.join("spur")
    }
}
fn state(answer: &RunAnswer) -> (RunState, Option<i64>) {
    (answer.run.state, answer.run.exit_code)
}
fn text(answer: &RunAnswer) -> &str {
    &answer.page.text
}

#[tokio::test]
async fn a_command_runs_in_its_folder_and_shows_its_last_lines() {
    let device = Device::new();
    let git = device.run("git init -q", 5).await;
    assert_eq!(
        (state(&git), text(&git)),
        ((RunState::Finished, Some(0)), "")
    );
    assert_eq!((git.first_line, git.page.start_line), (1, 1));
    assert_eq!(
        (git.page.lines, git.page.total_lines, git.protected),
        (0, 0, 0)
    );

    let failing = device.run("git rev-parse --verify gibt-es-nicht", 5).await;
    assert_eq!(state(&failing), (RunState::Finished, Some(128)));
    assert!(text(&failing).starts_with("fatal: "), "{}", text(&failing));

    // Exactly these arguments arrive, and nothing in them is acted on.
    let own = device
        .run("git rev-parse --sq-quote 'a b' '$HOME' '*' ä", 5)
        .await;
    assert_eq!(text(&own).trim(), "'a b' '$HOME' '*' 'ä'");

    let below = device.approve_in("git rev-parse --show-prefix", "unten/größe");
    let below = device.again(&below.id, 5).await.unwrap();
    assert_eq!(text(&below), "unten/größe/");

    let long = device
        .run(&script("seq 1 500; echo fertig >&2; exit 3"), 5)
        .await;
    assert_eq!(state(&long), (RunState::Finished, Some(3)));
    assert_eq!((long.page.start_line, long.page.lines), (302, 200));
    assert_eq!((long.page.total_lines, long.first_line), (501, 1));
    assert!(text(&long).starts_with("302\n303\n") && text(&long).ends_with("\n500\nfertig"));
    let part = device.read(long.run.run_id, Some(9), 3).await;
    assert_eq!((text(&part), part.page.start_line), ("9\n10\n11", 9));
    let last = device.read(long.run.run_id, None, 1).await;
    assert_eq!((text(&last), last.page.start_line), ("fertig", 501));
    let beyond = device.read(long.run.run_id, Some(502), 5).await;
    assert_eq!((beyond.page.start_line, beyond.page.lines), (502, 0));
}

#[tokio::test]
async fn a_long_command_goes_on_until_it_is_stopped_with_all_it_started() {
    let device = Device::new();
    let line = script("echo eins; printf zwei; (sleep 3; echo > spur) & sleep 60");
    let started = device.run(&line, 0).await;
    let id = started.run.run_id;
    assert_eq!(state(&started), (RunState::Running, None));
    while text(&device.read(id, None, 5).await).is_empty() {
        sleep(Duration::from_millis(20)).await;
    }
    // Only whole lines, as long as something can follow in the last one.
    let running = device.read(id, None, 5).await;
    assert_eq!(
        (state(&running), text(&running)),
        ((RunState::Running, None), "eins")
    );
    assert_eq!(
        device.again(&started.run.command_id, 0).await.unwrap_err(),
        Failure::CommandRunning
    );
    let known = device.chat.commands(&device.project);
    assert_eq!((known.commands.len(), known.runs.len()), (1, 1));
    assert_eq!(
        (known.runs[0].run_id, known.runs[0].state),
        (id, RunState::Running)
    );
    let shown = device.chat.runs.running(None);
    assert_eq!(
        (shown.len(), shown[0].run_id, &shown[0].line),
        (1, id, &line)
    );
    assert_eq!(device.chat.runs.running(Some(device.chat.client)).len(), 1);
    assert!(device.chat.runs.running(Some(Uuid::new_v4())).is_empty());

    let stopped = device.stop(id).await;
    assert_eq!(
        (state(&stopped), text(&stopped)),
        ((RunState::Stopped, None), "eins\nzwei")
    );
    assert!(stopped.run.seconds < 3);
    assert!(device.chat.runs.running(None).is_empty());
    sleep(Duration::from_millis(3_500)).await;
    assert!(!device.trace().exists());
    // Stopping it again changes nothing.
    assert_eq!(state(&device.stop(id).await), (RunState::Stopped, None));
}

#[tokio::test]
async fn nothing_goes_on_after_a_command_has_ended() {
    let device = Device::new();
    let line = script("(sleep 1; echo > spur) & echo fertig");
    let ended = device.run(&line, 5).await;
    assert_eq!(
        (state(&ended), text(&ended)),
        ((RunState::Finished, Some(0)), "fertig")
    );
    sleep(Duration::from_millis(1_500)).await;
    assert!(!device.trace().exists());
    let later = device.read(ended.run.run_id, None, 1).await.run;
    assert_eq!(later.seconds, ended.run.seconds);
    assert!(later.ago > ended.run.ago);

    // A command that never ends does so after the longest time.
    let command = device.approve_in(&script("sleep 60"), "");
    let longest = Duration::from_millis(300);
    let (runs, owner, client) = (device.chat.runs, device.chat.owner, device.chat.client);
    let run = runs.start(owner, client, || Some(command), longest);
    let run = run.unwrap();
    assert_eq!(
        state(&device.finished(run.id).await),
        (RunState::TimeLimit, None)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_ends_only_with_its_complete_output() {
    let device = Device::new();
    let command = device.approve_in("git --version", "");
    let (runs, owner, client) = (device.chat.runs, device.chat.owner, device.chat.client);
    let run = runs.start(owner, client, || Some(command), LONGEST);
    let run = run.unwrap();
    {
        // Nothing more can be added meanwhile, although Git has long ended.
        let _output = lock(&run.output);
        std::thread::sleep(Duration::from_millis(700));
        assert!(run.running());
    }
    let ended = device.finished(run.id).await;
    assert_eq!(state(&ended), (RunState::Finished, Some(0)));
    assert!(text(&ended).starts_with("git version "));
}

#[cfg(unix)]
#[tokio::test]
async fn a_program_gets_time_to_end_and_no_more() {
    let device = Device::new();
    let gentle = script("trap \"echo sauber > spur; exit\" TERM; while :; do sleep 0.05; done");
    let run = device.run(&gentle, 1).await;
    assert_eq!(
        state(&device.stop(run.run.run_id).await),
        (RunState::Stopped, None)
    );
    assert_eq!(fs::read_to_string(device.trace()).unwrap(), "sauber\n");

    let deaf = script("trap \"\" TERM; echo da; while :; do sleep 0.05; done");
    let run = device.run(&deaf, 1).await;
    let began = Instant::now();
    let stopped = device.stop(run.run.run_id).await;
    assert_eq!(
        (state(&stopped), text(&stopped)),
        ((RunState::Stopped, None), "da")
    );
    assert!(
        (3..5).contains(&began.elapsed().as_secs()),
        "{:?}",
        began.elapsed()
    );

    let killed = device.approve_in("sh -c 'kill -9 $$'", "");
    let killed = device.again(&killed.id, 5).await.unwrap();
    assert_eq!(state(&killed), (RunState::Finished, Some(137)));
}

#[tokio::test]
async fn one_command_per_project_and_two_per_device() {
    let line = script("sleep 60");
    let first = Device::new();
    let (runs, owner, client) = (first.chat.runs, first.chat.owner, first.chat.client);
    // Two more projects on the same device, both for another client.
    let other = Uuid::new_v4();
    let [second, third] = [other, other].map(|client| Device::with(runs, owner, client));
    let one = first.run(&line, 0).await;
    let two = second.run(&line, 0).await;
    let id = third.approve_in(&line, "").id;
    assert_eq!(third.again(&id, 0).await.unwrap_err(), Failure::TooManyRuns);

    // Nobody sees or ends what does not belong to them.
    let stop = StopCommand {
        run_id: one.run.run_id,
    };
    for (owner, client, project) in [
        (owner, other, &first.project),
        (Uuid::new_v4(), client, &first.project),
        (owner, client, &second.project),
    ] {
        let stranger = Device::with(runs, owner, client);
        assert!(stranger.chat.commands(project).runs.is_empty());
        let refused = stranger.chat.stop(project, &stop, &budget()).await;
        assert_eq!(refused.unwrap_err(), Failure::RunUnknown);
    }
    // The latest comes first.
    let running: Vec<_> = runs.running(None).iter().map(|run| run.run_id).collect();
    assert_eq!(running, [two.run.run_id, one.run.run_id]);

    // The owner ends what they no longer allow, one of them or everything.
    runs.stop_where(|of, _| of == client);
    let ended = first.finished(one.run.run_id).await;
    assert_eq!(state(&ended), (RunState::Stopped, None));
    assert_eq!(runs.running(None).len(), 1);
    runs.stop(two.run.run_id);
    let ended = second.finished(two.run.run_id).await;
    assert_eq!(state(&ended), (RunState::Stopped, None));
    assert!(third.again(&id, 0).await.is_ok());
    runs.stop_all().await;
    assert!(runs.running(None).is_empty());
    assert_eq!(first.chat.commands(&first.project).runs.len(), 1);
    runs.clear();
    assert!(first.chat.commands(&first.project).runs.is_empty());
    // Whatever still runs then ends as well.
    let last = first.again(&one.run.command_id, 0).await.unwrap();
    runs.clear();
    let ended = first.finished(last.run.run_id).await;
    assert_eq!(state(&ended), (RunState::Stopped, None));
}

#[tokio::test]
async fn an_approval_that_is_taken_back_counts_at_once() {
    let mut device = Device::new();
    let id = device.approve_in("git --version", "").id;
    assert!(device.again(&id, 0).await.is_ok());
    // It is read while nobody else can end or start anything.
    let (runs, approved) = (device.chat.runs, Arc::clone(&device.approved));
    device.chat.approved = Box::new(move || {
        assert!(runs.0.try_lock().is_err());
        std::mem::take(&mut *approved.lock().unwrap())
    });
    let last = || runs.all()[0].id;
    device.finished(last()).await;
    assert!(device.again(&id, 0).await.is_ok());
    device.finished(last()).await;
    let refused = device.again(&id, 0).await;
    assert_eq!(refused.unwrap_err(), Failure::CommandUnknown);
}

#[tokio::test]
async fn only_approved_commands_run_and_ten_runs_are_kept() {
    let device = Device::new();
    for id in ["git-version", "git", "", "../git"] {
        assert_eq!(
            device.again(id, 0).await.unwrap_err(),
            Failure::CommandUnknown,
            "{id}"
        );
    }
    let command = device.approve_in("git --version", "");
    // The same line in another folder or project is another command.
    let mut elsewhere = device.project.clone();
    elsewhere.root.push("unten");
    let input = RunCommand {
        command_id: command.id.clone(),
        wait_seconds: 0,
    };
    let refused = device.chat.start(&elsewhere, &input, &budget()).await;
    assert_eq!(refused.unwrap_err(), Failure::CommandUnknown);
    let mut ids = Vec::new();
    for _ in 0..12 {
        ids.push(device.again(&command.id, 5).await.unwrap().run.run_id);
    }
    ids.reverse();
    let runs = device.chat.commands(&device.project).runs;
    let kept: Vec<_> = runs.iter().map(|run| run.run_id).collect();
    assert_eq!(kept, ids[..MAX_KEPT]);
    let gone = ReadOutput {
        run_id: ids[11],
        start_line: None,
        max_lines: 1,
        wait_seconds: 0,
    };
    let gone = device.chat.read(&device.project, &gone, &budget()).await;
    assert_eq!(gone.unwrap_err(), Failure::RunUnknown);

    // What was there at the approval may be missing now.
    let change = |to: fn(&mut ApprovedCommand)| to(&mut device.approved.lock().unwrap()[0]);
    change(|command| command.folder = "weg".into());
    let refused = device.again(&command.id, 0).await;
    assert_eq!(refused.unwrap_err(), Failure::PathNotFound);
    change(|command| command.folder.clear());
    change(|command| command.program.set_file_name("nicht-mehr-da"));
    let refused = device.again(&command.id, 0).await;
    assert_eq!(refused.unwrap_err(), Failure::ProgramMissing);
    assert!(device.chat.runs.running(None).is_empty());
}

#[tokio::test]
async fn nobody_answers_a_question_and_no_credential_leaves_the_device() {
    let device = Device::new();
    let line = script("read x; echo \"[$x] $NO_COLOR $TERM $GIT_TERMINAL_PROMPT\"");
    assert_eq!(text(&device.run(&line, 5).await), "[] 1 dumb 0");
    let line = script("echo API_KEY=ganz-geheim-2026; echo offen");
    let answer = device.run(&line, 5).await;
    let hidden = format!("API_KEY={PLACEHOLDER}\noffen");
    assert_eq!((text(&answer), answer.protected), (&*hidden, 1));
    let known = device.chat.commands(&device.project).commands;
    assert!(!known[1].line.contains("ganz-geheim"), "{}", known[1].line);
}

#[tokio::test]
async fn waiting_never_takes_the_time_for_the_answer() {
    let device = Device::new();
    let command = device.approve_in(&script("sleep 60"), "");
    let input = RunCommand {
        command_id: command.id,
        wait_seconds: 40,
    };
    let short = Budget {
        until: Instant::now() + Duration::from_millis(1_500),
        ..budget()
    };
    let began = Instant::now();
    let answer = device
        .chat
        .start(&device.project, &input, &short)
        .await
        .unwrap();
    assert!(
        began.elapsed() < Duration::from_millis(1_400),
        "{:?}",
        began.elapsed()
    );
    let began = Instant::now();
    let input = ReadOutput {
        run_id: answer.run.run_id,
        start_line: None,
        max_lines: 1,
        wait_seconds: 40,
    };
    device
        .chat
        .read(&device.project, &input, &budget())
        .await
        .unwrap();
    assert!(
        (5..7).contains(&began.elapsed().as_secs()),
        "{:?}",
        began.elapsed()
    );
    device.chat.runs.stop_all().await;
    assert_ne!(NOW, SOON);
}

#[test]
fn a_long_output_loses_its_beginning_but_keeps_its_line_numbers() {
    let mut output = Output::default();
    let line = |n: usize| format!("Zeile {n:07}\n");
    let mut written = 0;
    while output.gone == 0 {
        written += 1;
        output.add(line(written).as_bytes());
    }
    assert!(output.bytes.len() <= MAX_OUTPUT / 4 * 3);
    assert!(output.bytes.starts_with(line(output.gone + 1).as_bytes()));
    assert!(output.bytes.ends_with(line(written).as_bytes()));
    assert_eq!(output.gone + line_ends(&output.bytes), written);

    // One endless line loses its beginning as well.
    let mut endless = Output::default();
    endless.add(&vec![b'x'; MAX_OUTPUT + 1]);
    assert_eq!((endless.gone, endless.bytes.len()), (0, MAX_OUTPUT / 4 * 3));
    assert_eq!(
        (endless.lines(false).len(), endless.lines(true).len()),
        (0, MAX_OUTPUT / 4 * 3)
    );
    endless.add(b"\nneu");
    assert_eq!(endless.lines(false).len(), MAX_OUTPUT / 4 * 3 + 1);
}

#[tokio::test]
async fn what_is_left_of_a_long_output_is_read_by_its_own_line_numbers() {
    let device = Device::new();
    let id = device.run(&script("seq 1 400000"), 5).await.run.run_id;
    let long = device.finished(id).await;
    assert_eq!(state(&long), (RunState::Finished, Some(0)));
    assert_eq!(long.page.total_lines, 400_000);
    assert!(long.first_line > 1);
    for from in [long.first_line, 399_999] {
        let part = device.read(id, Some(from), 2).await;
        let lines = format!("{from}\n{}", from + 1);
        assert_eq!((part.page.start_line, text(&part)), (from, &*lines));
    }
    let gone = device.read(id, Some(1), 1).await;
    assert_eq!(gone.page.start_line, long.first_line);
}

#[test]
fn output_reads_like_a_terminal_shows_it() {
    for (bytes, text) in [
        (&b"\x1b[1;32mok\x1b[0m\n"[..], "ok\n"),
        (b"\x1b]0;Titel\x07a\x1b]8;;http://b\x1b\\c\n", "ac\n"),
        (b"\x1b(Ba\x1b=b\x1b[?25l\x1b[2K\n", "ab\n"),
        (b"10 %\r50 %\r100 %\n", "100 %\n"),
        (b"10 %\r50 %\r", "50 %"),
        (b"a\r\nb\r\n", "a\nb\n"),
        (b"a\tb\x08\x07\x00c\n", "a\tbc\n"),
        (b"\n\n", "\n\n"),
        (b"\xff\xc3\xa4\n", "\u{fffd}ä\n"),
        (b"", ""),
    ] {
        assert_eq!(readable(bytes), text, "{bytes:?}");
        assert_eq!(line_ends(bytes), text.matches('\n').count(), "{bytes:?}");
    }
}
