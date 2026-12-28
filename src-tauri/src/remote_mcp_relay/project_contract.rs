// Created by Nikolas Kato on 27.12.2026
//! What a chat may ask this device for and the exact shape of every answer. The
//! connector drops anything that differs, so names and limits here match its contract.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use uuid::Uuid;

pub(super) const TOOLS: [&str; 10] = [
    "katosync_git_status",
    "katosync_list_directory",
    "katosync_read_file",
    "katosync_search",
    "katosync_git_log",
    "katosync_git_diff",
    "katosync_list_commands",
    "katosync_run_command",
    "katosync_read_output",
    "katosync_stop_command",
];
/// The connector accepts 64 KiB of JSON. The parts of one answer stay below that together:
/// its text or longest list, a shorter list next to the text, and everything in total.
pub(super) const ANSWER_BYTES: usize = 62_000;
pub(super) const TEXT_BYTES: usize = 44_000;
pub(super) const LIST_BYTES: usize = 14_000;
pub(super) const MAX_FILES: usize = 300;
const LINE_CHARS: usize = 2_000;
const PATH_UNITS: usize = 1_024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    PathNotFound,
    PathProtected,
    OtherRepository,
    NotAFile,
    NotADirectory,
    NotText,
    FileTooLarge,
    InvalidPattern,
    UnknownRevision,
    TimeLimit,
    CommandUnknown,
    CommandRunning,
    TooManyRuns,
    RunUnknown,
    ProgramMissing,
    ProjectUnavailable,
    LocalError,
}
impl Failure {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::PathNotFound => "PATH_NOT_FOUND",
            Self::PathProtected => "PATH_PROTECTED",
            Self::OtherRepository => "OTHER_REPOSITORY",
            Self::NotAFile => "NOT_A_FILE",
            Self::NotADirectory => "NOT_A_DIRECTORY",
            Self::NotText => "NOT_TEXT",
            Self::FileTooLarge => "FILE_TOO_LARGE",
            Self::InvalidPattern => "INVALID_PATTERN",
            Self::UnknownRevision => "UNKNOWN_REVISION",
            Self::TimeLimit => "TIME_LIMIT",
            Self::CommandUnknown => "COMMAND_UNKNOWN",
            Self::CommandRunning => "COMMAND_RUNNING",
            Self::TooManyRuns => "TOO_MANY_RUNS",
            Self::RunUnknown => "RUN_UNKNOWN",
            Self::ProgramMissing => "PROGRAM_MISSING",
            Self::ProjectUnavailable => "PROJECT_UNAVAILABLE",
            Self::LocalError => "LOCAL_ERROR",
        }
    }
}

/// The time one call may take. Dropping the call ends the work at its next check.
#[derive(Clone)]
pub(super) struct Budget {
    pub until: Instant,
    pub stop: Arc<AtomicBool>,
}
impl Budget {
    pub(super) fn over(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || Instant::now() >= self.until
    }
}

// ---- Questions ---------------------------------------------------------------
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ListDirectory {
    pub path: String,
    pub depth: usize,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadFile {
    pub path: String,
    pub start_line: usize,
    pub max_lines: usize,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum SearchKind {
    Text,
    Regex,
    Filename,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Search {
    pub query: String,
    pub kind: SearchKind,
    pub path: String,
    pub case_sensitive: bool,
    pub max_results: usize,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct GitLog {
    #[serde(rename = "ref")]
    pub revision: Option<String>,
    pub path: String,
    pub max_count: usize,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct GitDiff {
    pub commit: Option<String>,
    pub base: Option<String>,
    pub path: String,
    pub start_line: usize,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RunCommand {
    pub command_id: String,
    pub wait_seconds: u64,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadOutput {
    pub run_id: Uuid,
    /// The last lines without it.
    pub start_line: Option<usize>,
    pub max_lines: usize,
    pub wait_seconds: u64,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StopCommand {
    pub run_id: Uuid,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Debug)]
pub(super) enum Call {
    GitStatus,
    ListDirectory(ListDirectory),
    ReadFile(ReadFile),
    Search(Search),
    GitLog(GitLog),
    GitDiff(GitDiff),
    ListCommands,
    RunCommand(RunCommand),
    ReadOutput(ReadOutput),
    StopCommand(StopCommand),
}
impl Call {
    /// The connector already checked and completed the arguments. The device checks them
    /// again, because it is the side that opens files and starts Git.
    pub(super) fn read(tool: &str, arguments: Value) -> Result<Self, Failure> {
        fn read<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Failure> {
            serde_json::from_value(value).map_err(|_| Failure::LocalError)
        }
        let line = 1..=10_000_000;
        let wait = 0..=40;
        let (call, valid) = match tool {
            "katosync_git_status" => {
                let Nothing {} = read(arguments)?;
                (Self::GitStatus, true)
            }
            "katosync_list_directory" => {
                let input: ListDirectory = read(arguments)?;
                let valid = relative(&input.path) && (1..=6).contains(&input.depth);
                (Self::ListDirectory(input), valid)
            }
            "katosync_read_file" => {
                let input: ReadFile = read(arguments)?;
                let valid = relative(&input.path)
                    && line.contains(&input.start_line)
                    && (1..=2_000).contains(&input.max_lines);
                (Self::ReadFile(input), valid)
            }
            "katosync_search" => {
                let input: Search = read(arguments)?;
                let valid = relative(&input.path)
                    && (1..=200).contains(&input.query.encode_utf16().count())
                    && !input
                        .query
                        .chars()
                        .any(|c| c.is_ascii_control() && c != '\t')
                    && (1..=200).contains(&input.max_results);
                (Self::Search(input), valid)
            }
            "katosync_git_log" => {
                let input: GitLog = read(arguments)?;
                let valid = relative(&input.path)
                    && input.revision.as_deref().is_none_or(revision)
                    && (1..=100).contains(&input.max_count);
                (Self::GitLog(input), valid)
            }
            "katosync_git_diff" => {
                let input: GitDiff = read(arguments)?;
                let valid = relative(&input.path)
                    && input.commit.as_deref().is_none_or(revision)
                    && input.base.as_deref().is_none_or(revision)
                    && (input.commit.is_none() || input.base.is_none())
                    && line.contains(&input.start_line);
                (Self::GitDiff(input), valid)
            }
            "katosync_list_commands" => {
                let Nothing {} = read(arguments)?;
                (Self::ListCommands, true)
            }
            // The name is looked up in the approved commands and goes nowhere else.
            "katosync_run_command" => {
                let input: RunCommand = read(arguments)?;
                let valid = wait.contains(&input.wait_seconds);
                (Self::RunCommand(input), valid)
            }
            "katosync_read_output" => {
                let input: ReadOutput = read(arguments)?;
                let valid = input.start_line.is_none_or(|start| line.contains(&start))
                    && (1..=2_000).contains(&input.max_lines)
                    && wait.contains(&input.wait_seconds);
                (Self::ReadOutput(input), valid)
            }
            "katosync_stop_command" => (Self::StopCommand(read(arguments)?), true),
            _ => return Err(Failure::LocalError),
        };
        if valid {
            Ok(call)
        } else {
            Err(Failure::LocalError)
        }
    }

    /// What the call was about, for the list of recent calls in the app.
    pub(super) fn subject(&self) -> &str {
        match self {
            // For a run its answer names the command.
            Self::GitStatus | Self::ListCommands | Self::ReadOutput(_) | Self::StopCommand(_) => "",
            Self::RunCommand(input) => &input.command_id,
            Self::ListDirectory(input) => &input.path,
            Self::ReadFile(input) => &input.path,
            Self::Search(input) => &input.query,
            Self::GitLog(input) => input.revision.as_deref().unwrap_or(&input.path),
            Self::GitDiff(input) => input
                .commit
                .as_deref()
                .or(input.base.as_deref())
                .unwrap_or(&input.path),
        }
    }
}

/// A path below the project folder with "/" between names, or "" for the folder itself.
pub(super) fn relative(path: &str) -> bool {
    path.is_empty()
        || path.encode_utf16().count() <= PATH_UNITS
            && !path.contains('\\')
            && !path.chars().any(|c| c.is_ascii_control())
            && path.split('/').all(|part| {
                !matches!(part, "" | "." | "..") && !(cfg!(windows) && part.contains(':'))
            })
}

/// Starts with a letter or number, so it can never be read as a Git option.
fn revision(name: &str) -> bool {
    name.encode_utf16().count() <= 200
        && name.starts_with(char::is_alphanumeric)
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._/@~^+#=-".contains(c))
}

// ---- Answers -----------------------------------------------------------------
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Answer {
    GitStatus(StatusAnswer),
    ListDirectory(DirectoryAnswer),
    ReadFile(FileAnswer),
    Search(SearchAnswer),
    GitLog(LogAnswer),
    GitDiff(DiffAnswer),
    Commands(CommandsAnswer),
    Run(RunAnswer),
}
#[derive(Debug, Serialize)]
pub(super) struct ChangedFile {
    pub state: String,
    pub path: String,
}
#[derive(Debug, Default, Serialize)]
pub(super) struct StatusAnswer {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub files: Vec<ChangedFile>,
    pub total: usize,
    pub protected: usize,
}
#[derive(Debug, Serialize)]
pub(super) struct Entry {
    pub path: String,
    /// "file", "dir" or "repo" for another repository inside this one.
    pub kind: &'static str,
    /// Bytes of a file, number of files in a folder.
    pub size: u64,
}
#[derive(Debug, Serialize)]
pub(super) struct DirectoryAnswer {
    pub path: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
    pub protected: usize,
}
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    pub text: String,
    pub start_line: usize,
    pub lines: usize,
    pub total_lines: usize,
    pub shortened: bool,
}
#[derive(Debug, Serialize)]
pub(super) struct FileAnswer {
    pub path: String,
    pub bytes: usize,
    /// Missing as soon as something in the file is hidden.
    pub sha256: Option<String>,
    #[serde(flatten)]
    pub page: Page,
    pub protected: usize,
}
#[derive(Debug, Serialize)]
pub(super) struct Match {
    pub path: String,
    pub line: usize,
    pub text: String,
}
#[derive(Debug, Serialize)]
pub(super) struct SearchAnswer {
    pub matches: Vec<Match>,
    pub files: usize,
    pub searched: usize,
    pub truncated: bool,
}
#[derive(Debug, Serialize)]
pub(super) struct Commit {
    pub id: String,
    pub date: String,
    pub author: String,
    pub subject: String,
}
#[derive(Debug, Serialize)]
pub(super) struct LogAnswer {
    pub commits: Vec<Commit>,
    pub more: bool,
}
#[derive(Debug, Serialize)]
pub(super) struct DiffFile {
    pub path: String,
    pub state: String,
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}
#[derive(Debug, Serialize)]
pub(super) struct DiffAnswer {
    pub from: Option<String>,
    pub to: Option<String>,
    pub message: Option<String>,
    pub files: Vec<DiffFile>,
    pub total: usize,
    pub protected: usize,
    #[serde(flatten)]
    pub page: Page,
}

#[derive(Debug, Serialize)]
pub(super) struct OfferedCommand {
    pub id: String,
    pub line: String,
    pub folder: String,
}
#[derive(Debug, Serialize)]
pub(super) struct CommandsAnswer {
    pub commands: Vec<OfferedCommand>,
    pub runs: Vec<RunInfo>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RunState {
    Running,
    Finished,
    Stopped,
    TimeLimit,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunInfo {
    pub run_id: Uuid,
    pub command_id: String,
    pub state: RunState,
    /// Only a command that ended on its own has one.
    pub exit_code: Option<i64>,
    /// Seconds since its start, and how long it took or has been running.
    pub ago: u64,
    pub seconds: u64,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunAnswer {
    #[serde(flatten)]
    pub run: RunInfo,
    /// Only the end of a long output is kept.
    pub first_line: usize,
    #[serde(flatten)]
    pub page: Page,
    pub protected: usize,
}

// ---- Text --------------------------------------------------------------------
/// Bytes this text takes inside a JSON string.
pub(super) fn json_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if c < ' ' => 6,
            c => c.len_utf8(),
        })
        .sum()
}

/// One line without control characters, at most `max` UTF-16 units long.
pub(super) fn clip(text: &str, max: usize) -> String {
    let mut line: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_control() && c != '\t' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect();
    if line.encode_utf16().count() > max {
        let mut units = 0;
        let end = line
            .char_indices()
            .find(|(_, c)| {
                units += c.len_utf16();
                units >= max
            })
            .map_or(line.len(), |(at, _)| at);
        line.truncate(end);
        line.push('…');
    }
    line
}

/// What a page shows of a line, and whether that is all of it.
fn shown(line: &str) -> (&str, bool) {
    let end = line.char_indices().nth(LINE_CHARS).map(|(at, _)| at);
    (&line[..end.unwrap_or(line.len())], end.is_none())
}
fn shown_bytes(line: &str) -> usize {
    json_bytes(shown(line).0) + 5
}

/// The line on which the last page starts, for `page` with the same limits.
pub(super) fn last_page(text: &str, max_lines: usize, max_bytes: usize) -> usize {
    let mut bytes = 0;
    let fits = |line: &&str| {
        bytes += shown_bytes(line);
        bytes <= max_bytes
    };
    let lines = text.lines().rev().take(max_lines).take_while(fits).count();
    text.lines().count().saturating_sub(lines.max(1)) + 1
}

/// Whole lines only, so the next page starts exactly where this one ends.
pub(super) fn page(text: &str, start_line: usize, max_lines: usize, max_bytes: usize) -> Page {
    let mut page = Page {
        start_line,
        total_lines: text.lines().count(),
        ..Page::default()
    };
    let mut bytes = 0;
    for line in text.lines().skip(start_line - 1).take(max_lines) {
        let (shown, whole) = shown(line);
        bytes += shown_bytes(line);
        if page.lines > 0 {
            if bytes > max_bytes {
                break;
            }
            page.text.push('\n');
        }
        page.text.push_str(shown);
        if !whole {
            page.text.push('…');
            page.shortened = true;
        }
        page.lines += 1;
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_are_checked_again_on_the_device() {
        let file = |path: &str| json!({"path":path,"startLine":1,"maxLines":500});
        assert!(Call::read("katosync_read_file", file("src/index.ts")).is_ok());
        for path in [
            "/etc/passwd",
            "../outside",
            "src/../../outside",
            "src//index.ts",
            "src/./index.ts",
            "src/",
            "src\\index.ts",
            "src/a\nb",
            "src/a\u{7f}",
            &"a".repeat(1_025),
        ] {
            assert_eq!(
                Call::read("katosync_read_file", file(path)).unwrap_err(),
                Failure::LocalError,
                "{path:?}"
            );
        }
        assert!(Call::read("katosync_read_file", file(&"a".repeat(1_024))).is_ok());
        for (tool, arguments) in [
            (
                "katosync_read_file",
                json!({"path":"a","startLine":0,"maxLines":500}),
            ),
            (
                "katosync_read_file",
                json!({"path":"a","startLine":1,"maxLines":2001}),
            ),
            ("katosync_read_file", json!({"path":"a","startLine":1})),
            (
                "katosync_read_file",
                json!({"path":"a","startLine":1,"maxLines":5,"raw":true}),
            ),
            ("katosync_list_directory", json!({"path":"","depth":0})),
            ("katosync_list_directory", json!({"path":"","depth":7})),
            ("katosync_git_status", json!({"path":""})),
            (
                "katosync_git_log",
                json!({"ref":null,"path":"","maxCount":101}),
            ),
            ("katosync_write_file", json!({})),
        ] {
            assert_eq!(
                Call::read(tool, arguments.clone()).unwrap_err(),
                Failure::LocalError,
                "{tool} {arguments}"
            );
        }
        let search = |query: &str, max: usize| json!({"query":query,"kind":"text","path":"","caseSensitive":false,"maxResults":max});
        assert!(Call::read("katosync_search", search("a\tb", 200)).is_ok());
        for arguments in [
            search("", 60),
            search("a\nb", 60),
            search(&"ä".repeat(201), 60),
            search("a", 0),
            search("a", 201),
        ] {
            assert!(Call::read("katosync_search", arguments).is_err());
        }
    }

    #[test]
    fn a_revision_never_looks_like_an_option_or_a_range() {
        let log = |name: &str| json!({"ref":name,"path":"","maxCount":30});
        for name in [
            "main",
            "origin/main",
            "HEAD~3",
            "v1.0^",
            "feat/größe#12",
            "a1b2c3d",
        ] {
            assert!(Call::read("katosync_git_log", log(name)).is_ok(), "{name}");
        }
        for name in [
            "",
            "--output=/tmp/x",
            "-n",
            "a..b",
            "main@{1}",
            ":/text",
            "a:b",
            "a b",
            "$(id)",
            &"a".repeat(201),
        ] {
            assert!(Call::read("katosync_git_log", log(name)).is_err(), "{name}");
        }
        let diff = |commit: Value, base: Value| json!({"commit":commit,"base":base,"path":"","startLine":1});
        assert!(Call::read("katosync_git_diff", diff(json!("a1"), Value::Null)).is_ok());
        assert!(Call::read("katosync_git_diff", diff(json!("a1"), json!("main"))).is_err());
        assert!(Call::read("katosync_git_diff", diff(json!("-a"), Value::Null)).is_err());
        assert!(Call::read("katosync_git_diff", diff(Value::Null, json!("-a"))).is_err());
    }

    #[test]
    fn the_time_ends_early_or_when_nobody_waits_any_more() {
        let over = |seconds, stop| {
            let until = Instant::now() + std::time::Duration::from_secs(seconds);
            let stop = Arc::new(AtomicBool::new(stop));
            Budget { until, stop }.over()
        };
        assert_eq!(
            [over(60, false), over(0, false), over(60, true)],
            [false, true, true]
        );
    }

    #[test]
    fn pages_join_to_the_whole_text() {
        let text: String = (1..=5_000)
            .map(|n| format!("Zeile {n} mit Ümlaut 🦊\n"))
            .collect();
        let (mut start, mut seen) = (1, Vec::new());
        loop {
            let part = page(&text, start, 2_000, 8_000);
            assert_eq!(part.total_lines, 5_000);
            assert_eq!(part.text.split('\n').count(), part.lines);
            assert!(serde_json::to_string(&part.text).unwrap().len() <= 8_002);
            assert!(!part.shortened);
            seen.extend(part.text.split('\n').map(str::to_owned));
            start += part.lines;
            if start > part.total_lines {
                break;
            }
        }
        assert_eq!(seen.join("\n") + "\n", text);
    }

    #[test]
    fn page_edges_follow_the_contract() {
        let empty = page("", 1, 500, 8_000);
        assert_eq!(
            (empty.lines, empty.total_lines, empty.text.as_str()),
            (0, 0, "")
        );
        let blank = page("\n", 1, 500, 8_000);
        assert_eq!(
            (blank.lines, blank.total_lines, blank.text.as_str()),
            (1, 1, "")
        );
        let beyond = page("a\nb\n", 3, 500, 8_000);
        assert_eq!(
            (beyond.lines, beyond.total_lines, beyond.text.as_str()),
            (0, 2, "")
        );
        let windows = page("a\r\nb\r\n", 1, 500, 8_000);
        assert_eq!((windows.lines, windows.text.as_str()), (2, "a\nb"));
        let open = page("a\nb", 2, 1, 8_000);
        assert_eq!(
            (open.lines, open.total_lines, open.text.as_str()),
            (1, 2, "b")
        );
        let long = page(&format!("{}\nkurz", "ä".repeat(2_001)), 1, 500, 8_000);
        assert_eq!((long.lines, long.shortened), (2, true));
        assert_eq!(long.text, format!("{}…\nkurz", "ä".repeat(2_000)));
        // Every page moves on, even if its first line alone is too large.
        let tight = page("aaaaaaaaaa\nb\n", 1, 500, 4);
        assert_eq!((tight.lines, tight.text.as_str()), (1, "aaaaaaaaaa"));
        // With the limits in use, the most expensive line fits.
        let control = page(&"\u{1}".repeat(3_000), 1, 1, TEXT_BYTES);
        assert_eq!(control.lines, 1);
        assert!(json_bytes(&control.text) <= TEXT_BYTES);
    }

    #[test]
    fn json_size_and_clipping_count_like_the_connector() {
        for text in [
            "ascii",
            "ä€🦊",
            "\"\\\n\r\t\u{8}\u{c}\u{1}\u{1f}\u{7f}\u{2028}",
            "",
        ] {
            assert_eq!(
                json_bytes(text) + 2,
                serde_json::to_string(text).unwrap().len(),
                "{text:?}"
            );
        }
        assert_eq!(clip("a\tb\u{1b}[0m\r", 20), "a\tb\u{fffd}[0m\u{fffd}");
        assert_eq!(clip("abcd", 4), "abcd");
        assert_eq!(clip("abcde", 4), "abc…");
        for max in 2..8 {
            let clipped = clip("🦊🦊🦊🦊🦊", max);
            assert!(clipped.encode_utf16().count() <= max, "{max}: {clipped}");
            assert!(clipped.ends_with('…'));
        }
    }
}
