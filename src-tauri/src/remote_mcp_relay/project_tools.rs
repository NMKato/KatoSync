// Created by Nikolas Kato on 27.12.2026
//! Answers one question of a chat about one approved project.
use super::project_contract::{Answer, Budget, Call, Failure};
use super::project_files::{self as files, Place};
use super::project_git::Git;
use std::path::PathBuf;

/// Dropping this future ends Git at once and file work at its next check.
pub(super) async fn run(root: PathBuf, call: Call, budget: Budget) -> Result<Answer, Failure> {
    let git = Git::open(&root, budget.until.into()).await?;
    match call {
        Call::GitStatus => git.status().await.map(Answer::GitStatus),
        Call::GitLog(input) => git.log(&input).await.map(Answer::GitLog),
        Call::GitDiff(input) => git.diff(&input).await.map(Answer::GitDiff),
        Call::ListDirectory(input) => {
            if files::locate(&root, &input.path)? == Place::File {
                return Err(Failure::NotADirectory);
            }
            let visible = git.visible(&input.path).await?;
            blocking(move || files::list(&root, &visible, &input).map(Answer::ListDirectory)).await
        }
        Call::ReadFile(input) => {
            if files::locate(&root, &input.path)? == Place::Folder {
                return Err(Failure::NotAFile);
            }
            let visible = git.visible(&input.path).await?;
            blocking(move || files::read(&root, &visible, &input).map(Answer::ReadFile)).await
        }
        Call::Search(input) => {
            files::locate(&root, &input.path)?;
            let visible = git.visible(&input.path).await?;
            blocking(move || files::search(&root, &visible, &input, &budget).map(Answer::Search))
                .await
        }
    }
}

async fn blocking(
    work: impl FnOnce() -> Result<Answer, Failure> + Send + 'static,
) -> Result<Answer, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or(Err(Failure::LocalError))
}

#[cfg(test)]
#[path = "project_tools_tests.rs"]
mod tests;
