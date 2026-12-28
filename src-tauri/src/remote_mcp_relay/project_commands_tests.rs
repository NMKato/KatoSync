// Created by Nikolas Kato on 28.12.2026
//! Approvals and suggestions with real files and the programs of this computer.
use super::*;
use uuid::Uuid;

struct Folder(ApprovedProject);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0.root);
    }
}
impl Folder {
    fn new() -> Self {
        let root = env::temp_dir().join(format!("katosync-commands-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        Self(ApprovedProject {
            id: "katosync".into(),
            root,
        })
    }
    fn write(&self, path: &str, text: &str) -> PathBuf {
        let file = self.0.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    }
    fn approve(&self, line: &str, folder: &str) -> Result<ApprovedCommand, &'static str> {
        approve(&self.0, line, folder, &[])
    }
    fn suggested(&self) -> Vec<(String, String)> {
        let found = suggestions(&self.0).into_iter();
        found
            .map(|command| (command.folder, command.line))
            .collect()
    }
}

#[test]
fn a_line_means_the_same_as_in_a_terminal_or_is_refused() {
    for (line, words) in [
        ("npm test", &["npm", "test"][..]),
        (
            "  npm \t run   test:worker ",
            &["npm", "run", "test:worker"],
        ),
        (r#"npm run "Alle Tests""#, &["npm", "run", "Alle Tests"]),
        (
            r#"a "b|&;<>()*?[]{}#~ 'c'" d"#,
            &["a", "b|&;<>()*?[]{}#~ 'c'", "d"],
        ),
        ("a '$HOME `x` \"y\"' ''", &["a", "$HOME `x` \"y\"", ""]),
        ("a --name='eins zwei'drei", &["a", "--name=eins zweidrei"]),
        ("git show HEAD~1 a#b", &["git", "show", "HEAD~1", "a#b"]),
        ("größe --über", &["größe", "--über"]),
        ("", &[]),
    ] {
        assert_eq!(split(line).unwrap(), words, "{line}");
    }
    for line in [
        "npm test && rm -rf .",
        "a | b",
        "a; b",
        "a > b",
        "a < b",
        "a & b",
        "(a)",
        "a $HOME",
        "a `b`",
        "a *.rs",
        "a b?",
        "a [bc]",
        "a {b,c}",
        "~/bin/a",
        "a ~",
        "a # b",
        r#"a "$HOME""#,
        r#"a "`b`""#,
        "a\nb",
        "a\u{1b}[0m",
        "a\u{0}",
    ] {
        assert_eq!(split(line), Err(SHELL), "{line:?}");
    }
    for line in ["a 'b", "a \"b", "a 'b\""] {
        assert_eq!(split(line), Err("REMOTE_MCP_COMMAND_QUOTE_OPEN"), "{line}");
    }
    let path = r"a C:\Tools\b";
    let on_windows: Vec<String> = vec!["a".into(), r"C:\Tools\b".into()];
    let expected = if cfg!(windows) {
        Ok(on_windows)
    } else {
        Err(SHELL)
    };
    assert_eq!(split(path), expected);
}

#[test]
fn the_owner_approves_one_exact_line() {
    let folder = Folder::new();
    folder.write("apps/website/a.txt", "");
    let command = folder.approve(
        "  git  rev-parse --is-inside-work-tree ",
        " ./apps/website/ ",
    );
    let command = command.unwrap();
    assert_eq!(command.id, "git-rev-parse-is-inside-work-tree");
    assert_eq!(command.line, "git  rev-parse --is-inside-work-tree");
    assert_eq!(command.arguments, ["rev-parse", "--is-inside-work-tree"]);
    assert_eq!(
        (command.project.clone(), &*command.folder),
        (folder.0.clone(), "apps/website")
    );
    assert!(command.program.is_absolute() && command.program.is_file());

    let other = |line: &str, id: &str| ApprovedCommand {
        line: line.into(),
        id: id.into(),
        folder: String::new(),
        ..command.clone()
    };
    let known = [command.clone(), other("git status", "git-status")];
    let again = |line, place| approve(&folder.0, line, place, &known);
    let line = command.line.as_str();
    assert_eq!(again(line, "apps/website"), Err("REMOTE_MCP_COMMAND_KNOWN"));
    assert_eq!(
        again(line, "").unwrap().id,
        "git-rev-parse-is-inside-work-tree-2"
    );
    assert_eq!(again("git --status", "").unwrap().id, "git-status-2");
    // Another project, or the same one somewhere else, has its own commands.
    let mut moved = folder.0.clone();
    moved.id = "anderes".into();
    assert_eq!(
        approve(&moved, "git status", "", &known).unwrap().id,
        "git-status"
    );
    let many: Vec<_> = (0..MAX_COMMANDS)
        .map(|n| other(&n.to_string(), &n.to_string()))
        .collect();
    let full = approve(&folder.0, "git log", "", &many);
    assert_eq!(full, Err("REMOTE_MCP_COMMAND_LIMIT"));
    assert!(approve(&folder.0, "git log", "", &many[1..]).is_ok());

    for (line, place, code) in [
        ("", "", "REMOTE_MCP_COMMAND_EMPTY"),
        ("git log | git status", "", SHELL),
        ("CI=1 git status", "", SHELL),
        ("sudo git status", "", "REMOTE_MCP_COMMAND_NEEDS_PASSWORD"),
        (
            "/usr/bin/sudo -n true",
            "",
            "REMOTE_MCP_COMMAND_NEEDS_PASSWORD",
        ),
        ("RunAs.exe git", "", "REMOTE_MCP_COMMAND_NEEDS_PASSWORD"),
        (
            "gibt-es-hier-nicht test",
            "",
            "REMOTE_MCP_COMMAND_PROGRAM_UNKNOWN",
        ),
        ("./apps", "", "REMOTE_MCP_COMMAND_PROGRAM_UNKNOWN"),
        ("git status", "../", "REMOTE_MCP_COMMAND_FOLDER_UNKNOWN"),
        ("git status", "fehlt", "REMOTE_MCP_COMMAND_FOLDER_UNKNOWN"),
        (
            "git status",
            "apps/website/a.txt",
            "REMOTE_MCP_COMMAND_FOLDER_UNKNOWN",
        ),
        (
            "git status",
            "node_modules",
            "REMOTE_MCP_COMMAND_FOLDER_UNKNOWN",
        ),
        (
            &format!("git {}", "ä".repeat(497)),
            "",
            "REMOTE_MCP_COMMAND_TOO_LONG",
        ),
    ] {
        assert_eq!(folder.approve(line, place), Err(code), "{line} in {place}");
    }
    let longest = folder
        .approve(&format!("git {}", "ä".repeat(496)), "")
        .unwrap();
    assert_eq!(longest.id, "git");
}

#[test]
fn a_command_name_fits_the_connector() {
    let free = |_: &str| false;
    for (line, id) in [
        ("npm run test:worker", "npm-run-test-worker"),
        ("./größe.sh --Alles", "gr-e-sh-alles"),
        ("Ä", "befehl"),
        (&"a".repeat(100), &"a".repeat(40)),
        (&format!("{} b", "a".repeat(39)), &"a".repeat(39)),
    ] {
        assert_eq!(id_for(line, free), id);
    }
    let taken = ["a", "a-2", "a-3"];
    assert_eq!(id_for("a", |id| taken.contains(&id)), "a-4");
}

#[test]
fn a_path_counts_from_the_folder_and_a_name_never_does() {
    let folder = Folder::new();
    let name = if cfg!(windows) {
        "prüfen.cmd"
    } else {
        "prüfen"
    };
    let file = folder.write(&format!("tools/{name}"), "exit 0\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let unknown = Err("REMOTE_MCP_COMMAND_PROGRAM_UNKNOWN");
        assert_eq!(folder.approve("tools/prüfen", ""), unknown);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let program = |line, place| fs::canonicalize(folder.approve(line, place).unwrap().program);
    assert_eq!(program("tools/prüfen", "").unwrap(), file);
    assert_eq!(program("./prüfen --schnell", "tools").unwrap(), file);
    assert!(folder.approve("prüfen", "tools").is_err());
    let absolute = format!("'{}'", working_directory(&file).display());
    assert_eq!(program(&absolute, "").unwrap(), file);
    let below = folder.0.root.join("tools");
    let mixed = env::join_paths([Path::new("tools"), Path::new("."), &below]).unwrap();
    let mixed = places_with(&mixed);
    assert!(mixed.contains(&below) && mixed.iter().all(|place| place.is_absolute()));

    // The neighbours of a program come first, also those of what a link points to.
    let first: Vec<_> = env::split_paths(&search_path(&file)).take(1).collect();
    assert_eq!(
        fs::canonicalize(&first[0]).unwrap(),
        folder.0.root.join("tools")
    );
    #[cfg(unix)]
    {
        let link = folder.0.root.join("verweis");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let first: Vec<_> = env::split_paths(&search_path(&link)).take(2).collect();
        assert_eq!(first, [folder.0.root.clone(), folder.0.root.join("tools")]);
    }
}

#[test]
fn suggests_what_the_project_itself_knows() {
    let folder = Folder::new();
    let scripts = r#"{"scripts":{
        "test":"vitest run","test:watch":"vitest","typecheck":"tsc --noEmit","build":"vite build",
        "Alle prüfen":"npm test","check alles":"npm test","dev":"vite","start":"node .",
        "deploy":"wrangler deploy","build:release":"tauri build","postinstall":"node setup.js",
        "lint":"eslint .","test it's":"x"}}"#;
    folder.write("package.json", scripts);
    folder.write(
        "Makefile",
        "build:=x\ntest: a\n\techo\nlint :\ncheck-all:\n",
    );
    folder.write("pyproject.toml", "[tool.pytest.ini_options]\n");
    folder.write("go.mod", "module x\n");
    folder.write("Package.swift", "");
    let known = |place: &str| known_by(&folder.0.root.join(place), &folder.0.root);
    let lines = |place: &str| {
        known(place)
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>()
    };
    let python = if cfg!(windows) {
        "python -m pytest"
    } else {
        "python3 -m pytest"
    };
    assert_eq!(
        lines(""),
        [
            "npm run build",
            "npm run 'check alles'",
            "npm run lint",
            "npm run test",
            "npm run typecheck",
            "swift test",
            "swift build",
            "go test ./...",
            "go build ./...",
            python,
            "make test",
            "make lint",
        ]
    );
    assert_eq!(known("")[3].1.as_deref(), Some("vitest run"));
    assert!(lines("").iter().all(|line| split(line).is_ok()));

    // The nearest lock file decides, and a virtual environment of the project comes first.
    folder.write("pnpm-lock.yaml", "");
    folder.write("apps/website/package.json", scripts);
    folder.write("apps/worker/package.json", scripts);
    folder.write("apps/worker/yarn.lock", "");
    folder.write("apps/worker/pyproject.toml", "dependencies = ['pytest']\n");
    folder.write("apps/worker/.venv/bin/python", "");
    assert_eq!(lines("apps/website")[0], "pnpm run build");
    assert_eq!(lines("apps/worker")[0], "yarn run build");
    assert!(lines("apps/worker").contains(&".venv/bin/python -m pytest".into()));
    for text in ["kein JSON", "[]", r#"{"scripts":3}"#] {
        folder.write("apps/worker/package.json", text);
        assert_eq!(lines("apps/worker").len(), 1, "{text}");
    }
}

#[test]
fn suggests_only_for_folders_that_belong_to_the_project() {
    let folder = Folder::new();
    for place in [
        "",
        "a/",
        "a/b/",
        "a/b/c/",
        "target/",
        "node_modules/x/",
        ".cargo/",
        "fremd/",
        "z/",
    ] {
        folder.write(&format!("{place}Cargo.toml"), "");
    }
    folder.write("fremd/.git", "gitdir: ../anders\n");
    let cargo = |place: &str| {
        ["cargo test", "cargo check", "cargo build"].map(|line| (place.to_owned(), line.to_owned()))
    };
    assert_eq!(
        folder.suggested(),
        [cargo(""), cargo("a"), cargo("z"), cargo("a/b")].concat()
    );

    // Without the program there is nothing to approve.
    folder.write("package.json", r#"{"scripts":{"test":"x"}}"#);
    folder.write("bun.lock", "");
    let with_bun = usize::from(find("bun", &folder.0.root).is_some());
    assert_eq!(folder.suggested().len(), 12 + with_bun);
    for n in 0..30 {
        folder.write(&format!("viele/{n}/Cargo.toml"), "");
    }
    assert_eq!(folder.suggested().len(), MAX_SUGGESTIONS);
}
