// Created by Nikolas Kato on 27.12.2026
//! Git questions about one approved project: visible files, status, history and changes.
//! Every call only reads. Names from the chat reach Git as literal paths or as commit IDs.
use super::git_status::{capture, without_filters, Captured};
use super::project_contract::{
    clip, json_bytes, page, relative, ChangedFile, Commit, DiffAnswer, DiffFile, Failure, GitDiff,
    GitLog, LogAnswer, StatusAnswer, ANSWER_BYTES, LIST_BYTES, MAX_FILES, TEXT_BYTES,
};
use super::project_files::{clutter, locate, protected, Visible};
use super::project_mask::{mask, mask_diff};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tokio::time::Instant;

const LIST_OUTPUT: usize = 32 * 1024 * 1024;
const STATUS_OUTPUT: usize = 4 * 1024 * 1024;
const PATCH_OUTPUT: usize = 4 * 1024 * 1024;
/// Windows allows 32,767 characters for one command.
const COMMAND_CHARS: usize = 24_000;
/// The user's settings that decide which files exist for Git and how lines end.
const PERSONAL: &str = r"^core\.(autocrlf|eol|excludesfile|longpaths)$";
/// The project's own settings neither start a program nor change how a diff looks.
const DIFF: [&str; 10] = [
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--ignore-submodules=all",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-M",
];

pub(super) struct Git {
    root: PathBuf,
    until: Instant,
    settings: Vec<String>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end().to_owned()
}
fn commit_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
fn failure(code: &str) -> Failure {
    match code {
        "REMOTE_MCP_GIT_DEADLINE" => Failure::TimeLimit,
        _ => Failure::LocalError,
    }
}
fn paths<'a>(path: &'a str) -> impl Iterator<Item = &'a str> {
    ["--"].into_iter().chain((!path.is_empty()).then_some(path))
}

impl Git {
    /// Confirms that the approved folder still is the top of its repository.
    pub(super) async fn open(root: &Path, until: Instant) -> Result<Self, Failure> {
        if !root.is_dir() {
            return Err(Failure::ProjectUnavailable);
        }
        let (top, own, filters) = tokio::join!(
            capture(
                root,
                &["rev-parse", "--show-toplevel"],
                false,
                until,
                16_384
            ),
            capture(
                root,
                &["config", "--null", "--type=path", "--get-regexp", PERSONAL],
                true,
                until,
                16_384
            ),
            without_filters(root, until)
        );
        let (top, own) = (top.map_err(failure)?, own.map_err(failure)?);
        // One means that none of them is set. Without the ignore list of the user,
        // files could appear that they believe hidden, so any other result stops here.
        if top.code != 0
            || !matches!(own.code, 0 | 1)
            || fs::canonicalize(text(&top.bytes)).ok().as_deref() != Some(root)
        {
            return Err(Failure::ProjectUnavailable);
        }
        let mut settings = vec![
            "--literal-pathspecs".into(),
            "-c".into(),
            "core.quotePath=false".into(),
        ];
        for record in own.bytes.split(|byte| *byte == 0) {
            if let Some((name, value)) = String::from_utf8_lossy(record).split_once('\n') {
                settings.extend(["-c".into(), format!("{name}={value}")]);
            }
        }
        settings.extend(filters.map_err(failure)?);
        Ok(Self {
            root: root.to_path_buf(),
            until,
            settings,
        })
    }

    async fn run<'a>(
        &self,
        args: impl IntoIterator<Item = &'a str>,
        limit: usize,
    ) -> Result<Captured, Failure> {
        let mut all: Vec<&str> = self.settings.iter().map(String::as_str).collect();
        for arg in args {
            all.push(arg);
        }
        capture(&self.root, &all, false, self.until, limit)
            .await
            .map_err(failure)
    }

    /// Complete output of a call that must succeed.
    async fn output<'a>(
        &self,
        args: impl IntoIterator<Item = &'a str>,
        limit: usize,
    ) -> Result<Vec<u8>, Failure> {
        let output = self.run(args, limit).await?;
        if output.code != 0 || output.cut {
            return Err(Failure::LocalError);
        }
        Ok(output.bytes)
    }

    pub(super) async fn visible(&self, path: &str) -> Result<Visible, Failure> {
        let args = [
            "ls-files",
            "-t",
            "-z",
            "--cached",
            "--others",
            "--deleted",
            "--exclude-standard",
        ];
        let output = self
            .output(args.into_iter().chain(paths(path)), LIST_OUTPUT)
            .await?;
        Ok(Visible::from_git(&output))
    }

    async fn commit(&self, name: &str) -> Result<Option<String>, Failure> {
        let name = format!("{name}^{{commit}}");
        let output = self
            .run(["rev-parse", "--verify", "--quiet", &name], 4_096)
            .await?;
        let id = text(&output.bytes);
        Ok((output.code == 0 && commit_id(&id)).then_some(id))
    }

    /// History and changes also know paths that are no longer on the disk.
    fn allowed(&self, path: &str) -> Result<(), Failure> {
        if hidden(path, false) || hidden(path, true) && !self.root.join(path).is_file() {
            return Err(Failure::PathProtected);
        }
        Ok(())
    }

    pub(super) async fn status(&self) -> Result<StatusAnswer, Failure> {
        let mut output = None;
        // Single names first. A huge folder that nobody added is shown as one entry.
        for untracked in ["--untracked-files=all", "--untracked-files=normal"] {
            let args = [
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--ignore-submodules=all",
                untracked,
            ];
            let found = self.run(args, STATUS_OUTPUT).await?;
            if found.code != 0 {
                return Err(Failure::LocalError);
            }
            if !found.cut {
                output = Some(found.bytes);
                break;
            }
        }
        Ok(read_status(&output.ok_or(Failure::LocalError)?))
    }

    pub(super) async fn log(&self, input: &GitLog) -> Result<LogAnswer, Failure> {
        self.allowed(&input.path)?;
        let start = self
            .commit(input.revision.as_deref().unwrap_or("HEAD"))
            .await?;
        let Some(start) = start else {
            return match input.revision {
                Some(_) => Err(Failure::UnknownRevision),
                None => Ok(LogAnswer {
                    commits: Vec::new(),
                    more: false,
                }),
            };
        };
        let count = format!("--max-count={}", input.max_count + 1);
        let args = [
            "log",
            "-z",
            "--no-show-signature",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%H%x00%cI%x00%an%x00%s",
            &count,
            &start,
        ];
        let output = self
            .output(args.into_iter().chain(paths(&input.path)), STATUS_OUTPUT)
            .await?;
        let output = String::from_utf8_lossy(&output);
        let fields: Vec<&str> = output.split('\0').collect();
        let mut commits: Vec<Commit> = fields
            .chunks_exact(4)
            .map(|commit| Commit {
                id: commit[0].into(),
                // A damaged date must not cost the whole history.
                date: match commit[1].len() {
                    20 | 25 => commit[1].into(),
                    _ => "1970-01-01T00:00:00Z".into(),
                },
                author: clip(commit[2], 100),
                subject: clip(&mask(commit[3], "").text, 300),
            })
            .collect();
        let more = commits.len() > input.max_count;
        commits.truncate(input.max_count);
        Ok(LogAnswer { commits, more })
    }

    pub(super) async fn diff(&self, input: &GitDiff) -> Result<DiffAnswer, Failure> {
        self.allowed(&input.path)?;
        let (from, to, message) = self.range(input).await?;
        let old = match &from {
            Some(id) => id.clone(),
            // The first commit has nothing before it.
            None => text(
                &self
                    .output(["hash-object", "-t", "tree", "--stdin"], 128)
                    .await?,
            ),
        };
        let new = to.clone();
        let range: Vec<&str> = [old.as_str()].into_iter().chain(new.as_deref()).collect();
        let list = DIFF
            .into_iter()
            .chain(["--raw", "--numstat", "-z"])
            .chain(range.iter().copied())
            .chain(paths(&input.path));
        let mut changes = read_changes(&self.output(list, STATUS_OUTPUT).await?);
        if to.is_none() {
            let args = ["ls-files", "-z", "--others", "--exclude-standard"];
            let added = self
                .output(args.into_iter().chain(paths(&input.path)), LIST_OUTPUT)
                .await?;
            changes.extend(new_files(&added));
        }
        let before = changes.len();
        changes.retain(|change| change.paths.iter().all(|path| !hidden(path, change.folder)));
        let mut answer = DiffAnswer {
            from,
            to,
            message,
            files: Vec::new(),
            total: changes.len(),
            protected: before - changes.len(),
            page: page("", input.start_line, 1, 1),
        };
        if before == 0 && !input.path.is_empty() {
            // Tells a mistyped path from one without changes.
            locate(&self.root, &input.path)?;
        }
        let (patch, cut) = self.patches(&range, &changes).await?;
        let mut list = 0;
        for change in changes {
            let path = change.paths.last().cloned().unwrap_or_default();
            list += json_bytes(&path) + 60;
            if answer.files.len() == MAX_FILES || list > LIST_BYTES {
                break;
            }
            answer.files.push(DiffFile {
                path,
                state: change.state,
                added: change.added,
                deleted: change.deleted,
            });
        }
        let used = answer.message.as_deref().map_or(0, json_bytes) + list.min(LIST_BYTES);
        let room = TEXT_BYTES.min(ANSWER_BYTES - used);
        answer.page = page(&mask_diff(&patch).text, input.start_line, usize::MAX, room);
        answer.page.shortened |= cut;
        Ok(answer)
    }

    /// The two states to compare, and the message when it is a single commit.
    async fn range(
        &self,
        input: &GitDiff,
    ) -> Result<(Option<String>, Option<String>, Option<String>), Failure> {
        if let Some(name) = &input.commit {
            let commit = self.commit(name).await?.ok_or(Failure::UnknownRevision)?;
            let args = [
                "log",
                "-1",
                "--no-show-signature",
                "--no-color",
                "--encoding=UTF-8",
                "--format=%P%x00%B",
                &commit,
            ];
            let output = self.output(args, STATUS_OUTPUT).await?;
            let output = String::from_utf8_lossy(&output);
            let (parents, message) = output.split_once('\0').ok_or(Failure::LocalError)?;
            let parent = parents.split(' ').next().filter(|id| commit_id(id));
            return Ok((
                parent.map(str::to_owned),
                Some(commit),
                Some(commit_message(message)),
            ));
        }
        let head = self.commit("HEAD").await?;
        if let Some(name) = &input.base {
            let base = self.commit(name).await?.ok_or(Failure::UnknownRevision)?;
            let head = head.ok_or(Failure::UnknownRevision)?;
            let output = self.run(["merge-base", &base, &head], 4_096).await?;
            let fork = text(&output.bytes);
            if output.code != 0 || !commit_id(&fork) {
                return Err(Failure::UnknownRevision);
            }
            return Ok((Some(fork), Some(head), None));
        }
        Ok((head, None, None))
    }

    /// Asks only for files that may be shown. Nothing else can appear in the text.
    async fn patches(&self, range: &[&str], changes: &[Change]) -> Result<(String, bool), Failure> {
        let mut bytes = Vec::new();
        let mut rest: Vec<&Change> = changes.iter().filter(|c| c.state != "?").collect();
        while !rest.is_empty() {
            let mut chars = 0;
            let fits = rest
                .iter()
                .take_while(|change| {
                    chars += change
                        .paths
                        .iter()
                        .map(|path| path.len() + 3)
                        .sum::<usize>();
                    chars <= COMMAND_CHARS
                })
                .count()
                .max(1);
            let later = rest.split_off(fits);
            let args = DIFF
                .into_iter()
                .chain(["--patch", "-U3"])
                .chain(range.iter().copied())
                .chain(["--"])
                .chain(rest.iter().flat_map(|c| c.paths.iter().map(String::as_str)));
            let found = self.run(args, PATCH_OUTPUT - bytes.len()).await?;
            if found.code != 0 {
                return Err(Failure::LocalError);
            }
            bytes.extend(found.bytes);
            if found.cut {
                return Ok((String::from_utf8_lossy(&bytes).into_owned(), true));
            }
            rest = later;
        }
        Ok((String::from_utf8_lossy(&bytes).into_owned(), false))
    }
}

fn hidden(path: &str, folder: bool) -> bool {
    !relative(path) || !path.is_empty() && protected(path, folder)
}

/// Reads `git status --porcelain=v2 --branch -z`.
fn read_status(output: &[u8]) -> StatusAnswer {
    let output = String::from_utf8_lossy(output);
    let mut records = output.split('\0');
    let mut answer = StatusAnswer::default();
    let (mut size, mut compared) = (0, false);
    while let Some(record) = records.next() {
        let Some((kind, rest)) = record.split_once(' ') else {
            continue;
        };
        // Number of fields in front of the path.
        let skip = match kind {
            "#" => {
                compared |= rest.starts_with("branch.ab ");
                read_branch(rest, &mut answer);
                continue;
            }
            "1" => 7,
            "2" => 8,
            "u" => 9,
            "?" => 0,
            _ => continue,
        };
        let Some(path) = rest.splitn(skip + 1, ' ').nth(skip) else {
            continue;
        };
        let old = if kind == "2" { records.next() } else { None };
        // A whole folder that nobody added yet ends with a slash.
        let (path, folder) = match path.strip_suffix('/') {
            Some(path) => (path, true),
            None => (path, false),
        };
        if hidden(path, folder) || old.is_some_and(|old| hidden(old, false)) {
            answer.protected += 1;
            continue;
        }
        answer.total += 1;
        size += json_bytes(path) + 28;
        if answer.files.len() < MAX_FILES && size <= TEXT_BYTES {
            answer.files.push(ChangedFile {
                state: match kind {
                    "?" => "??".into(),
                    _ => rest
                        .chars()
                        .take(2)
                        .map(|c| if c == '.' { ' ' } else { c })
                        .collect(),
                },
                path: path.into(),
            });
        }
    }
    // Git still names an upstream that was deleted, but has nothing to compare it with.
    if !compared {
        answer.upstream = None;
    }
    answer
}
fn read_branch(line: &str, answer: &mut StatusAnswer) {
    let Some((name, value)) = line.split_once(' ') else {
        return;
    };
    match name {
        "branch.oid" if commit_id(value) => answer.head = Some(value.into()),
        "branch.head" if value != "(detached)" => answer.branch = Some(clip(value, 255)),
        "branch.upstream" => answer.upstream = Some(clip(value, 255)),
        "branch.ab" => {
            let mut counts = value
                .split(' ')
                .map(|count| count.trim_start_matches(['+', '-']).parse().unwrap_or(0));
            answer.ahead = counts.next().unwrap_or(0);
            answer.behind = counts.next().unwrap_or(0);
        }
        _ => {}
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Change {
    state: String,
    /// The old and the new name of a renamed file, otherwise one name.
    paths: Vec<String>,
    folder: bool,
    added: Option<u64>,
    deleted: Option<u64>,
}

/// Reads `git diff --raw --numstat -z`: all states first, then all line counts.
fn read_changes(output: &[u8]) -> Vec<Change> {
    let output = String::from_utf8_lossy(output);
    let mut records = output.split('\0').filter(|record| !record.is_empty());
    let mut changes: Vec<Change> = Vec::new();
    let mut known: HashMap<Vec<String>, usize> = HashMap::new();
    while let Some(record) = records.next() {
        if let Some(raw) = record.strip_prefix(':') {
            let state = raw
                .rsplit(' ')
                .next()
                .and_then(|state| state.chars().next());
            let state = state.filter(|c| "MTADRC".contains(*c)).unwrap_or('M');
            let names = if matches!(state, 'R' | 'C') { 2 } else { 1 };
            let paths: Vec<String> = records.by_ref().take(names).map(str::to_owned).collect();
            known.insert(paths.clone(), changes.len());
            changes.push(Change {
                state: state.into(),
                paths,
                folder: false,
                added: None,
                deleted: None,
            });
            continue;
        }
        let mut fields = record.splitn(3, '\t');
        let (added, deleted) = (fields.next(), fields.next());
        let paths: Vec<String> = match fields.next() {
            Some(path) if !path.is_empty() => vec![path.into()],
            _ => records.by_ref().take(2).map(str::to_owned).collect(),
        };
        if let Some(change) = known.get(&paths).and_then(|at| changes.get_mut(*at)) {
            // Git writes a dash for files that are not text.
            change.added = added.and_then(|count| count.parse().ok());
            change.deleted = deleted.and_then(|count| count.parse().ok());
        }
    }
    changes
}

fn new_files(output: &[u8]) -> Vec<Change> {
    let mut seen = HashSet::new();
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty() && seen.insert(*path))
        .map(|path| String::from_utf8_lossy(path))
        .filter(|path| !clutter(path))
        .map(|path| Change {
            state: "?".into(),
            folder: path.ends_with('/'),
            paths: vec![path.trim_end_matches('/').to_owned()],
            added: None,
            deleted: None,
        })
        .collect()
}

/// Without credentials and mail addresses, at most 4,000 characters long.
fn commit_message(message: &str) -> String {
    static MAIL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" ?<[^<>\s@]+@[^<>\s]+>").expect("valid mail pattern"));
    let message = mask(message.trim_end(), "").text;
    let message = MAIL.replace_all(&message, "");
    let (mut units, mut out) = (0, String::new());
    for c in message.chars() {
        units += c.len_utf16();
        if units >= 4_000 {
            out.push('…');
            break;
        }
        out.push(if c.is_ascii_control() && !matches!(c, '\n' | '\t') {
            ' '
        } else {
            c
        });
    }
    out
}
