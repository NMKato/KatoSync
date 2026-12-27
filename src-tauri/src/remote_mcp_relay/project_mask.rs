// Created by Nikolas Kato on 27.12.2026
//! Hides credentials in text before it leaves this device. It always works on the whole
//! text, so a page never starts inside a hidden value, and it keeps every line number.
//! A hidden word too many is acceptable, a readable key is not.
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

pub(super) const PLACEHOLDER: &str = "[geschützt]";

pub(super) struct Masked {
    pub text: String,
    pub hidden: usize,
}

/// Identifiers that announce a credential, and what may still follow in the same one.
const NAME: &str = "(?:password|passwd|passphrase|passwort|kennwort|secret|token|credentials?|\
    (?:api|private|access|encryption|signing|master|session|client|auth|license|webhook|hmac|jwt|\
    service|account|deploy|storage)[_-]?key|service[_-]?role(?:[_-]?key)?|[_-]pass|[_-]pwd)\
    (?:[_-]?(?:key|value|base64|b64|hex|pem|hash|prod|production|dev|test|staging|live|new|old|\
    current|default|v?[0-9]+))*";

struct Rule {
    pattern: Regex,
    /// Decides on the found value. The flag is set for settings files, where a bare word
    /// after a name is a value and not a variable.
    secret: fn(&str, bool) -> bool,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, secret| Rule {
        pattern: Regex::new(&pattern.replace("NAME", NAME)).expect("valid mask pattern"),
        secret,
    };
    vec![
        // Lines of a key whose first and last line are not part of this text.
        rule(
            r#"(?m)^[ +-]?[ \t"'`]*([A-Za-z0-9+/]{60,}={0,2})[ \t\r"'`,;\\]*$"#,
            |v, _| {
                digit(v)
                    && v.contains(|c: char| c.is_ascii_uppercase())
                    && v.contains(|c: char| c.is_ascii_lowercase())
            },
        ),
        // Formats that identify themselves.
        rule(
            r"(?-u:\b)((?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}|g?sk[_-][A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|glpat-[A-Za-z0-9_-]{16,}|xox[abeoprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[A-Z0-9]{16}|AIza[A-Za-z0-9_-]{30,}|ya29\.[A-Za-z0-9_-]{20,}|GOCSPX-[A-Za-z0-9_-]{20,}|sb_secret_[A-Za-z0-9_-]{16,}|sbp_[A-Za-z0-9]{32,}|cf(?:k|ut|at)_[A-Za-z0-9_-]{30,}|mistral_[A-Za-z0-9_-]{12,}|xai-[A-Za-z0-9_-]{30,}|npm_[A-Za-z0-9]{30,}|pypi-[A-Za-z0-9_-]{30,}|hf_[A-Za-z0-9]{30,}|whsec_[A-Za-z0-9+/=]{16,}|re_[A-Za-z0-9]{8,}_[A-Za-z0-9]{16,}|shp(?:at|ss|ca|pa)_[A-Za-z0-9]{30,}|do[opr]_v1_[a-f0-9]{40,}|lin_(?:api|oauth)_[A-Za-z0-9]{30,}|ntn_[A-Za-z0-9]{30,}|SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}|tskey-[A-Za-z0-9-]{16,}|AGE-SECRET-KEY-1[A-Z0-9]{50,})",
            |v, _| digit(v),
        ),
        rule(
            r"(?:(?-u:\b)|bot)([0-9]{8,10}:AA[A-Za-z0-9_-]{30,})",
            |_, _| true,
        ),
        rule(
            r"(?i)(?-u:\b)(?:bearer|basic)\s+([A-Za-z0-9._~+/=-]{16,})",
            |v, _| digit(v),
        ),
        // User name and password, or a lone token, in an address.
        rule(
            r#"(?-u:\b)[A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"'`<>]*:([^\s/@"'`<>]+)@"#,
            |v, _| !reference(v),
        ),
        rule(
            r#"(?-u:\b)[A-Za-z][A-Za-z0-9+.-]*://([^\s/:@"'`<>?#]{20,})@"#,
            |v, _| digit(v) && !reference(v),
        ),
        rule(r"hooks\.slack\.com/services/([A-Za-z0-9/]{20,})", |_, _| {
            true
        }),
        rule(
            r"discord(?:app)?\.com/api/webhooks/[0-9]+/([A-Za-z0-9_-]{40,})",
            |_, _| true,
        ),
        // Connection strings, query parameters and command line options.
        rule(
            r#"(?i)(?:^|[^A-Za-z0-9])(?:password|pwd|accountkey|sharedaccesskey|access_token|refresh_token|id_token|api_?key|client_secret|signature|sig|token)=([^;&\s"'`#<>(){}\[\],\\]{8,})"#,
            |v, _| digit(v) && !reference(v),
        ),
        rule(
            r#"(?i)(?:^|[\s"'`])--?[a-z0-9-]*NAME[ =]["']?([^\s"'`<>\\]{8,})"#,
            |v, _| digit(v) && !reference(v),
        ),
        // name = "value" in any language, also inside escaped JSON.
        rule(
            r#"(?im)(?:^|[^A-Za-z0-9])[A-Za-z0-9_.$-]*NAME\\?["'`]?\]?\s*(?::\s*[A-Za-z_&<>?' ]{1,40}=|:=|=>|:|={1,3})\s*\\?["'`]([^"'`\s\\]{8,})\\?["'`]"#,
            |v, _| !harmless(v) && (v.is_ascii() || digit(v)),
        ),
        // ("name", "value")
        rule(
            r#"(?i)["'`][A-Za-z0-9_.-]*NAME["'`]\s*,\s*["'`]([^"'`\s\\]{8,})["'`]"#,
            |v, _| digit(v) && !harmless(v),
        ),
        // name = value and name: value without quotes.
        rule(
            r#"(?im)^[ +-]?\s*(?:-\s+)?(?:export\s+|set\s+|\$env:)?[A-Za-z0-9_.-]*NAME\s*[=:]\s*([^\s"'`#,;()\[\]{}]{8,})\s*(?:#.*)?$"#,
            |v, settings| !harmless(v) && (settings || digit(v) && !word(v)),
        ),
        // <key>name</key><string>value</string> and <name>value</name>
        rule(
            r"(?i)<(?:key>[^<]*NAME</key>\s*<string|[A-Za-z0-9_.:-]*NAME)>\s*([^<\s]{8,})\s*<",
            |v, _| !harmless(v),
        ),
        // Private members of a JSON Web Key.
        rule(
            r#"\\?["']?(?-u:\b)(?:d|k|p|q|dp|dq|qi)\\?["']?\s*:\s*\\?["']([A-Za-z0-9_-]{40,})\\?["']"#,
            |v, _| digit(v),
        ),
    ]
});

fn digit(value: &str) -> bool {
    value.contains(|c: char| c.is_ascii_digit())
}

/// Letters only, joined by the signs that also join names in code.
fn word(value: &str) -> bool {
    value
        .split(['.', '-', '/', ':'])
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphabetic() || "_$".contains(c)))
}

/// A variable or a placeholder that somebody else fills in.
fn reference(value: &str) -> bool {
    static FORM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:\$[A-Za-z_{(]|\{|<|%[A-Za-z_{(]|process\.env|import\.meta|os\.environ|env\.|Deno\.env|ENV\[|secrets\.|vars\.|\*+$|\.\.\.|[xX]+$)|\$\{|\{\{",
        )
        .expect("valid reference pattern")
    });
    FORM.is_match(value)
}

/// Also words that only repeat the name, like token: "access_token".
fn harmless(value: &str) -> bool {
    static WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            "(?i)^(?:(?:(?:current|new|old|access|refresh|client|service|role|api|public|private|\
             the|your|my|user|auth|id|bearer|basic|jwt|confirm|repeat|reset|forgot)[-_. ]?)*{NAME}s?|\
             include|omit|same-origin|required|optional|undefined|redacted|{})$",
            regex::escape(PLACEHOLDER)
        ))
        .expect("valid word pattern")
    });
    reference(value) || WORDS.is_match(value)
}

/// Settings and notes, in contrast to program code.
fn settings_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_ascii_lowercase());
    ending.is_none_or(|ending| {
        matches!(
            ending.as_str(),
            "yml"
                | "yaml"
                | "ini"
                | "cfg"
                | "conf"
                | "config"
                | "properties"
                | "toml"
                | "env"
                | "txt"
                | "md"
                | "json"
                | "plist"
                | "xcconfig"
                | "example"
                | "sample"
                | "log"
        )
    })
}

/// The text between the first and the last line of a private key.
fn private_keys(text: &str, found: &mut Vec<Range<usize>>) {
    static BEGIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----").expect("valid pattern")
    });
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("-----END [A-Z0-9 ]*PRIVATE KEY").expect("valid pattern"));
    let mut from = 0;
    for end in END.find_iter(text) {
        if let Some(begin) = BEGIN.find_iter(&text[from..end.start()]).last() {
            let inner = from + begin.end()..end.start();
            let key = &text[inner.clone()];
            // A program that only mentions both lines has other signs in between.
            if key.bytes().filter(u8::is_ascii_alphanumeric).count() >= 40
                && key.chars().all(|c| {
                    c.is_ascii_alphanumeric() || c.is_whitespace() || "+/=\\\"'`,:;.()-".contains(c)
                })
            {
                found.push(inner);
            }
        }
        from = end.end();
    }
}

fn hide(text: &str, settings: bool, diff: bool, out: &mut String) -> usize {
    let mut found = Vec::new();
    private_keys(text, &mut found);
    for rule in RULES.iter() {
        for hit in rule.pattern.captures_iter(text) {
            if let Some(value) = hit.get(1) {
                if (rule.secret)(value.as_str(), settings) {
                    found.push(value.range());
                }
            }
        }
    }
    found.sort_by_key(|range| range.start);
    let mut hidden: Vec<Range<usize>> = Vec::new();
    for range in found {
        match hidden.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => hidden.push(range),
        }
    }
    let mut at = 0;
    for range in &hidden {
        out.push_str(&text[at..range.start]);
        for (number, line) in text[range.clone()].split_inclusive('\n').enumerate() {
            // A diff keeps the sign in front of each line.
            let sign = usize::from(diff && number > 0 && line.starts_with(['+', '-', ' ']));
            out.push_str(&line[..sign]);
            if !line[sign..].trim().is_empty() {
                out.push_str(PLACEHOLDER);
            }
            if line.ends_with('\n') {
                out.push('\n');
            }
        }
        at = range.end;
    }
    out.push_str(&text[at..]);
    hidden.len()
}

/// `path` only tells settings files from program code.
pub(super) fn mask(text: &str, path: &str) -> Masked {
    let mut out = String::with_capacity(text.len());
    let hidden = hide(text, settings_file(path), false, &mut out);
    Masked { text: out, hidden }
}

/// The same for the patches of several files.
pub(super) fn mask_diff(text: &str) -> Masked {
    const HEAD: &str = "diff --git ";
    let mut out = String::with_capacity(text.len());
    let (mut from, mut hidden) = (0, 0);
    while from < text.len() {
        let rest = &text[from..];
        let to = rest
            .match_indices(HEAD)
            .map(|(at, _)| at)
            .find(|at| *at > 0 && rest.as_bytes()[at - 1] == b'\n')
            .unwrap_or(rest.len());
        let head = rest[..to].lines().next().unwrap_or_default();
        hidden += hide(&rest[..to], settings_file(head), true, &mut out);
        from += to;
    }
    Masked { text: out, hidden }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like a key but made up here, so no scanner takes it for a real one.
    fn made_up(prefix: &str, length: usize) -> String {
        let signs = b"k3Jx9QmZ2vLp7RtB5nWc8HyD4sGf6TaE";
        prefix
            .chars()
            .chain((0..length).map(|n| signs[n * 7 % signs.len()] as char))
            .collect()
    }
    fn hidden(text: &str, path: &str, value: &str) {
        let masked = mask(text, path);
        assert!(
            !masked.text.contains(value),
            "still readable: {}",
            masked.text
        );
        assert!(masked.text.contains(PLACEHOLDER));
        assert!(masked.hidden > 0);
        assert_eq!(masked.text.lines().count(), text.lines().count());
    }
    fn unchanged(text: &str, path: &str) {
        let masked = mask(text, path);
        assert_eq!((masked.text.as_str(), masked.hidden), (text, 0));
    }

    #[test]
    fn hides_formats_that_identify_themselves() {
        for (prefix, length) in [
            ("sk-", 40),
            ("sk-ant-api03-", 60),
            ("sk_live_", 24),
            ("sk_", 40),
            ("gsk_", 48),
            ("ghp_", 36),
            ("gho_", 36),
            ("github_pat_", 60),
            ("glpat-", 20),
            ("xoxb-", 40),
            ("AIza", 35),
            ("GOCSPX-", 28),
            ("sb_secret_", 30),
            ("sbp_", 40),
            ("mistral_", 32),
            ("npm_", 36),
            ("hf_", 34),
            ("whsec_", 32),
            ("shpat_", 32),
            ("tskey-auth-", 30),
            ("rk_live_", 24),
            ("ya29.", 40),
            ("cfut_", 40),
            ("xai-", 60),
            ("pypi-", 60),
            ("lin_api_", 40),
            ("ntn_", 44),
        ] {
            let value = made_up(prefix, length);
            hidden(
                &format!("Notiz: {value}, bitte tauschen\n"),
                "notiz.md",
                &value,
            );
            hidden(&format!("call(\"{value}\")\n"), "src/a.ts", &value);
        }
        for value in [
            format!(
                "{}.{}.{}",
                made_up("eyJ", 20),
                made_up("eyJ", 40),
                made_up("", 43)
            ),
            format!("SG.{}.{}", made_up("", 22), made_up("", 43)),
            format!("{}_{}", made_up("re_", 8), made_up("", 24)),
            format!("dop_v1_{}", "0a1b2c3d".repeat(8)),
            format!("AKIA{}", "Q7ZP2M4X".repeat(2)),
            format!("AGE-SECRET-KEY-1{}", "Q7ZP2M4X".repeat(7)),
        ] {
            hidden(&format!("const a = '{value}';"), "src/a.ts", &value);
        }
        let bot = format!("123456789:AA{}", made_up("", 33));
        hidden(
            &format!("https://api.example.invalid/bot{bot}/send"),
            "a.sh",
            &bot,
        );
    }

    #[test]
    fn hides_values_behind_telling_names() {
        let value = "Sommer-Regen_2026";
        for line in [
            "password: \"§\"",
            "const API_KEY = '§';",
            "let apiKey: String = \"§\"",
            "const SERVICE_ROLE_KEY: &str = \"§\";",
            "token := `§`",
            "'client_secret' => '§',",
            "{\"refresh_token\":\"§\"}",
            "\"{\\\"password\\\":\\\"§\\\"}\"",
            "process.env.SUPABASE_SECRET_KEY = \"§\"",
            "headers[\"x-api-key\"] = \"§\"",
            ".header(\"apikey\", \"§\")",
            "<key>ApiToken</key><string>§</string>",
            "<password>§</password>",
            "curl --api-key § https://example.invalid",
            "tool --token=§",
            "https://example.invalid/?a=1&access_token=§&b=2",
            "Server=db;Password=§;Port=1",
            "postgres://user:§@db.example.invalid/app",
            "export DB_PASSWORD=§",
            "DB_PASSWORD=§ # alt",
            "  password: §",
            "$env:API_KEY = §",
        ] {
            let text = format!("eins\n{}\ndrei\n", line.replace('§', value));
            hidden(&text, "konfig.yml", value);
            hidden(&text, "src/main.rs", value);
        }
        // Without a number it is only a value in a settings file, in code it is a name.
        hidden("password=sonnenschein\n", "app.env", "sonnenschein");
        hidden(
            "secret: sonnenschein\n",
            "docker-compose.yml",
            "sonnenschein",
        );
        hidden(
            "password = \"sonnenschein\"\n",
            "src/main.rs",
            "sonnenschein",
        );
    }

    #[test]
    fn hides_keys_that_only_their_place_gives_away() {
        let value = made_up("", 43);
        for line in [
            "curl -H 'Authorization: Bearer §' https://example.invalid",
            "authorization: basic §",
            "git clone https://§@git.example.invalid/a.git",
            "https://hooks.slack.com/services/T0/B0/§",
            "https://discord.com/api/webhooks/1234/§",
            "{\"crv\":\"Ed25519\",\"d\":\"§\",\"kty\":\"OKP\"}",
        ] {
            hidden(&line.replace('§', &value), "src/a.ts", &value);
        }
    }

    #[test]
    fn leaves_ordinary_code_and_text_alone() {
        for text in [
            "const token = props.token;\nlet password = args.password;\n",
            "    token = request.token\n    password=options.password\n",
            "fetch(url, {credentials: \"same-origin\"});\n",
            "<input type=\"password\" autoComplete=\"current-password\" />\n",
            "\"login.passwordLabel\": \"Passwort eingeben\",\n\"login.password\": \"Passwort\",\n",
            "apiKey: process.env.API_KEY,\npassword: \"${DB_PASSWORD}\",\n",
            "token: ${{ secrets.DEPLOY_TOKEN }}\napi_key: <your-api-key>\n",
            "tokenizer = \"cl100k_base\"\nmax_tokens: 4096\ntokenCount: 12345678\n",
            "Das Kennwort steht im Schlüsselbund, der Token läuft nach 60 Minuten ab.\n",
            "https://example.invalid/pfad?seite=2&sortierung=name\n",
            "git@github.com:NMKato/KatoSync.git\nhttps://github.com/NMKato/KatoSync\n",
            "\"integrity\": \"sha512-abc\"\n",
            "if (!password || password.length < 12) return \"PASSWORD_TOO_SHORT\";\n",
            "\"setup.gateToken\": \"Токен доступа\",\n\"a.token\": \"Маркерный\",\n",
        ] {
            unchanged(text, "src/a.ts");
        }
        unchanged(
            &format!("{}\n{}\n", "0a1b2c3d".repeat(8), "f".repeat(64)),
            "summen.txt",
        );
    }

    #[test]
    fn hides_private_keys_and_keeps_every_line_number() {
        let row = made_up("MIIEv", 59);
        let begin = "-----BEGIN PRIVATE KEY-----";
        let end = "-----END PRIVATE KEY-----";
        let text = format!("vorher\n{begin}\n{row}\n{row}\nkurz+/9Zq==\n{end}\nnachher\n");
        let masked = mask(&text, "a.txt");
        assert_eq!(
            masked.text,
            format!(
                "vorher\n{begin}\n{PLACEHOLDER}\n{PLACEHOLDER}\n{PLACEHOLDER}\n{end}\nnachher\n"
            )
        );
        assert_eq!(masked.hidden, 1);
        // In one line, as environment files and JSON have it.
        hidden(
            &format!("K=\"{begin}\\n{row}\\nkurz9Zq\\n{end}\\n\""),
            "a.env",
            "kurz9Zq",
        );
        // Only a part of the key, as a page of a diff may show it.
        hidden(&format!("{row}\n{row}\n"), "a.txt", &row);
        // Code that only mentions the two lines stays readable, a key after it does not.
        let code = format!("if text.contains(\"{begin}\") {{ return cut(\"{end}\"); }}\n");
        unchanged(&code, "src/a.rs");
        hidden(&format!("{code}{text}"), "src/a.rs", "kurz+/9Zq==");
        hidden(
            &format!("// {begin}\nfn a() {{}}\n{text}"),
            "src/a.rs",
            "kurz+/9Zq==",
        );
    }

    #[test]
    fn a_diff_keeps_its_shape() {
        let row = made_up("MIIEv", 59);
        let text = format!(
            "diff --git a/a.pem.txt b/a.pem.txt\n@@ -1,2 +1,5 @@\n eins\n+-----BEGIN PRIVATE KEY-----\n+{row}\n+kurz9Zq==\n+-----END PRIVATE KEY-----\n-password=sonnenschein\n+password=regentropfen\n\
             diff --git a/src/a.py b/src/a.py\n@@ -1 +1 @@\n-    password=options.password\n+    password=\"hunter-2-hunter\"\n"
        );
        let masked = mask_diff(&text);
        assert_eq!(
            masked.text,
            format!(
                "diff --git a/a.pem.txt b/a.pem.txt\n@@ -1,2 +1,5 @@\n eins\n+-----BEGIN PRIVATE KEY-----\n+{PLACEHOLDER}\n+{PLACEHOLDER}\n+-----END PRIVATE KEY-----\n-password={PLACEHOLDER}\n+password={PLACEHOLDER}\n\
                 diff --git a/src/a.py b/src/a.py\n@@ -1 +1 @@\n-    password=options.password\n+    password=\"{PLACEHOLDER}\"\n"
            )
        );
        assert_eq!(masked.hidden, 4);
        assert_eq!(mask_diff("").text, "");
    }
}
