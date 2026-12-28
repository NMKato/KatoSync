// Created by Nikolas Kato on 28.12.2026
//! Runs approved commands in the background and keeps the end of their output in memory.
//! A run belongs to the client that started it. It outlives a short break of the
//! connection, but not the decision that allowed it.
use super::git_status::{working_directory, ApprovedProject};
use super::process_tree::Tree;
use super::project_commands::{search_path, ApprovedCommand, LINE_UNITS};
use super::project_contract::{
    clip, last_page, page, Budget, CommandsAnswer, Failure, OfferedCommand, ReadOutput, RunAnswer,
    RunCommand, RunInfo, RunState, StopCommand, TEXT_BYTES,
};
use super::project_files::{locate, Place};
use super::project_mask::mask;
use regex::Regex;
use serde::Serialize;
use std::{
    io,
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    process::Child,
    sync::{oneshot, watch, Notify},
    time::{sleep, timeout},
};
use uuid::Uuid;

const LONGEST: Duration = Duration::from_secs(60 * 60);
/// Between asking a program to end and ending it.
const GRACE: Duration = Duration::from_secs(3);
/// One question waits no longer for a command, so that other chats get their turn.
const WAIT: Duration = Duration::from_secs(5);
/// Kept back for the answer after waiting.
const SPARE: Duration = Duration::from_secs(1);
const MAX_OUTPUT: usize = 2_000_000;
const MAX_RUNNING: usize = 2;
const MAX_KEPT: usize = 10;
const LAST_LINES: usize = 200;

/// The client behind a question and what it may start, asked anew every time.
pub(super) struct Chat {
    pub runs: &'static Runs,
    pub owner: Uuid,
    pub client: Uuid,
    pub approved: Box<dyn Fn() -> Vec<ApprovedCommand> + Send + Sync>,
}
impl Chat {
    pub(super) fn commands(&self, project: &ApprovedProject) -> CommandsAnswer {
        let commands = (self.approved)().into_iter();
        let commands = commands.filter(|command| command.project == *project);
        let commands = commands.map(|command| OfferedCommand {
            line: clip(&mask(&command.line, "").text, LINE_UNITS),
            id: command.id,
            folder: command.folder,
        });
        let runs = self.runs.all();
        let runs = runs.iter().filter(|run| self.owns(run, project));
        CommandsAnswer {
            commands: commands.collect(),
            runs: runs.map(|run| run.info(*run.end.borrow())).collect(),
        }
    }
    pub(super) async fn start(
        &self,
        project: &ApprovedProject,
        input: &RunCommand,
        budget: &Budget,
    ) -> Result<RunAnswer, Failure> {
        let command = || {
            let mut commands = (self.approved)().into_iter();
            commands.find(|c| c.project == *project && c.id == input.command_id)
        };
        let run = self.runs.start(self.owner, self.client, command, LONGEST)?;
        run.wait(Duration::from_secs(input.wait_seconds).min(WAIT), budget)
            .await;
        answer(run, None, LAST_LINES).await
    }
    pub(super) async fn read(
        &self,
        project: &ApprovedProject,
        input: &ReadOutput,
        budget: &Budget,
    ) -> Result<RunAnswer, Failure> {
        let run = self.run(project, input.run_id)?;
        run.wait(Duration::from_secs(input.wait_seconds).min(WAIT), budget)
            .await;
        answer(run, input.start_line, input.max_lines).await
    }
    pub(super) async fn stop(
        &self,
        project: &ApprovedProject,
        input: &StopCommand,
        budget: &Budget,
    ) -> Result<RunAnswer, Failure> {
        let run = self.run(project, input.run_id)?;
        run.stop.notify_one();
        run.wait(GRACE * 2, budget).await;
        answer(run, None, LAST_LINES).await
    }
    fn owns(&self, run: &Run, project: &ApprovedProject) -> bool {
        run.owner == self.owner && run.client == self.client && run.command.project == *project
    }
    fn run(&self, project: &ApprovedProject, id: Uuid) -> Result<Arc<Run>, Failure> {
        let runs = self.runs.all();
        let run = runs
            .iter()
            .find(|run| run.id == id && self.owns(run, project));
        run.cloned().ok_or(Failure::RunUnknown)
    }
}
/// Up to two megabytes are searched for credentials.
async fn answer(run: Arc<Run>, from: Option<usize>, lines: usize) -> Result<RunAnswer, Failure> {
    tokio::task::spawn_blocking(move || run.answer(from, lines))
        .await
        .map_err(|_| Failure::LocalError)
}

/// A running command, for the owner in the app.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Running {
    pub run_id: Uuid,
    pub project_id: String,
    pub line: String,
    pub folder: String,
    pub started_at: u64,
}

/// All runs on this device, latest first.
pub(super) struct Runs(Mutex<Vec<Arc<Run>>>);
impl Runs {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }
    fn all(&self) -> MutexGuard<'_, Vec<Arc<Run>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Whoever takes an approval back calls `stop_where` afterwards. So the approval is
    /// already gone here, or the run is listed in time to be ended.
    fn start(
        &self,
        owner: Uuid,
        client: Uuid,
        approved: impl FnOnce() -> Option<ApprovedCommand>,
        longest: Duration,
    ) -> Result<Arc<Run>, Failure> {
        let mut runs = self.all();
        let command = approved().ok_or(Failure::CommandUnknown)?;
        let running: Vec<_> = runs.iter().filter(|run| run.running()).collect();
        let folder = &command.project.root;
        if running
            .iter()
            .any(|run| run.command.project.root == *folder)
        {
            return Err(Failure::CommandRunning);
        }
        if running.len() >= MAX_RUNNING {
            return Err(Failure::TooManyRuns);
        }
        let run = launch(owner, client, command, longest)?;
        runs.insert(0, Arc::clone(&run));
        let mut own = 0;
        runs.retain(|run| {
            own += usize::from(run.client == client);
            run.client != client || own <= MAX_KEPT || run.running()
        });
        Ok(run)
    }
    pub(super) fn running(&self, client: Option<Uuid>) -> Vec<Running> {
        let runs = self.all();
        let running = runs.iter().filter(|run| run.running());
        running
            .filter(|run| client.is_none_or(|client| client == run.client))
            .map(|run| Running {
                run_id: run.id,
                project_id: run.command.project.id.clone(),
                line: run.command.line.clone(),
                folder: run.command.folder.clone(),
                started_at: run.started_at,
            })
            .collect()
    }
    pub(super) fn stop(&self, id: Uuid) {
        self.all()
            .iter()
            .filter(|run| run.id == id)
            .for_each(|run| run.stop.notify_one());
    }
    /// Ends what the owner no longer allows.
    pub(super) fn stop_where(&self, which: impl Fn(Uuid, &ApprovedCommand) -> bool) {
        let runs = self.all();
        let ending = runs.iter().filter(|run| which(run.client, &run.command));
        ending.for_each(|run| run.stop.notify_one());
    }
    /// Ends everything and forgets what has ended.
    pub(super) fn clear(&self) {
        self.stop_where(|_, _| true);
        self.all().retain(|run| run.running());
    }
    /// Before the app ends. Nothing a chat started goes on without it.
    pub(super) async fn stop_all(&self) {
        self.stop_where(|_, _| true);
        let running = self.all().clone();
        for run in running {
            run.ended_within(GRACE * 2).await;
        }
    }
}

struct Run {
    id: Uuid,
    owner: Uuid,
    client: Uuid,
    command: ApprovedCommand,
    began: Instant,
    started_at: u64,
    output: Mutex<Output>,
    stop: Notify,
    end: watch::Receiver<Option<End>>,
}
#[derive(Clone, Copy)]
struct End {
    state: RunState,
    code: Option<i64>,
    after: Duration,
}
impl Run {
    fn running(&self) -> bool {
        self.end.borrow().is_none()
    }
    async fn ended_within(&self, time: Duration) {
        let mut end = self.end.clone();
        let _ = timeout(time, end.wait_for(Option::is_some)).await;
    }
    async fn wait(&self, time: Duration, budget: &Budget) {
        let left = budget.until.saturating_duration_since(Instant::now());
        self.ended_within(time.min(left.saturating_sub(SPARE)))
            .await;
    }
    fn info(&self, end: Option<End>) -> RunInfo {
        let ago = self.began.elapsed();
        RunInfo {
            run_id: self.id,
            command_id: self.command.id.clone(),
            state: end.map_or(RunState::Running, |end| end.state),
            exit_code: end.and_then(|end| end.code),
            ago: ago.as_secs(),
            seconds: end.map_or(ago, |end| end.after).as_secs(),
        }
    }
    fn answer(&self, from: Option<usize>, max_lines: usize) -> RunAnswer {
        // Looked at first: once a run has ended, its output is complete.
        let end = *self.end.borrow();
        let (text, gone) = {
            let output = lock(&self.output);
            (readable(output.lines(end.is_some())), output.gone)
        };
        let text = mask(&text, "output.log");
        let from = match from {
            Some(line) => line.saturating_sub(gone).max(1),
            None => last_page(&text.text, max_lines, TEXT_BYTES),
        };
        let mut page = page(&text.text, from, max_lines, TEXT_BYTES);
        page.start_line += gone;
        page.total_lines += gone;
        RunAnswer {
            run: self.info(end),
            first_line: gone + 1,
            page,
            protected: text.hidden,
        }
    }
}

/// Starts the program with nothing it could wait for.
fn launch(
    owner: Uuid,
    client: Uuid,
    command: ApprovedCommand,
    longest: Duration,
) -> Result<Arc<Run>, Failure> {
    let root = &command.project.root;
    // The folder may have become a link since the approval.
    if locate(root, &command.folder)? != Place::Folder {
        return Err(Failure::NotADirectory);
    }
    let (output, writer) = io::pipe().map_err(|_| Failure::LocalError)?;
    let errors = writer.try_clone().map_err(|_| Failure::LocalError)?;
    let mut program = Command::new(&command.program);
    program
        .args(&command.arguments)
        .current_dir(working_directory(&root.join(&command.folder)))
        .env("PATH", search_path(&command.program))
        // Nobody sees colours or answers a question.
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("FORCE_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(errors);
    // A terminal sets this, the desktop does not. Without it some tools refuse umlauts.
    let language = ["LANG", "LC_ALL", "LC_CTYPE"]
        .into_iter()
        .find_map(std::env::var_os);
    if cfg!(target_os = "macos") && language.is_none() {
        program.env("LC_CTYPE", "UTF-8");
    }
    let (child, tree) = Tree::start(program).map_err(|_| Failure::ProgramMissing)?;
    let (ended, end) = watch::channel(None);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let run = Arc::new(Run {
        id: Uuid::new_v4(),
        owner,
        client,
        command,
        began: Instant::now(),
        started_at: now.as_millis() as u64,
        output: Mutex::default(),
        stop: Notify::new(),
        end,
    });
    tokio::spawn(accompany(
        Arc::clone(&run),
        child,
        tree,
        output,
        ended,
        longest,
    ));
    Ok(run)
}

/// Stays with the program until it and everything it started have ended.
async fn accompany(
    run: Arc<Run>,
    mut child: Child,
    tree: Tree,
    mut output: io::PipeReader,
    ended: watch::Sender<Option<End>>,
    longest: Duration,
) {
    let (open, closed) = oneshot::channel::<()>();
    let keeper = Arc::clone(&run);
    // An own thread: a program that left the tree may keep its output open for ever.
    std::thread::spawn(move || {
        let _ = io::copy(&mut output, &mut Keeper(&keeper.output));
        drop(open);
    });
    let (state, code) = tokio::select! {
        status = child.wait() => (RunState::Finished, Some(status.map_or(-1, exit_code))),
        () = run.stop.notified() => (RunState::Stopped, None),
        () = sleep(longest) => (RunState::TimeLimit, None),
    };
    if code.is_none() && tree.ask() {
        let _ = timeout(GRACE, child.wait()).await;
    }
    tree.end();
    let _ = timeout(SPARE, child.wait()).await;
    let _ = timeout(SPARE, closed).await;
    let after = run.began.elapsed();
    ended.send_replace(Some(End { state, code, after }));
}

/// A signal counts as it does in a terminal.
fn exit_code(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + i64::from(signal);
    }
    status.code().map_or(-1, i64::from)
}

// ---- Output ------------------------------------------------------------------
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    /// Lines from the beginning that are no longer there.
    gone: usize,
}
impl Output {
    fn add(&mut self, more: &[u8]) {
        self.bytes.extend_from_slice(more);
        if self.bytes.len() <= MAX_OUTPUT {
            return;
        }
        // A quarter at once, so that this does not happen with every line.
        let least = self.bytes.len() - MAX_OUTPUT / 4 * 3;
        let line_end = self.bytes[least..].iter().position(|byte| *byte == b'\n');
        let cut = line_end.map_or(least, |at| least + at + 1);
        self.gone += line_ends(&self.bytes[..cut]);
        self.bytes.drain(..cut);
    }
    /// The last line counts only once nothing can follow in it.
    fn lines(&self, ended: bool) -> &[u8] {
        let last = self.bytes.iter().rposition(|byte| *byte == b'\n');
        let complete = if ended {
            self.bytes.len()
        } else {
            last.map_or(0, |at| at + 1)
        };
        &self.bytes[..complete]
    }
}
fn line_ends(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| **byte == b'\n').count()
}
fn lock(output: &Mutex<Output>) -> MutexGuard<'_, Output> {
    output.lock().unwrap_or_else(|e| e.into_inner())
}
struct Keeper<'a>(&'a Mutex<Output>);
impl io::Write for Keeper<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        lock(self.0).add(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The text as a terminal would show it in the end: without colours, and of a progress
/// bar only its last state. The number of lines stays the same.
fn readable(bytes: &[u8]) -> String {
    static SEQUENCE: LazyLock<Regex> = LazyLock::new(|| {
        let sequence = r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b\n]*(?:\x07|\x1b\\)?|[ -/]*[0-~])";
        Regex::new(sequence).expect("valid sequence pattern")
    });
    let text = String::from_utf8_lossy(bytes);
    let mut clean = String::with_capacity(text.len());
    for line in SEQUENCE.replace_all(&text, "").split_inclusive('\n') {
        let shown = line.trim_end_matches(['\n', '\r']);
        let shown = shown.rsplit('\r').next().unwrap_or(shown);
        clean.extend(shown.chars().filter(|c| !c.is_control() || *c == '\t'));
        if line.ends_with('\n') {
            clean.push('\n');
        }
    }
    clean
}

#[cfg(test)]
#[path = "project_runs_tests.rs"]
mod tests;
