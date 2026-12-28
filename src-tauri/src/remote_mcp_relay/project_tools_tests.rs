// Created by Nikolas Kato on 27.12.2026
//! Every question against real files and real Git repositories in a temporary folder.
use super::super::project_commands::{approve, ApprovedCommand};
use super::super::project_mask::PLACEHOLDER;
use super::super::project_runs::Runs;
use super::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};
use uuid::Uuid;

static RUNS: Runs = Runs::new();

struct Repo(PathBuf);
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Repo {
    fn empty() -> Self {
        let dir = std::env::temp_dir().join(format!("katosync-tools-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let repo = Self(fs::canonicalize(dir).unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }
    /// Text, folders, a credential file, an ignored file and one commit.
    fn filled() -> Self {
        let repo = Self::empty();
        for (path, text) in [
            ("README.md", "# Projekt\n\nMit Umlauten: ÄÖÜ ß 🦊\n"),
            ("src/main.rs", "fn main() {\n    println!(\"Grüße\");\n}\n"),
            ("src/lib/tief/unten.rs", "pub fn unten() {}\n"),
            ("src/größe.txt", "eins\nzwei\ndrei\n"),
            (".gitignore", "*.log\n/build/\n"),
            (".env", "API_KEY=ganz-geheim-2026\n"),
            ("notizen.log", "Grüße aus der ignorierten Datei\n"),
            ("build/ausgabe.txt", "Grüße aus dem Bau\n"),
            (".github/workflows/ci.yml", "name: Grüße\n"),
            ("node_modules/paket/index.js", "// Grüße\n"),
        ] {
            repo.write(path, text);
        }
        repo.git(&["add", "-f", ".env", ".github", "node_modules"]);
        repo.commit("Erster Stand");
        repo
    }
    /// The folder as other programs know it. Windows also has a longer form of every path.
    fn address(&self) -> &str {
        let path = self.0.to_str().unwrap();
        path.strip_prefix(r"\\?\").unwrap_or(path)
    }
    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let output = command
            .arg("-C")
            .arg(&self.0)
            .args([
                "-c",
                "user.name=Prüfung",
                "-c",
                "user.email=pruefung@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // The same content has the same commit IDs on every machine.
            .env("GIT_AUTHOR_DATE", "2026-12-27T19:20:11+01:00")
            .env("GIT_COMMITTER_DATE", "2026-12-27T19:20:11+01:00")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn project(&self) -> ApprovedProject {
        ApprovedProject {
            id: "katosync".into(),
            root: self.0.clone(),
        }
    }
    async fn within(&self, time: Duration, tool: &str, input: Value) -> Result<Value, Failure> {
        self.with(&[], time, tool, input).await
    }
    async fn with(
        &self,
        commands: &[ApprovedCommand],
        time: Duration,
        tool: &str,
        input: Value,
    ) -> Result<Value, Failure> {
        let budget = Budget {
            until: Instant::now() + time,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let call = Call::read(tool, input)?;
        let answer = run(chat(commands), self.project(), call, budget).await?;
        let text = serde_json::to_string(&answer).unwrap();
        assert!(text.len() < 64_000, "{tool}: {} bytes", text.len());
        Ok(serde_json::from_str(&text).unwrap())
    }
    async fn ask(&self, tool: &str, input: Value) -> Result<Value, Failure> {
        self.within(Duration::from_secs(20), tool, input).await
    }
    async fn status(&self) -> Value {
        self.ask("katosync_git_status", json!({})).await.unwrap()
    }
    async fn list(&self, path: &str, depth: u8) -> Result<Value, Failure> {
        let input = json!({"path":path,"depth":depth});
        self.ask("katosync_list_directory", input).await
    }
    async fn read(&self, path: &str) -> Result<Value, Failure> {
        let input = json!({"path":path,"startLine":1,"maxLines":500});
        self.ask("katosync_read_file", input).await
    }
    async fn search(&self, kind: &str, query: &str, path: &str) -> Result<Value, Failure> {
        let input =
            json!({"query":query,"kind":kind,"path":path,"caseSensitive":false,"maxResults":60});
        self.ask("katosync_search", input).await
    }
    async fn log(&self, name: Option<&str>, path: &str, count: u8) -> Result<Value, Failure> {
        let input = json!({"ref":name,"path":path,"maxCount":count});
        self.ask("katosync_git_log", input).await
    }
    async fn diff(
        &self,
        commit: Option<&str>,
        base: Option<&str>,
        path: &str,
    ) -> Result<Value, Failure> {
        let input = json!({"commit":commit,"base":base,"path":path,"startLine":1});
        self.ask("katosync_git_diff", input).await
    }
}
fn chat(commands: &[ApprovedCommand]) -> Chat {
    let commands = commands.to_vec();
    Chat {
        runs: &RUNS,
        owner: Uuid::nil(),
        client: Uuid::nil(),
        approved: Box::new(move || commands.clone()),
    }
}
fn column(list: &Value, key: &str) -> Vec<String> {
    let list = list.as_array().unwrap();
    list.iter()
        .map(|row| row[key].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn lists_what_git_shows_without_protected_names() {
    let repo = Repo::filled();
    let all = repo.list("", 6).await.unwrap();
    assert_eq!(
        column(&all["entries"], "path"),
        [
            ".gitignore",
            "README.md",
            "src",
            "src/größe.txt",
            "src/lib",
            "src/lib/tief",
            "src/lib/tief/unten.rs",
            "src/main.rs",
        ]
    );
    // The credential file, the workflow and the package. Ignored files are not counted.
    assert_eq!(
        (&all["protected"], &all["truncated"]),
        (&json!(3), &json!(false))
    );
    let src = &all["entries"][2];
    assert_eq!((&src["kind"], &src["size"]), (&json!("dir"), &json!(3)));
    assert_eq!(all["entries"][3]["size"], 15);
    let top = repo.list("", 1).await.unwrap();
    assert_eq!(
        column(&top["entries"], "path"),
        [".gitignore", "README.md", "src"]
    );
    assert_eq!(top["truncated"], false);
    let below = repo.list("src/lib", 2).await.unwrap();
    assert_eq!(
        column(&below["entries"], "path"),
        ["src/lib/tief", "src/lib/tief/unten.rs"]
    );

    fs::remove_file(repo.0.join("src/lib/tief/unten.rs")).unwrap();
    repo.write("neu/zuerst.md", "neu\n");
    repo.write("._neu", "Ressource\n");
    let changed = repo.list("", 6).await.unwrap();
    assert_eq!(
        column(&changed["entries"], "path"),
        [
            ".gitignore",
            "README.md",
            "neu",
            "neu/zuerst.md",
            "src",
            "src/größe.txt",
            "src/main.rs"
        ]
    );
}

#[tokio::test]
async fn refuses_paths_that_are_protected_missing_or_of_the_wrong_kind() {
    let repo = Repo::filled();
    for (path, code) in [
        (".env", Failure::PathProtected),
        // The same answer whether the file exists or not.
        ("src/.env.local", Failure::PathProtected),
        ("src/server.key", Failure::PathProtected),
        ("src/Secrets/liste.txt", Failure::PathProtected),
        (".github/workflows/ci.yml", Failure::PathProtected),
        ("node_modules/paket/index.js", Failure::PathProtected),
        ("build/ausgabe.txt", Failure::PathProtected),
        (".git/config", Failure::PathProtected),
        ("notizen.log", Failure::PathNotFound),
        ("src/fehlt.rs", Failure::PathNotFound),
        ("src/main.rs/unten", Failure::PathNotFound),
        ("src", Failure::NotAFile),
        ("", Failure::NotAFile),
        ("../außerhalb.txt", Failure::LocalError),
        ("/etc/hosts", Failure::LocalError),
    ] {
        assert_eq!(repo.read(path).await.unwrap_err(), code, "read {path}");
    }
    for (path, code) in [
        (".github", Failure::PathProtected),
        (".git", Failure::PathProtected),
        ("node_modules", Failure::PathProtected),
        ("build", Failure::PathProtected),
        ("README.md", Failure::NotADirectory),
        ("fehlt", Failure::PathNotFound),
    ] {
        assert_eq!(repo.list(path, 2).await.unwrap_err(), code, "list {path}");
        if code != Failure::NotADirectory {
            let found = repo.search("text", "Grüße", path).await;
            assert_eq!(found.unwrap_err(), code, "search {path}");
        }
    }
    fs::create_dir(repo.0.join("leer")).unwrap();
    assert_eq!(
        repo.list("leer", 2).await.unwrap_err(),
        Failure::PathNotFound
    );
}

#[tokio::test]
async fn another_repository_inside_is_named_but_stays_closed() {
    let repo = Repo::filled();
    repo.git(&["init", "-q", "eigenes"]);
    repo.write("eigenes/src/main.rs", "fn main() {}\n");
    let all = repo.list("", 1).await.unwrap();
    let other = json!({"path":"eigenes","kind":"repo","size":0});
    assert!(all["entries"].as_array().unwrap().contains(&other), "{all}");
    let closed = Failure::OtherRepository;
    for path in ["eigenes", "eigenes/src"] {
        assert_eq!(repo.list(path, 2).await.unwrap_err(), closed, "{path}");
        let found = repo.search("text", "main", path).await;
        assert_eq!(found.unwrap_err(), closed, "{path}");
    }
    assert_eq!(repo.read("eigenes/src/main.rs").await.unwrap_err(), closed);

    // Of a submodule that was not fetched yet there is only an empty folder.
    let commit = repo.git(&["rev-parse", "HEAD"]);
    let module = format!("160000,{commit},modul");
    repo.git(&["update-index", "--add", "--cacheinfo", &module]);
    fs::create_dir(repo.0.join("modul")).unwrap();
    assert_eq!(repo.list("modul", 2).await.unwrap()["entries"], json!([]));
}

#[cfg(unix)]
#[tokio::test]
async fn links_never_lead_out_of_the_project() {
    use std::os::unix::fs::symlink;
    let (repo, other) = (Repo::filled(), Repo::filled());
    symlink(other.0.join("README.md"), repo.0.join("verweis.md")).unwrap();
    symlink(&other.0, repo.0.join("ordner")).unwrap();
    symlink("README.md", repo.0.join("intern.md")).unwrap();
    for path in ["verweis.md", "intern.md", "ordner/README.md", "ordner"] {
        assert_eq!(
            repo.read(path).await.unwrap_err(),
            Failure::PathProtected,
            "{path}"
        );
    }
    assert_eq!(
        repo.list("ordner", 1).await.unwrap_err(),
        Failure::PathProtected
    );
    let all = repo.list("", 1).await.unwrap();
    assert_eq!(
        column(&all["entries"], "path"),
        [".gitignore", "README.md", "src"]
    );
    assert_eq!(all["protected"], 6);
    let found = repo.search("text", "Projekt", "").await.unwrap();
    assert_eq!(column(&found["matches"], "path"), ["README.md"]);
    // A tracked folder that somebody replaces with a link is not followed either.
    fs::remove_dir_all(repo.0.join("src")).unwrap();
    symlink(other.0.join("src"), repo.0.join("src")).unwrap();
    assert_eq!(
        repo.read("src/main.rs").await.unwrap_err(),
        Failure::PathProtected
    );
    let found = repo.search("text", "Grüße", "").await.unwrap();
    assert_eq!(found["matches"], json!([]));
}

#[tokio::test]
async fn reads_text_with_its_checksum_and_hides_credentials() {
    let repo = Repo::filled();
    let file = repo.read("src/größe.txt").await.unwrap();
    assert_eq!(
        file,
        json!({
            "path":"src/größe.txt","bytes":15,
            "sha256":"d487925a42bc342b7c2fbe5e34a6ee9e5dccbcb3e7f3f0775defe114bf186239",
            "text":"eins\nzwei\ndrei","startLine":1,"lines":3,"totalLines":3,
            "shortened":false,"protected":0
        })
    );
    let input = json!({"path":"src/größe.txt","startLine":2,"maxLines":1});
    let part = repo.ask("katosync_read_file", input).await.unwrap();
    assert_eq!((&part["text"], &part["lines"]), (&json!("zwei"), &json!(1)));

    repo.write(
        "konfig.yml",
        "name: Dienst\npassword: Sommer-Regen_2026\nport: 8080\n",
    );
    let settings = repo.read("konfig.yml").await.unwrap();
    assert_eq!(
        settings["text"],
        format!("name: Dienst\npassword: {PLACEHOLDER}\nport: 8080")
    );
    assert_eq!(
        (&settings["sha256"], &settings["protected"]),
        (&Value::Null, &json!(1))
    );

    repo.write("bild.png", b"\x89PNG\0\0");
    repo.write("alt.txt", b"Gr\xfc\xdfe\n");
    repo.write("breit.txt", b"G\0r\0u\0\n\0");
    repo.write("gross.txt", vec![b'a'; 4 * 1024 * 1024 + 1]);
    for (path, code) in [
        ("bild.png", Failure::NotText),
        ("alt.txt", Failure::NotText),
        ("breit.txt", Failure::NotText),
        ("gross.txt", Failure::FileTooLarge),
    ] {
        assert_eq!(repo.read(path).await.unwrap_err(), code, "{path}");
    }
    repo.write("leer.txt", "");
    let empty = repo.read("leer.txt").await.unwrap();
    assert_eq!(
        (&empty["lines"], &empty["totalLines"], &empty["text"]),
        (&json!(0), &json!(0), &json!(""))
    );
}

#[tokio::test]
async fn searches_text_expressions_and_names() {
    let repo = Repo::filled();
    let found = repo.search("text", "grüße", "").await.unwrap();
    assert_eq!(
        found,
        json!({"matches":[{"path":"src/main.rs","line":2,"text":"    println!(\"Grüße\");"}],
            "files":1,"searched":5,"truncated":false})
    );
    let exact =
        json!({"query":"grüße","kind":"text","path":"","caseSensitive":true,"maxResults":60});
    assert_eq!(
        repo.ask("katosync_search", exact).await.unwrap()["matches"],
        json!([])
    );
    let found = repo
        .search("regex", r"^(pub )?fn \w+\(\)", "src")
        .await
        .unwrap();
    assert_eq!(
        column(&found["matches"], "path"),
        ["src/lib/tief/unten.rs", "src/main.rs"]
    );
    // The text is taken literally, the expression is not.
    assert_eq!(
        repo.search("text", "fn .*", "").await.unwrap()["matches"],
        json!([])
    );
    assert_eq!(
        repo.search("regex", "(", "").await.unwrap_err(),
        Failure::InvalidPattern
    );
    assert_eq!(
        repo.search("regex", r"(\w{900}){900}", "")
            .await
            .unwrap_err(),
        Failure::InvalidPattern
    );

    let found = repo.search("text", "zwei", "src/größe.txt").await.unwrap();
    assert_eq!(
        (&found["matches"][0]["line"], &found["searched"]),
        (&json!(2), &json!(1))
    );

    for (query, paths) in [
        ("unten", vec!["src/lib/tief/unten.rs"]),
        ("*.rs", vec!["src/lib/tief/unten.rs", "src/main.rs"]),
        ("src/*.rs", vec!["src/main.rs"]),
        ("src/**/*.rs", vec!["src/lib/tief/unten.rs", "src/main.rs"]),
        ("mai?.rs", vec!["src/main.rs"]),
        (".env", vec![]),
        ("notizen", vec![]),
    ] {
        let found = repo.search("filename", query, "").await.unwrap();
        assert_eq!(column(&found["matches"], "path"), paths, "{query}");
        assert!(found["matches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["line"] == 0 && m["text"] == ""));
    }
}

#[tokio::test]
async fn a_search_cannot_be_used_to_guess_hidden_values() {
    let repo = Repo::filled();
    repo.write("konfig.yml", "password: Sommer-Regen_2026\n");
    for query in ["Sommer", "Sommer-Regen_2026", "password: S"] {
        let found = repo.search("text", query, "").await.unwrap();
        assert_eq!(
            (&found["matches"], &found["files"]),
            (&json!([]), &json!(0)),
            "{query}"
        );
    }
    let shown = json!([{"path":"konfig.yml","line":1,"text":format!("password: {PLACEHOLDER}")}]);
    let found = repo.search("text", "password", "").await.unwrap();
    assert_eq!(found["matches"], shown);
    // An expression may name what stands there instead. Whether it also names the first
    // sign of the value, the last one or its length must make no difference.
    for (query, hits) in [
        (r"password: (?:S|\[)", true),
        (r"password: (?:T|\[)", true),
        (r"password: \B", true),
        (r"password: \b", false),
        (r"(?:6|\])$", true),
        (r"(?:7|\])$", true),
        (r"^password: (?:.{17}|\[.*)$", true),
        (r"^password: (?:.{18}|\[.*)$", true),
        (r"^password: .{17}$", false),
    ] {
        let found = repo.search("regex", query, "konfig.yml").await.unwrap();
        let expected = if hits { shown.clone() } else { json!([]) };
        assert_eq!(found["matches"], expected, "{query}");
    }
    // Many hidden lines do not push out one that may be read.
    let hidden = "password: Sommer-Regen_2026\n".repeat(100);
    repo.write("konfig.yml", hidden + "Sommer\n");
    let found = repo.search("text", "Sommer", "").await.unwrap();
    let only = json!([{"path":"konfig.yml","line":101,"text":"Sommer"}]);
    assert_eq!(
        (&found["matches"], &found["truncated"]),
        (&only, &json!(false))
    );
}

#[tokio::test]
async fn large_answers_are_cut_and_say_so() {
    let repo = Repo::empty();
    for n in 0..1_200 {
        repo.write(
            &format!("viele/unterordner-{:02}/datei-{n:04}.txt", n % 40),
            "Treffer\n",
        );
    }
    repo.write(
        "lang.txt",
        format!("{} Treffer {}\n", "a".repeat(5_000), "b".repeat(5_000)),
    );
    repo.write(
        "zeilen.txt",
        "Zeile mit Inhalt, der sich wiederholt\n".repeat(20_000),
    );
    let all = repo.list("", 6).await.unwrap();
    assert_eq!(all["truncated"], true);
    // The folders stay complete, only the deepest level is missing.
    assert_eq!(all["entries"].as_array().unwrap().len(), 43);
    assert_eq!(all["entries"][1]["size"], 1_200);
    let found = repo.search("text", "Treffer", "").await.unwrap();
    assert_eq!(
        (
            &found["truncated"],
            found["matches"].as_array().unwrap().len()
        ),
        (&json!(true), 60)
    );
    let line = found["matches"][0]["text"].as_str().unwrap();
    assert!(
        line.contains(" Treffer ") && line.encode_utf16().count() <= 400,
        "{line}"
    );
    let file = repo.read("zeilen.txt").await.unwrap();
    assert_eq!(
        (&file["lines"], &file["totalLines"]),
        (&json!(500), &json!(20_000))
    );
    let input = json!({"path":"zeilen.txt","startLine":1,"maxLines":2_000});
    let page = repo.ask("katosync_read_file", input).await.unwrap();
    let lines = page["lines"].as_u64().unwrap();
    assert!((900..2_000).contains(&lines), "{lines}");
}

#[tokio::test]
async fn reports_the_state_like_git_does() {
    let repo = Repo::filled();
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(
        repo.status().await,
        json!({"branch":"main","head":head,"upstream":null,"ahead":0,"behind":0,
            "files":[],"total":0,"protected":0})
    );
    repo.write("README.md", "# Anders\n");
    repo.write("neu datei.md", "neu\n");
    repo.write(".env", "API_KEY=ein-anderer-2027\n");
    repo.git(&["mv", "src/größe.txt", "src/länge.txt"]);
    fs::remove_file(repo.0.join("src/main.rs")).unwrap();
    let status = repo.status().await;
    let shown: Vec<String> = status["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            format!(
                "{} {}",
                f["state"].as_str().unwrap(),
                f["path"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            " M README.md",
            "R  src/länge.txt",
            " D src/main.rs",
            "?? neu datei.md"
        ]
    );
    assert_eq!(
        (&status["total"], &status["protected"]),
        (&json!(4), &json!(1))
    );

    // An upstream, and a name that the earlier status refused.
    let copy = Repo::empty();
    copy.git(&["pull", "-q", repo.address(), "main"]);
    copy.git(&["remote", "add", "origin", repo.address()]);
    copy.git(&["fetch", "-q", "origin"]);
    copy.git(&[
        "switch",
        "-q",
        "-c",
        "feat/größe#12",
        "--track",
        "origin/main",
    ]);
    copy.commit("Eins");
    copy.commit("Zwei");
    let status = copy.status().await;
    assert_eq!(
        (
            &status["branch"],
            &status["upstream"],
            &status["ahead"],
            &status["behind"]
        ),
        (
            &json!("feat/größe#12"),
            &json!("origin/main"),
            &json!(2),
            &json!(0)
        )
    );
    // The branch was merged and deleted on the other side.
    copy.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(copy.status().await["upstream"], Value::Null);
    copy.git(&["checkout", "-q", "--detach"]);
    assert_eq!(copy.status().await["branch"], Value::Null);
    let fresh = Repo::empty();
    fresh.write("a.txt", "eins\n");
    fresh.git(&["add", "a.txt"]);
    let status = fresh.status().await;
    assert_eq!(
        (&status["branch"], &status["head"]),
        (&json!("main"), &Value::Null)
    );
    let diff = fresh.diff(None, None, "").await.unwrap();
    assert_eq!(
        (&diff["from"], &diff["files"]),
        (
            &Value::Null,
            &json!([{"path":"a.txt","state":"A","added":1,"deleted":0}])
        )
    );
}

#[tokio::test]
async fn a_conflict_is_shown_with_its_marks() {
    let repo = Repo::filled();
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-q", "-c", "andere"]);
    repo.write("README.md", "# Andere\n");
    repo.commit("Andere");
    repo.git(&["switch", "-q", "main"]);
    repo.write("README.md", "# Eigene\n");
    repo.commit("Eigene");
    // What a merge leaves behind when both sides changed the same line.
    repo.git(&["read-tree", "-m", &first, "main", "andere"]);
    let marks = "<<<<<<< main\n# Eigene\n=======\n# Andere\n>>>>>>> andere\n";
    repo.write("README.md", marks);
    let status = repo.status().await;
    assert_eq!(status["files"], json!([{"state":"UU","path":"README.md"}]));
    let diff = repo.diff(None, None, "").await.unwrap();
    assert_eq!(
        diff["files"],
        json!([{"path":"README.md","state":"M","added":4,"deleted":0}])
    );
    let text = diff["text"].as_str().unwrap();
    assert!(text.contains("\n+# Andere\n+>>>>>>> andere"), "{text}");
    let all = repo.list("", 1).await.unwrap();
    assert_eq!(
        column(&all["entries"], "path"),
        [".gitignore", "README.md", "src"]
    );
}

#[tokio::test]
async fn reads_history_by_branch_path_and_count() {
    let repo = Repo::filled();
    repo.write("README.md", "# Zwei\n");
    repo.commit("Zweiter Stand");
    repo.write("src/main.rs", "fn main() {}\n");
    let last = repo.commit("Dritter Stand, token=abc-123-def-456");
    let log = repo.log(None, "", 2).await.unwrap();
    assert_eq!(log["more"], true);
    assert_eq!(
        column(&log["commits"], "subject"),
        [
            format!("Dritter Stand, token={PLACEHOLDER}").as_str(),
            "Zweiter Stand"
        ]
    );
    let first = &log["commits"][0];
    assert_eq!(
        (&first["id"], &first["author"]),
        (&json!(last), &json!("Prüfung"))
    );
    assert!(chrono_like(first["date"].as_str().unwrap()), "{first}");
    let log = repo.log(Some("main~1"), "README.md", 30).await.unwrap();
    assert_eq!(
        column(&log["commits"], "subject"),
        ["Zweiter Stand", "Erster Stand"]
    );
    assert_eq!(log["more"], false);
    // A path is taken literally, never as a pattern.
    for path in ["gab/es/nie.txt", "src/[m]ain.rs"] {
        let log = repo.log(None, path, 30).await.unwrap();
        assert_eq!(log["commits"], json!([]), "{path}");
    }
    assert_eq!(
        repo.log(Some("fehlt"), "", 30).await.unwrap_err(),
        Failure::UnknownRevision
    );
    assert_eq!(
        repo.log(None, ".env", 30).await.unwrap_err(),
        Failure::PathProtected
    );
    let empty = Repo::empty();
    assert_eq!(
        empty.log(None, "", 30).await.unwrap(),
        json!({"commits":[],"more":false})
    );
    assert_eq!(
        empty.log(Some("main"), "", 30).await.unwrap_err(),
        Failure::UnknownRevision
    );
}
fn chrono_like(date: &str) -> bool {
    date.len() == 25 && date.as_bytes()[10] == b'T' || date.len() == 20 && date.ends_with('Z')
}

#[tokio::test]
async fn shows_open_changes_without_protected_files() {
    let repo = Repo::filled();
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.write("README.md", "# Projekt\n\npassword: Sommer-Regen_2026\n");
    repo.write(".env", "API_KEY=ein-anderer-2027\n");
    repo.write(".github/workflows/ci.yml", "name: Anders\n");
    repo.write("neu.md", "neu\n");
    repo.write("bild.png", b"\x89PNG\0\0");
    repo.git(&["add", "bild.png"]);
    repo.git(&["mv", "src/lib/tief/unten.rs", "src/oben.rs"]);
    repo.write("src/größe.txt", "eins\nzwei\n");
    let diff = repo.diff(None, None, "").await.unwrap();
    assert_eq!(
        (
            &diff["from"],
            &diff["to"],
            &diff["message"],
            &diff["total"],
            &diff["protected"]
        ),
        (
            &json!(head),
            &Value::Null,
            &Value::Null,
            &json!(5),
            &json!(2)
        )
    );
    assert_eq!(
        diff["files"],
        json!([
            {"path":"README.md","state":"M","added":1,"deleted":1},
            {"path":"bild.png","state":"A","added":null,"deleted":null},
            {"path":"src/größe.txt","state":"M","added":0,"deleted":1},
            {"path":"src/oben.rs","state":"R","added":0,"deleted":0},
            {"path":"neu.md","state":"?","added":null,"deleted":null}
        ])
    );
    let text = diff["text"].as_str().unwrap();
    assert!(text.contains("-Mit Umlauten: ÄÖÜ ß 🦊"), "{text}");
    assert!(
        text.contains(&format!("+password: {PLACEHOLDER}")),
        "{text}"
    );
    assert!(text.contains("rename from src/lib/tief/unten.rs"), "{text}");
    assert!(text.contains("\n--- a/src/größe.txt\n"), "{text}");
    for hidden in ["2026", "2027", ".env", "workflows", "neu.md"] {
        assert!(!text.contains(hidden), "{hidden} in {text}");
    }
    let one = repo.diff(None, None, "README.md").await.unwrap();
    assert_eq!((&one["total"], &one["protected"]), (&json!(1), &json!(0)));
    assert_eq!(
        repo.diff(None, None, ".env").await.unwrap_err(),
        Failure::PathProtected
    );
    assert_eq!(
        repo.diff(None, None, "fehlt.md").await.unwrap_err(),
        Failure::PathNotFound
    );
    assert_eq!(
        repo.diff(None, None, "src/main.rs").await.unwrap()["total"],
        0
    );
}

#[tokio::test]
async fn a_protected_file_stays_hidden_under_its_new_name() {
    let repo = Repo::filled();
    repo.git(&["mv", ".env", "offen.txt"]);
    let status = repo.status().await;
    assert_eq!(
        (&status["files"], &status["protected"]),
        (&json!([]), &json!(1))
    );
    let diff = repo.diff(None, None, "").await.unwrap();
    assert_eq!(
        (&diff["files"], &diff["protected"], &diff["text"]),
        (&json!([]), &json!(1), &json!(""))
    );
}

#[tokio::test]
async fn settings_of_the_project_do_not_change_a_diff() {
    let repo = Repo::filled();
    repo.write("README.md", "# Anders\n\nMit Umlauten: ÄÖÜ ß 🦊\n");
    repo.git(&["mv", "src/main.rs", "src/haupt.rs"]);
    let before = repo.diff(None, None, "").await.unwrap();
    repo.write(".git/info/attributes", "*.md diff=eigen filter=eigen\n");
    for (name, value) in [
        // Git would start these programs.
        ("diff.external", "echo fremd"),
        ("diff.eigen.textconv", "echo fremd"),
        ("filter.eigen.clean", "echo fremd"),
        ("filter.eigen.process", "echo fremd"),
        ("filter.eigen.required", "true"),
        ("diff.context", "0"),
        ("diff.noprefix", "true"),
        ("diff.renames", "false"),
        ("color.ui", "always"),
    ] {
        repo.git(&["config", name, value]);
    }
    assert_eq!(repo.diff(None, None, "").await.unwrap(), before);
    // This name would survive the switch, so nothing is asked at all.
    repo.git(&["config", "filter.a=b.clean", "echo fremd"]);
    let refused = repo.diff(None, None, "").await;
    assert_eq!(refused.unwrap_err(), Failure::LocalError);
}

#[tokio::test]
async fn reading_never_fetches_from_a_server() {
    let server = Repo::filled();
    server.git(&["config", "uploadpack.allowFilter", "true"]);
    let path = |repo: &Repo| {
        let path = repo.address();
        path.replace('\\', "/")
    };
    let url = format!("file:///{}", path(&server).trim_start_matches('/'));
    let copy = Repo::empty();
    copy.git(&["remote", "add", "origin", &url]);
    copy.git(&["fetch", "-q", "--filter=blob:none", "origin", "main"]);
    copy.git(&["reset", "-q", "--soft", "FETCH_HEAD"]);
    // The history is there, the content of the files is still on the server.
    assert_eq!(
        copy.log(None, "", 5).await.unwrap()["commits"][0]["subject"],
        "Erster Stand"
    );
    let content = copy.diff(Some("HEAD"), None, "src").await;
    assert_eq!(content.unwrap_err(), Failure::LocalError);
}

#[tokio::test]
async fn a_commit_message_is_masked_and_cut() {
    let repo = Repo::empty();
    let long = "Wort ".repeat(1_000);
    repo.commit(&format!("Zugang\n\ntoken=abc-123-def-456\n\n{long}"));
    let diff = repo.diff(Some("HEAD"), None, "").await.unwrap();
    let message = diff["message"].as_str().unwrap();
    let start = format!("Zugang\n\ntoken={PLACEHOLDER}\n\nWort Wort ");
    assert!(message.starts_with(&start), "{message}");
    assert!(message.ends_with('…'), "{message}");
    assert_eq!(message.encode_utf16().count(), 4_000);
}

#[tokio::test]
async fn shows_one_commit_and_a_whole_branch() {
    let repo = Repo::filled();
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-q", "-c", "feat/neu"]);
    repo.write("src/main.rs", "fn main() {\n    println!(\"Moin\");\n}\n");
    let second = repo.commit(
        "Gruß geändert\n\nAusführlich erklärt.\n\nSigned-off-by: Wer <wer@example.invalid>",
    );
    repo.write("src/neu.rs", "pub fn neu() {}\n");
    let third = repo.commit("Datei ergänzt");
    repo.git(&["switch", "-q", "main"]);
    repo.write("README.md", "# Weiter\n");
    repo.commit("Auf main");
    repo.git(&["switch", "-q", "feat/neu"]);

    let one = repo.diff(Some("HEAD~1"), None, "").await.unwrap();
    assert_eq!((&one["from"], &one["to"]), (&json!(first), &json!(second)));
    assert_eq!(
        one["message"],
        "Gruß geändert\n\nAusführlich erklärt.\n\nSigned-off-by: Wer"
    );
    assert_eq!(
        one["files"],
        json!([{"path":"src/main.rs","state":"M","added":1,"deleted":1}])
    );
    let text = one["text"].as_str().unwrap();
    assert!(
        text.starts_with("diff --git a/src/main.rs b/src/main.rs\n"),
        "{text}"
    );
    assert!(text.contains("\n+    println!(\"Moin\");"), "{text}");

    let branch = repo.diff(None, Some("main"), "").await.unwrap();
    assert_eq!(
        (&branch["from"], &branch["to"], &branch["message"]),
        (&json!(first), &json!(third), &Value::Null)
    );
    assert_eq!(
        column(&branch["files"], "path"),
        ["src/main.rs", "src/neu.rs"]
    );

    // The first commit is compared with nothing. Its protected files are only counted.
    let root = repo.diff(Some(&first), None, "").await.unwrap();
    assert_eq!(
        (&root["from"], &root["total"], &root["protected"]),
        (&Value::Null, &json!(5), &json!(3))
    );
    assert!(!root["text"].as_str().unwrap().contains("API_KEY"));
    assert_eq!(
        repo.diff(Some("fehlt"), None, "").await.unwrap_err(),
        Failure::UnknownRevision
    );
    assert_eq!(
        repo.diff(None, Some("fehlt"), "").await.unwrap_err(),
        Failure::UnknownRevision
    );
    // A merge is compared with the branch it went into.
    repo.git(&["switch", "-q", "main"]);
    let main = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Zusammengeführt",
        "feat/neu",
    ]);
    let merge = repo.diff(Some("main"), None, "").await.unwrap();
    assert_eq!(merge["from"], json!(main));
    assert_eq!(merge["files"], branch["files"]);
    repo.git(&["switch", "-q", "--orphan", "allein"]);
    repo.commit("Ohne Vorgeschichte");
    assert_eq!(
        repo.diff(None, Some("main"), "").await.unwrap_err(),
        Failure::UnknownRevision
    );
}

#[tokio::test]
async fn a_long_diff_is_read_page_by_page() {
    let repo = Repo::filled();
    let lines = |word: &str| {
        (0..4_000)
            .map(|n| format!("{word} {n}\n"))
            .collect::<String>()
    };
    repo.write("lang.txt", lines("alt"));
    repo.commit("Lang");
    repo.write("lang.txt", lines("neu"));
    let (mut start, mut text) = (1, String::new());
    let total = loop {
        let input = json!({"commit":null,"base":null,"path":"","startLine":start});
        let page = repo.ask("katosync_git_diff", input).await.unwrap();
        assert_eq!(
            (&page["startLine"], &page["shortened"]),
            (&json!(start), &json!(false))
        );
        text += page["text"].as_str().unwrap();
        text.push('\n');
        start += page["lines"].as_u64().unwrap();
        if start > page["totalLines"].as_u64().unwrap() {
            break page["totalLines"].as_u64().unwrap();
        }
    };
    let expected = repo.git(&["diff", "HEAD"]);
    assert_eq!(text.trim_end(), expected);
    assert_eq!(total, expected.lines().count() as u64);

    // Of a change with more than 4 MB only the beginning is read.
    repo.write("riesig.txt", format!("{}\n", "z".repeat(99)).repeat(43_000));
    repo.git(&["add", "riesig.txt"]);
    let page = repo.diff(None, None, "riesig.txt").await.unwrap();
    assert_eq!(page["shortened"], true);
}

#[tokio::test]
async fn many_changed_files_need_several_git_calls() {
    let repo = Repo::empty();
    let name = |n: u32| {
        format!(
            "ein-ziemlich-langer-ordnername-{:02}/datei-{n:04}.txt",
            n % 7
        )
    };
    for n in 0..900 {
        repo.write(&name(n), "vorher\n");
    }
    repo.commit("Viele");
    for n in 0..900 {
        repo.write(&name(n), "nachher\n");
    }
    let diff = repo.diff(None, None, "").await.unwrap();
    assert_eq!(
        (&diff["total"], &diff["shortened"]),
        (&json!(900), &json!(false))
    );
    assert!(diff["files"].as_array().unwrap().len() < 300);
    // Seven lines for each file, whichever call it came from.
    assert_eq!(diff["totalLines"], 900 * 7);
}

#[tokio::test]
async fn the_users_own_ignore_list_counts() {
    // Git finds it through the user's home folder, which a test must not touch. So this
    // test starts itself once more with a home folder of its own.
    const AGAIN: &str = "KATOSYNC_TEST_OWN_HOME";
    if std::env::var_os(AGAIN).is_none() {
        let home = Repo::empty();
        home.write("liste", "*.privat\n");
        let settings = "[core]\n\texcludesFile = ~/liste\n[status]\n\trenames = false\n";
        home.write(".gitconfig", settings);
        let (_, module) = module_path!().split_once("::").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{module}::the_users_own_ignore_list_counts"),
            ])
            .env(AGAIN, "1")
            .env("HOME", home.address())
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        return;
    }
    let repo = Repo::filled();
    repo.write("tagebuch.privat", "Liebes Tagebuch\n");
    assert_eq!(
        repo.read("tagebuch.privat").await.unwrap_err(),
        Failure::PathNotFound
    );
    assert_eq!(repo.status().await["total"], 0);
    // No other setting of the user changes an answer. This one would show two files.
    repo.git(&["mv", "README.md", "LIESMICH.md"]);
    assert_eq!(repo.status().await["total"], 1);
}

#[tokio::test]
async fn a_folder_that_is_not_the_top_of_its_repository_stays_closed() {
    let repo = Repo::filled();
    let budget = || Budget {
        until: Instant::now() + Duration::from_secs(20),
        stop: Arc::new(AtomicBool::new(false)),
    };
    for folder in [repo.0.join("src"), repo.0.join("fehlt")] {
        let project = ApprovedProject {
            root: folder.clone(),
            ..repo.project()
        };
        let answer = run(chat(&[]), project, Call::GitStatus, budget()).await;
        assert_eq!(
            answer.unwrap_err(),
            Failure::ProjectUnavailable,
            "{folder:?}"
        );
    }
}

#[tokio::test]
async fn time_and_stop_end_the_work() {
    let repo = Repo::filled();
    let late = repo
        .within(Duration::ZERO, "katosync_git_status", json!({}))
        .await;
    assert_eq!(late.unwrap_err(), Failure::TimeLimit);
    let input =
        json!({"query":"Grüße","kind":"text","path":"","caseSensitive":false,"maxResults":60});
    let call = Call::read("katosync_search", input).unwrap();
    let budget = Budget {
        until: Instant::now() + Duration::from_secs(20),
        stop: Arc::new(AtomicBool::new(true)),
    };
    assert_eq!(
        run(chat(&[]), repo.project(), call, budget)
            .await
            .unwrap_err(),
        Failure::TimeLimit
    );
}

#[tokio::test]
async fn reading_changes_nothing_in_the_repository() {
    let repo = Repo::filled();
    repo.write("README.md", "# Anders\n");
    let state = || {
        let mut files: Vec<_> = walkdir::WalkDir::new(&repo.0)
            .into_iter()
            .map(|entry| {
                let path = entry.unwrap().into_path();
                // Asks the file itself. Windows lists folders with times that lag behind.
                let data = fs::symlink_metadata(&path).unwrap();
                (path, data.len(), data.modified().unwrap())
            })
            .collect();
        files.sort();
        files
    };
    let before = state();
    repo.status().await;
    repo.list("", 6).await.unwrap();
    repo.read("README.md").await.unwrap();
    repo.search("text", "Grüße", "").await.unwrap();
    repo.log(None, "", 30).await.unwrap();
    repo.diff(None, None, "").await.unwrap();
    repo.diff(Some("HEAD"), None, "").await.unwrap();
    assert_eq!(state(), before);
}

/// The connector's repository holds the same file and checks it from the other side. With
/// KATOSYNC_WRITE_CONTRACT=<file> this test writes today's answers there instead.
#[tokio::test]
async fn answers_match_the_examples_shared_with_the_connector() {
    let repo = Repo::filled();
    let source = "const gruss = \"Grüße\";\nconst token = \"abc-123-def-456\";\n";
    repo.write("src/zugang.ts", source);
    repo.commit("Zweiter Stand\n\nMit einer Zeile dazu.");
    repo.write("README.md", "# Projekt\n\nGeändert\n");
    repo.write("neu/ä.md", "neu\n");
    repo.git(&["init", "-q", "eigenes"]);
    repo.write("eigenes/a.txt", "anderes Repository\n");
    let mut commands = Vec::new();
    for (line, folder) in [
        ("git ls-files", ""),
        ("git rev-parse --verify --quiet weg", "src"),
    ] {
        commands.push(approve(&repo.project(), line, folder, &commands).unwrap());
    }
    let shared = include_str!("../../tests/fixtures/project_tools_contract.json");
    let mut contract: Value = serde_json::from_str(shared).unwrap();
    let write = std::env::var_os("KATOSYNC_WRITE_CONTRACT");
    // The examples know every run under one name and say nothing about its time.
    const RUN: &str = "88888888-8888-4888-8888-888888888888";
    let mut last_run = Value::Null;
    for example in contract["examples"].as_array_mut().unwrap() {
        let (tool, input) = (&example["toolName"], &example["arguments"]);
        let mut asked = input.clone();
        if asked["runId"] == RUN {
            asked["runId"] = last_run.clone();
        }
        let time = Duration::from_secs(20);
        let result = repo
            .with(&commands, time, tool.as_str().unwrap(), asked)
            .await;
        let (key, value) = match result {
            Ok(mut result) => {
                let runs = result["runs"].as_array().map_or(0, Vec::len);
                for at in 0..runs {
                    same_every_time(&mut result["runs"][at], RUN);
                }
                if !result["runId"].is_null() {
                    last_run = result["runId"].clone();
                    same_every_time(&mut result, RUN);
                }
                ("result", result)
            }
            Err(failure) => ("error", json!(failure.code())),
        };
        let today = json!({"toolName":tool,"arguments":input,key:value});
        assert!(write.is_some() || *example == today, "{today:#}");
        *example = today;
    }
    if let Some(file) = write {
        fs::write(file, format!("{contract:#}\n")).unwrap();
    }
}
fn same_every_time(run: &mut Value, id: &str) {
    run["runId"] = json!(id);
    run["ago"] = json!(0);
    run["seconds"] = json!(0);
}
