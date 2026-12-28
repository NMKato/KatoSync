// Created by Nikolas Kato on 28.12.2026
//! The commands a chat may start in a project. The owner approves the exact line on this
//! device, and a chat can only name it. No shell reads the line: it means the same as in a
//! terminal, or it is refused.
use super::git_status::{working_directory, ApprovedProject, MAX_PROJECTS};
use super::project_files::{locate, Place};
use super::remembered::Entry;
use crate::project_registry::is_excluded_dir_name;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    env,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};

/// The connector passes on no more for one project.
const MAX_COMMANDS: usize = 50;
pub(super) const LINE_UNITS: usize = 500;
const ID_LENGTH: usize = 40;
const MAX_SUGGESTIONS: usize = 60;
/// Folders below the project folder that are searched for suggestions, like `apps/website`.
const DEPTH: usize = 2;
const MAX_FOLDERS: usize = 400;
/// They ask for a password, and nobody could type it.
const ASKS_FOR_PASSWORD: [&str; 5] = ["sudo", "su", "doas", "pkexec", "runas"];

const SHELL: &str = "REMOTE_MCP_COMMAND_NEEDS_SHELL";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ApprovedCommand {
    pub project: ApprovedProject,
    /// What a chat calls it.
    pub id: String,
    /// What the owner approved, word for word.
    pub line: String,
    /// Where it runs, "" for the project folder.
    pub folder: String,
    pub program: PathBuf,
    pub arguments: Vec<String>,
}
impl Entry for ApprovedCommand {
    const PURPOSE: &'static str = "katosync.remote-mcp.commands.v1\n";
    const ENDING: &'static str = "commands.json";
    const MAX: usize = MAX_PROJECTS * MAX_COMMANDS;
}

/// Finds the program behind a line and names the command for chats.
pub(super) fn approve(
    project: &ApprovedProject,
    line: &str,
    folder: &str,
    approved: &[ApprovedCommand],
) -> Result<ApprovedCommand, &'static str> {
    let line = line.trim();
    if line.encode_utf16().count() > LINE_UNITS {
        return Err("REMOTE_MCP_COMMAND_TOO_LONG");
    }
    let mut words = split(line)?.into_iter();
    let name = words.next().ok_or("REMOTE_MCP_COMMAND_EMPTY")?;
    // Only a shell reads "NAME=value" in front of a program.
    if name.contains('=') {
        return Err(SHELL);
    }
    let plain = Path::new(&name).file_stem().unwrap_or_default();
    if ASKS_FOR_PASSWORD
        .iter()
        .any(|name| plain.eq_ignore_ascii_case(name))
    {
        return Err("REMOTE_MCP_COMMAND_NEEDS_PASSWORD");
    }
    let folder: Vec<&str> = folder.trim().split(['/', '\\']).collect();
    let folder: Vec<&str> = folder
        .into_iter()
        .filter(|name| !matches!(*name, "" | "."))
        .collect();
    let folder = folder.join("/");
    if locate(&project.root, &folder) != Ok(Place::Folder) {
        return Err("REMOTE_MCP_COMMAND_FOLDER_UNKNOWN");
    }
    let place = working_directory(&project.root.join(&folder));
    let program = find(&name, &place).ok_or("REMOTE_MCP_COMMAND_PROGRAM_UNKNOWN")?;
    let others: Vec<_> = approved
        .iter()
        .filter(|other| other.project == *project)
        .collect();
    if others
        .iter()
        .any(|other| other.line == line && other.folder == folder)
    {
        return Err("REMOTE_MCP_COMMAND_KNOWN");
    }
    if others.len() >= MAX_COMMANDS {
        return Err("REMOTE_MCP_COMMAND_LIMIT");
    }
    Ok(ApprovedCommand {
        project: project.clone(),
        id: id_for(line, |id| others.iter().any(|other| other.id == id)),
        line: line.into(),
        folder,
        program,
        arguments: words.collect(),
    })
}

/// "npm run test:worker" becomes "npm-run-test-worker", a second one gets a number.
fn id_for(line: &str, taken: impl Fn(&str) -> bool) -> String {
    let line = line.to_ascii_lowercase();
    let words = line.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let mut id = words.join("-");
    id.truncate(ID_LENGTH);
    let id = match id.trim_end_matches('-') {
        "" => "befehl",
        id => id,
    };
    let mut free = id.to_owned();
    let mut number = 1;
    while taken(&free) {
        number += 1;
        free = format!("{id}-{number}");
    }
    free
}

/// Splits at spaces and quotes. Whatever else a shell would act on is refused, because
/// here it would mean something different. Single quotes allow every sign.
fn split(line: &str) -> Result<Vec<String>, &'static str> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    // Windows uses it in paths.
    let escape = |c| c == '\\' && !cfg!(windows);
    for c in line.chars() {
        let for_shell = match quote {
            Some('\'') => false,
            Some(_) => "$`".contains(c) || escape(c),
            None => {
                "|&;<>()$`*?[]{}".contains(c) || escape(c) || word.is_none() && "~#".contains(c)
            }
        };
        if for_shell || c.is_control() && c != '\t' {
            return Err(SHELL);
        }
        match quote {
            Some(open) if open == c => quote = None,
            None if "\"'".contains(c) => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if " \t".contains(c) => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("REMOTE_MCP_COMMAND_QUOTE_OPEN");
    }
    words.extend(word);
    Ok(words)
}

/// Where programs are installed. An app started from the desktop does not know the folders
/// that a terminal adds to its path.
fn places() -> Vec<PathBuf> {
    places_with(&env::var_os("PATH").unwrap_or_default())
}
fn places_with(path: &OsStr) -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let own = [
        ".cargo/bin",
        ".local/bin",
        ".npm-global/bin",
        ".volta/bin",
        ".bun/bin",
        ".deno/bin",
        "go/bin",
    ];
    let mut places: Vec<PathBuf> = own.iter().map(|folder| home.join(folder)).collect();
    if !cfg!(windows) {
        places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    places.extend(env::split_paths(path));
    // With a relative one a project could put its own program in place of any other.
    places.retain(|place| place.is_absolute());
    places
}

/// A name is looked up where programs are installed. A path counts from the folder.
fn find(name: &str, folder: &Path) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) {
        &["com", "exe", "bat", "cmd"]
    } else {
        &[]
    };
    let known = Path::new(name).extension().is_some_and(|ending| {
        endings
            .iter()
            .any(|known| ending.eq_ignore_ascii_case(known))
    });
    let names = if endings.is_empty() || known {
        vec![name.to_owned()]
    } else {
        endings
            .iter()
            .map(|ending| format!("{name}.{ending}"))
            .collect()
    };
    let places = if name.contains('/') || cfg!(windows) && name.contains('\\') {
        vec![folder.to_path_buf()]
    } else {
        places()
    };
    let files = places
        .iter()
        .flat_map(|place| names.iter().map(|name| place.join(name)));
    files.into_iter().find(|file| runnable(file))
}
fn runnable(file: &Path) -> bool {
    #[cfg(unix)]
    let executable = |metadata: &fs::Metadata| {
        std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = |_: &fs::Metadata| true;
    fs::metadata(file).is_ok_and(|metadata| metadata.is_file() && executable(&metadata))
}

/// What a program finds by name. First its own neighbours, like `node` next to `npm`.
pub(super) fn search_path(program: &Path) -> OsString {
    let target = fs::canonicalize(program).unwrap_or_default();
    let neighbours = [program, &target].into_iter().filter_map(Path::parent);
    let neighbours = neighbours
        .map(working_directory)
        .filter(|place| place.is_absolute());
    env::join_paths(neighbours.chain(places()))
        .unwrap_or_else(|_| env::var_os("PATH").unwrap_or_default())
}

// ---- Suggestions -------------------------------------------------------------
/// A command the project itself knows. The owner approves it with one click.
#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Suggestion {
    pub line: String,
    pub folder: String,
    /// What stands behind a script of the project.
    pub script: Option<String>,
}

pub(super) fn suggestions(project: &ApprovedProject) -> Vec<Suggestion> {
    let mut found = Vec::new();
    let mut folders = VecDeque::from([(String::new(), 0)]);
    let mut left = MAX_FOLDERS;
    while let (Some((folder, depth)), 1..) = (folders.pop_front(), left) {
        left -= 1;
        let place = project.root.join(&folder);
        for (line, script) in known_by(&place, &project.root) {
            let program = split(&line)
                .ok()
                .and_then(|words| find(words.first()?, &place));
            if program.is_some() {
                found.push(Suggestion {
                    line,
                    folder: folder.clone(),
                    script,
                });
            }
        }
        if depth < DEPTH {
            folders.extend(below(&place).into_iter().map(|name| {
                let path = if folder.is_empty() {
                    name
                } else {
                    format!("{folder}/{name}")
                };
                (path, depth + 1)
            }));
        }
    }
    found.truncate(MAX_SUGGESTIONS);
    found
}

/// The folders that belong to the project, by name.
fn below(place: &Path) -> Vec<String> {
    let entries = fs::read_dir(place).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.path().join(".git").exists())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !is_excluded_dir_name(name))
        .collect();
    names.sort_unstable();
    names
}

fn known_by(place: &Path, root: &Path) -> Vec<(String, Option<String>)> {
    let read = |name: &str| {
        let file = place.join(name);
        let small = fs::metadata(&file).is_ok_and(|metadata| metadata.len() < 1_000_000);
        small.then(|| fs::read_to_string(file).ok()).flatten()
    };
    let mut lines = Vec::new();
    let package = read("package.json").and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(scripts) = package
        .as_ref()
        .and_then(|package| package["scripts"].as_object())
    {
        let manager = package_manager(place, root);
        for (name, script) in scripts.iter().filter(|(name, _)| everyday(name)) {
            let is_name = |word: &String| split(word).is_ok_and(|words| words == [name.as_str()]);
            if let Some(word) = [name.clone(), format!("'{name}'")]
                .iter()
                .find(|w| is_name(w))
            {
                let script = script.as_str().map(str::to_owned);
                lines.push((format!("{manager} run {word}"), script));
            }
        }
    }
    for (file, known) in [
        (
            "Cargo.toml",
            &["cargo test", "cargo check", "cargo build"][..],
        ),
        ("Package.swift", &["swift test", "swift build"]),
        ("go.mod", &["go test ./...", "go build ./..."]),
    ] {
        if place.join(file).is_file() {
            lines.extend(known.iter().map(|line| (line.to_string(), None)));
        }
    }
    if read("pyproject.toml").is_some_and(|text| text.contains("pytest")) {
        let own = [".venv/bin/python", ".venv/Scripts/python.exe"];
        let own = own.into_iter().find(|python| place.join(python).is_file());
        let python = own.unwrap_or(if cfg!(windows) { "python" } else { "python3" });
        lines.push((format!("{python} -m pytest"), None));
    }
    let makefile = read("Makefile").unwrap_or_default();
    for target in ["test", "check", "lint", "build"] {
        let rule = |line: &str| {
            let rest = line.strip_prefix(target).map(str::trim_start);
            rest.is_some_and(|rest| rest.starts_with(':') && !rest.starts_with(":="))
        };
        if makefile.lines().any(rule) {
            lines.push((format!("make {target}"), None));
        }
    }
    lines
}

/// Tests, checks and builds. Whoever wants a chat to publish something, or to start what
/// never ends, writes that line themselves.
fn everyday(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let starts = |known: &[&str]| {
        let mut words = name.split(|c: char| !c.is_ascii_alphanumeric());
        words.any(|word| known.iter().any(|known| word.starts_with(known)))
    };
    starts(&[
        "test", "check", "lint", "type", "build", "verify", "validate", "format", "compile",
    ]) && !starts(&[
        "watch", "dev", "serve", "start", "preview", "deploy", "publish", "release", "push",
    ])
}

/// The one that wrote the nearest lock file.
fn package_manager(place: &Path, root: &Path) -> &'static str {
    let locks = [
        ("package-lock.json", "npm"),
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ];
    let folders = place
        .ancestors()
        .take_while(|folder| folder.starts_with(root));
    folders
        .flat_map(|folder| locks.map(|(file, manager)| (folder.join(file), manager)))
        .find(|(file, _)| file.is_file())
        .map_or("npm", |(_, manager)| manager)
}

#[cfg(test)]
#[path = "project_commands_tests.rs"]
mod tests;
