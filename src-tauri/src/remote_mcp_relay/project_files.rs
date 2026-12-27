// Created by Nikolas Kato on 27.12.2026
//! Lists, reads and searches the files of one approved project. Git decides what belongs
//! to the project. Of that, excluded folders, credential files and links stay hidden.
use super::project_contract::{
    clip, json_bytes, page, relative, Budget, DirectoryAnswer, Entry, Failure, FileAnswer,
    ListDirectory, Match, ReadFile, Search, SearchAnswer, SearchKind, TEXT_BYTES,
};
use super::project_mask::mask;
use crate::project_registry::{is_excluded_dir_name, is_secret_file_name};
use regex::{Regex, RegexBuilder};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const READ_BYTES: u64 = 4 * 1024 * 1024;
const SEARCH_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 1_000;
const MATCH_UNITS: usize = 400;
const SEARCH_THREADS: usize = 4;
/// Files between two looks at the number of matches.
const SEARCH_BLOCK: usize = 256;

/// What Git lists for a project or one of its folders.
#[derive(Debug, Default)]
pub(super) struct Visible {
    /// In the order of a folder tree. Another repository inside is a single entry.
    pub files: Vec<String>,
    pub protected: usize,
}
impl Visible {
    /// Reads `git ls-files -t -z --cached --others --deleted`.
    pub(super) fn from_git(output: &[u8]) -> Self {
        let (mut listed, mut deleted) = (HashSet::new(), HashSet::new());
        for record in output.split(|byte| *byte == 0) {
            match record {
                [b'H' | b'M' | b'?', b' ', path @ ..] => listed.insert(path),
                [b'R', b' ', path @ ..] => deleted.insert(path),
                // Files that a sparse checkout leaves out are not on this disk.
                _ => false,
            };
        }
        let mut visible = Self::default();
        for path in listed.difference(&deleted) {
            let Ok(path) = std::str::from_utf8(path) else {
                visible.protected += 1;
                continue;
            };
            let (path, nested) = match path.strip_suffix('/') {
                Some(path) => (path, true),
                None => (path, false),
            };
            if clutter(path) {
                continue;
            }
            if !relative(path) || protected(path, nested) {
                visible.protected += 1;
            } else {
                visible.files.push(path.into());
            }
        }
        visible.files.sort_by(|a, b| a.split('/').cmp(b.split('/')));
        visible
    }
}

/// Files that macOS leaves behind on other volumes.
pub(super) fn clutter(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with("._") || name == ".DS_Store"
}

/// Excluded folders and names of credential files, in every part of the path.
pub(super) fn protected(path: &str, folder: bool) -> bool {
    let (parents, name) = path.rsplit_once('/').unwrap_or(("", path));
    !parents.is_empty() && parents.split('/').any(is_excluded_dir_name)
        || if folder {
            is_excluded_dir_name(name)
        } else {
            is_secret_file_name(name)
        }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Folder,
    File,
}

/// Goes through the path name by name, so a link can never lead out of the project.
fn on_disk(root: &Path, path: &str) -> Result<(PathBuf, fs::Metadata), Failure> {
    let mut full = root.to_path_buf();
    let mut metadata = fs::symlink_metadata(root).map_err(|_| Failure::ProjectUnavailable)?;
    for part in path.split('/').filter(|part| !part.is_empty()) {
        let mut names = Path::new(part).components();
        if !matches!((names.next(), names.next()), (Some(Component::Normal(name)), None) if name == part)
        {
            return Err(Failure::PathNotFound);
        }
        full.push(part);
        metadata = fs::symlink_metadata(&full).map_err(|_| Failure::PathNotFound)?;
        if metadata.file_type().is_symlink() {
            return Err(Failure::PathProtected);
        }
    }
    Ok((full, metadata))
}

/// Refuses protected names before it looks at the disk, so the answer never tells
/// whether such a file exists.
pub(super) fn locate(root: &Path, path: &str) -> Result<Place, Failure> {
    if !relative(path) {
        return Err(Failure::LocalError);
    }
    if !path.is_empty() && protected(path, false) {
        return Err(Failure::PathProtected);
    }
    let (full, metadata) = on_disk(root, path)?;
    if !metadata.is_file() && !path.is_empty() && protected(path, true) {
        return Err(Failure::PathProtected);
    }
    let mut folders = full.ancestors().take_while(|folder| *folder != root);
    if folders.any(|folder| folder.join(".git").exists()) {
        return Err(Failure::OtherRepository);
    }
    if metadata.is_file() {
        Ok(Place::File)
    } else if metadata.is_dir() {
        Ok(Place::Folder)
    } else {
        Err(Failure::PathProtected)
    }
}

enum Content {
    Text(Vec<u8>, String),
    NotText,
    TooLarge,
}
fn content(root: &Path, path: &str, limit: u64) -> Result<Content, Failure> {
    let (full, metadata) = on_disk(root, path)?;
    if !metadata.is_file() {
        return Err(Failure::NotAFile);
    }
    if metadata.len() > limit {
        return Ok(Content::TooLarge);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(full)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| Failure::PathNotFound)?;
    if bytes.len() as u64 > limit {
        return Ok(Content::TooLarge);
    }
    if bytes.contains(&0) {
        return Ok(Content::NotText);
    }
    Ok(match std::str::from_utf8(&bytes) {
        Ok(text) => {
            let text = text.to_owned();
            Content::Text(bytes, text)
        }
        Err(_) => Content::NotText,
    })
}

/// `visible` was read for exactly this path.
pub(super) fn read(
    root: &Path,
    visible: &Visible,
    input: &ReadFile,
) -> Result<FileAnswer, Failure> {
    if !visible.files.iter().any(|file| *file == input.path) {
        return Err(Failure::PathNotFound);
    }
    let (bytes, text) = match content(root, &input.path, READ_BYTES)? {
        Content::Text(bytes, text) => (bytes, text),
        Content::NotText => return Err(Failure::NotText),
        Content::TooLarge => return Err(Failure::FileTooLarge),
    };
    let masked = mask(&text, &input.path);
    Ok(FileAnswer {
        path: input.path.clone(),
        bytes: bytes.len(),
        sha256: (masked.hidden == 0).then(|| {
            Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        }),
        page: page(&masked.text, input.start_line, input.max_lines, TEXT_BYTES),
        protected: masked.hidden,
    })
}

/// `visible` was read for exactly this folder.
pub(super) fn list(
    root: &Path,
    visible: &Visible,
    input: &ListDirectory,
) -> Result<DirectoryAnswer, Failure> {
    if !input.path.is_empty() && visible.files.is_empty() && visible.protected == 0 {
        return Err(Failure::PathNotFound);
    }
    // Zero for the folder itself, which Git names when it holds a submodule not fetched yet.
    let level = |path: &str| {
        let below = path.get(input.path.len()..).unwrap_or_default();
        below.split('/').filter(|name| !name.is_empty()).count()
    };
    // Every folder with the number of files below it, however deep they are.
    let mut folders: BTreeMap<&str, u64> = BTreeMap::new();
    for path in &visible.files {
        let mut rest = path.as_str();
        while let Some((folder, _)) = rest.rsplit_once('/') {
            if folder.len() <= input.path.len() {
                break;
            }
            *folders.entry(folder).or_default() += 1;
            rest = folder;
        }
    }
    let mut depth = input.depth;
    let mut shown: Vec<(&str, Option<u64>)> = loop {
        let shown: Vec<_> = folders
            .iter()
            .map(|(path, files)| (*path, Some(*files)))
            .chain(visible.files.iter().map(|path| (path.as_str(), None)))
            .filter(|(path, _)| (1..=depth).contains(&level(path)))
            .collect();
        let bytes: usize = shown.iter().map(|(path, _)| entry_bytes(path)).sum();
        if depth == 1 || shown.len() <= MAX_ENTRIES && bytes <= TEXT_BYTES {
            break shown;
        }
        depth -= 1;
    };
    let mut answer = DirectoryAnswer {
        path: input.path.clone(),
        entries: Vec::new(),
        truncated: depth < input.depth,
        protected: visible.protected,
    };
    shown.sort_by(|(a, _), (b, _)| a.split('/').cmp(b.split('/')));
    let mut bytes = 0;
    for (path, files) in shown {
        bytes += entry_bytes(path);
        if answer.entries.len() == MAX_ENTRIES || bytes > TEXT_BYTES {
            answer.truncated = true;
            break;
        }
        let (kind, size) = match files {
            Some(files) => ("dir", files),
            None => match on_disk(root, path) {
                Ok((_, metadata)) if metadata.is_file() => ("file", metadata.len()),
                Ok((_, metadata)) if metadata.is_dir() => ("repo", 0),
                Err(Failure::PathNotFound) => continue,
                _ => {
                    answer.protected += 1;
                    continue;
                }
            },
        };
        answer.entries.push(Entry {
            path: path.into(),
            kind,
            size,
        });
    }
    Ok(answer)
}
fn entry_bytes(path: &str) -> usize {
    json_bytes(path) + 56
}

/// `visible` was read for exactly the folder or file to search in.
pub(super) fn search(
    root: &Path,
    visible: &Visible,
    input: &Search,
    budget: &Budget,
) -> Result<SearchAnswer, Failure> {
    let pattern = match input.kind {
        SearchKind::Text => regex::escape(&input.query),
        SearchKind::Regex => input.query.clone(),
        SearchKind::Filename => file_pattern(&input.query),
    };
    let pattern = RegexBuilder::new(&pattern)
        .case_insensitive(!input.case_sensitive)
        .size_limit(4 * 1024 * 1024)
        .dfa_size_limit(4 * 1024 * 1024)
        .build()
        .map_err(|_| Failure::InvalidPattern)?;
    if !input.path.is_empty() && visible.files.is_empty() && visible.protected == 0 {
        return Err(Failure::PathNotFound);
    }
    let mut answer = SearchAnswer {
        matches: Vec::new(),
        files: 0,
        searched: 0,
        truncated: false,
    };
    let mut bytes = 0;
    let mut add = |answer: &mut SearchAnswer, found: Match| {
        bytes += json_bytes(&found.path) + json_bytes(&found.text) + 40;
        answer.truncated = answer.matches.len() == input.max_results || bytes > TEXT_BYTES;
        if !answer.truncated {
            if answer
                .matches
                .last()
                .is_none_or(|last| last.path != found.path)
            {
                answer.files += 1;
            }
            answer.matches.push(found);
        }
        !answer.truncated
    };
    if input.kind == SearchKind::Filename {
        let whole = input.query.contains('/') || !input.query.contains(['*', '?']);
        for path in &visible.files {
            answer.searched += 1;
            let name = path.rsplit('/').next().unwrap_or(path);
            let hit = pattern.is_match(if whole { path.as_str() } else { name });
            if hit
                && !add(
                    &mut answer,
                    Match {
                        path: path.clone(),
                        line: 0,
                        text: String::new(),
                    },
                )
            {
                break;
            }
        }
        return Ok(answer);
    }
    for block in visible.files.chunks(SEARCH_BLOCK) {
        let found = search_block(root, block, &pattern, input, budget);
        for (path, lines) in block.iter().zip(found) {
            let Some(lines) = lines else { continue };
            answer.searched += 1;
            for (line, text) in lines {
                if !add(
                    &mut answer,
                    Match {
                        path: path.clone(),
                        line,
                        text,
                    },
                ) {
                    return Ok(answer);
                }
            }
        }
        if budget.over() {
            if answer.matches.is_empty() {
                return Err(Failure::TimeLimit);
            }
            answer.truncated = true;
            break;
        }
    }
    Ok(answer)
}

/// The matches of each file in the order of the files. None for files without text.
fn search_block(
    root: &Path,
    files: &[String],
    pattern: &Regex,
    input: &Search,
    budget: &Budget,
) -> Vec<Option<Vec<(usize, String)>>> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        while !budget.over() {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = files.get(at) else { break };
            found.push((at, search_file(root, path, pattern, input)));
        }
        found
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(SEARCH_THREADS)
        .min(files.len());
    let mut results = vec![None; files.len()];
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
        let mut found = work();
        for other in others {
            found.extend(other.join().unwrap_or_default());
        }
        for (at, lines) in found {
            results[at] = lines;
        }
    });
    results
}

fn search_file(
    root: &Path,
    path: &str,
    pattern: &Regex,
    input: &Search,
) -> Option<Vec<(usize, String)>> {
    let Ok(Content::Text(_, text)) = content(root, path, SEARCH_BYTES) else {
        return None;
    };
    // Only the text that a chat may read is searched. If a hidden value had any influence,
    // expressions could find it out sign by sign.
    let shown = mask(&text, path).text;
    let found = shown.lines().enumerate().filter_map(|(at, line)| {
        let hit = pattern.find(line)?;
        Some((at + 1, excerpt(line, hit.start())))
    });
    Some(found.take(input.max_results + 1).collect())
}

/// The line, or the part around the match when it is very long.
fn excerpt(line: &str, hit: usize) -> String {
    if line.encode_utf16().count() <= MATCH_UNITS {
        return clip(line, MATCH_UNITS);
    }
    let start = line[..hit]
        .char_indices()
        .rev()
        .nth(100)
        .map_or(0, |(at, _)| at);
    let shown = clip(&line[start..], MATCH_UNITS - 1);
    if start == 0 {
        shown
    } else {
        format!("…{shown}")
    }
}

/// `*` and `?` stay inside one name, `**` also crosses folders. Without them any part of
/// the path is enough.
fn file_pattern(query: &str) -> String {
    if !query.contains(['*', '?']) {
        return regex::escape(query);
    }
    let mut pattern = String::from("^");
    let mut rest = query;
    while let Some(first) = rest.chars().next() {
        let (sign, used) = if rest.starts_with("**/") {
            ("(?:.*/)?".into(), 3)
        } else if rest.starts_with("**") {
            (".*".into(), 2)
        } else if first == '*' {
            ("[^/]*".into(), 1)
        } else if first == '?' {
            ("[^/]".into(), 1)
        } else {
            (
                regex::escape(first.encode_utf8(&mut [0; 4])),
                first.len_utf8(),
            )
        };
        pattern.push_str(&sign);
        rest = &rest[used..];
    }
    pattern + "$"
}
