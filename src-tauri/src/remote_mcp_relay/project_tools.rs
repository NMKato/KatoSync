// Created by Nikolas Kato on 27.12.2026
//! Answers one question of a chat about one approved project.
use super::git_status::ApprovedProject;
use super::project_contract::{Answer, Budget, Call, Failure};
use super::project_files::{self as files, Place};
use super::project_git::Git;
use super::project_runs::Chat;

/// Dropping this future ends Git at once and file work at its next check. A command that
/// was started goes on.
pub(super) async fn run(
    chat: Chat,
    project: ApprovedProject,
    call: Call,
    budget: Budget,
) -> Result<Answer, Failure> {
    let root = project.root.clone();
    let git = async || Git::open(&root, budget.until.into()).await;
    match call {
        Call::GitStatus => git().await?.status().await.map(Answer::GitStatus),
        Call::GitLog(input) => git().await?.log(&input).await.map(Answer::GitLog),
        Call::GitDiff(input) => git().await?.diff(&input).await.map(Answer::GitDiff),
        Call::ListCommands => Ok(Answer::Commands(chat.commands(&project))),
        Call::RunCommand(input) => {
            let run = chat.start(&project, &input, &budget).await;
            run.map(Answer::Run)
        }
        Call::ReadOutput(input) => chat.read(&project, &input, &budget).await.map(Answer::Run),
        Call::StopCommand(input) => chat.stop(&project, &input, &budget).await.map(Answer::Run),
        Call::ListDirectory(input) => {
            let git = git().await?;
            if files::locate(&root, &input.path)? == Place::File {
                return Err(Failure::NotADirectory);
            }
            let visible = git.visible(&input.path).await?;
            blocking(move || files::list(&root, &visible, &input).map(Answer::ListDirectory)).await
        }
        Call::ReadFile(input) => {
            let git = git().await?;
            if files::locate(&root, &input.path)? == Place::Folder {
                return Err(Failure::NotAFile);
            }
            let visible = git.visible(&input.path).await?;
            blocking(move || files::read(&root, &visible, &input).map(Answer::ReadFile)).await
        }
        Call::Search(input) => {
            let git = git().await?;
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
