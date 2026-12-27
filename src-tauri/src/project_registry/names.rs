// Created by Nikolas Kato on 27.12.2026
//! Names of folders and files that never leave the device.
use regex::Regex;
use std::sync::OnceLock;

// Spiegel von src/lib/projectExclusions.ts (EXCLUDED_DIR_NAMES). Versteckte Ordner sind generell tabu.
const EXCLUDED_DIR_NAMES: &[&str] = &[
    "node_modules",
    "deriveddata",
    "build",
    "dist",
    "out",
    "target",
    "pods",
    "carthage",
    "coverage",
    "venv",
    "__pycache__",
    "__macosx",
    "library",
    "applications",
    "secrets",
    "private",
    "keys",
    "credentials",
];

pub(crate) fn is_excluded_dir_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    lower.is_empty() || lower.starts_with('.') || EXCLUDED_DIR_NAMES.contains(&lower.as_str())
}

fn secret_file_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(^\.env(\.|$)|secret|apikey|api_key|private_key|credential|\.pem$|\.key$|\.p12$|\.pfx$|\.p8$|\.cer$|\.crt$|\.jks$|\.keystore$|\.mobileprovision$|^id_(rsa|dsa|ecdsa|ed25519)|^\.npmrc$|^\.netrc$|^\.pypirc$|\.tfvars$)",
        )
        .expect("Secret-Dateiname-RegEx ist statisch gueltig")
    })
}

pub(crate) fn is_secret_file_name(name: &str) -> bool {
    secret_file_regex().is_match(name.trim())
}
