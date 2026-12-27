// Created by Nikolas Kato on 27.12.2026
//! The app's own rules for names. The user's project list stays out of these tests.
#[path = "../../../src-tauri/src/project_registry/names.rs"]
mod names;
pub(crate) use names::{is_excluded_dir_name, is_secret_file_name};

pub(crate) fn project_registry_load() -> Result<Option<serde_json::Value>, String> {
    Err("OFFLINE_HARNESS_REGISTRY_UNAVAILABLE".into())
}
pub(crate) fn run_git(_: &std::path::Path, _: &[&str]) -> Option<Vec<u8>> {
    None
}
