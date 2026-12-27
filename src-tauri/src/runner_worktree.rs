// Created by NMKato Solutions
//! Bounded Git post-processing for the local runner.
//! A failed run preserves its worktree and refs. This does not isolate a live
//! runner from other writers or undo changes made by the runner itself.

use crate::{git_capture, git_capture_raw};
use std::collections::HashSet;

pub(crate) fn worktree_paths(repo: &str) -> Result<Vec<String>, String> {
    let output = git_capture_raw(
        repo,
        &[
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--",
            ":!.katosync",
            ":!KatoContext",
        ],
    )?;
    // --no-renames avoids the second, unprefixed path record of -z renames.
    Ok(output
        .split(|byte| *byte == 0)
        .filter_map(|record| record.get(3..))
        .map(|path| String::from_utf8_lossy(path).to_string())
        .collect())
}

pub(crate) fn stage_file_results(
    repo: &str,
    result_rel: &str,
    pre_dirty: &HashSet<String>,
    runner_succeeded: bool,
) -> Result<Vec<String>, String> {
    let observed = worktree_paths(repo)?;
    let prefix = format!("{result_rel}/");
    if !runner_succeeded {
        // Audit partial results without altering the index of a failed run.
        return Ok(observed
            .into_iter()
            .filter(|path| path.starts_with(&prefix))
            .collect());
    }
    let outside: Vec<&str> = observed
        .iter()
        .filter(|path| !path.starts_with(&prefix) && !pre_dirty.contains(path.as_str()))
        .map(String::as_str)
        .collect();
    if !outside.is_empty() {
        return Err(format!(
            "Datei-Modus: Änderungen außerhalb von {result_rel}/ erkannt ({}). Lauf zur Prüfung angehalten.",
            outside.join(", ")
        ));
    }
    // Literal scope: a title containing [] must not select a sibling directory.
    // Force-add still supports results intentionally hidden by a user's ignore rule.
    git_capture(
        repo,
        &["--literal-pathspecs", "add", "-f", "--", result_rel],
    )?;
    let output = git_capture_raw(
        repo,
        &[
            "--literal-pathspecs",
            "diff",
            "--cached",
            "-z",
            "--name-only",
            "--",
            result_rel,
        ],
    )?;
    Ok(output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).to_string())
        .collect())
}

pub(crate) fn commit_file_results(
    repo: &str,
    result_rel: &str,
    message: &str,
) -> Result<String, String> {
    // Restrict the commit as well as staging: unrelated entries may already be
    // staged by the user. --only preserves those entries for their own commit.
    git_capture(
        repo,
        &[
            "--literal-pathspecs",
            "commit",
            "--only",
            "-m",
            message,
            "--",
            result_rel,
        ],
    )?;
    git_capture(repo, &["rev-parse", "HEAD"])
}

pub(crate) fn finish_worktree(
    repo: &str,
    default_branch: &str,
    branch: &str,
    file_mode: bool,
    commit: Option<&str>,
    succeeded: bool,
) -> Result<(), String> {
    if !succeeded {
        // commit=None does not prove an empty branch: the child or another writer
        // may have committed. Keep files, index, current branch and refs intact.
        return Ok(());
    }
    // A failed checkout must not be followed by a merge into an unrelated branch.
    git_capture(repo, &["checkout", default_branch])?;
    if file_mode && commit.is_some() {
        git_capture(repo, &["merge", "--ff-only", branch])?;
        git_capture(repo, &["branch", "-d", branch])?;
    } else if commit.is_none() {
        // Even a successful child can have made commits the wrapper did not make.
        // Git must prove the branch is merged; never force-delete unknown content.
        git_capture(repo, &["branch", "-d", branch])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    struct Repo {
        root: PathBuf,
        path: PathBuf,
    }

    impl Repo {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("katosync-run-recovery-{}", uuid::Uuid::new_v4()));
            let path = root.join("repo");
            let template = root.join("empty-template");
            let hooks = root.join("empty-hooks");
            fs::create_dir_all(&path).unwrap();
            fs::create_dir_all(&template).unwrap();
            fs::create_dir_all(&hooks).unwrap();
            let init = Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(["init", "-b", "main", "--template"])
                .arg(&template)
                .output()
                .unwrap();
            assert!(init.status.success(), "temporary Git init failed");
            let repo = Self { root, path };
            for (key, value) in [
                ("user.name", "NMKato"),
                ("user.email", "nmkato@web.de"),
                ("commit.gpgsign", "false"),
                ("core.fsmonitor", "false"),
                ("core.autocrlf", "false"),
            ] {
                repo.git(&["config", key, value]);
            }
            repo.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
            repo.write(".git/info/attributes", "* -filter -text -diff -merge\n");
            repo.write("source.txt", "baseline source\n");
            repo.write("staged.txt", "baseline staged\n");
            repo.git(&["add", "--", "source.txt", "staged.txt"]);
            repo.git(&["commit", "-m", "fixture baseline"]);
            repo.git(&["checkout", "-b", "task"]);
            repo
        }

        fn name(&self) -> &str {
            self.path.to_str().unwrap()
        }
        fn git(&self, args: &[&str]) -> String {
            git_capture(self.name(), args).unwrap()
        }
        fn write(&self, path: &str, body: &str) {
            let target = self.path.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, body).unwrap();
        }
        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.path.join(path)).unwrap()
        }
        fn foreign_index(&self) -> Vec<u8> {
            git_capture_raw(
                self.name(),
                &[
                    "ls-files",
                    "--stage",
                    "-z",
                    "--",
                    "source.txt",
                    "staged.txt",
                ],
            )
            .unwrap()
        }
        fn owner_changes(&self) {
            self.write("source.txt", "owner working change\n");
            self.write("staged.txt", "owner staged change\n");
            self.git(&["add", "--", "staged.txt"]);
            self.write("staged.txt", "owner later working change\n");
            self.write("notes/untracked.txt", "owner untracked content\n");
        }
        fn assert_owner_changes(&self, index: &[u8]) {
            assert_eq!(self.read("source.txt"), "owner working change\n");
            assert_eq!(self.read("staged.txt"), "owner later working change\n");
            assert_eq!(
                self.read("notes/untracked.txt"),
                "owner untracked content\n"
            );
            assert_eq!(self.foreign_index(), index);
            assert!(git_capture(
                self.name(),
                &["ls-files", "--error-unmatch", "--", "notes/untracked.txt"]
            )
            .is_err());
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn failed_run_preserves_existing_worktree_index_and_untracked_files() {
        let repo = Repo::new();
        repo.owner_changes();
        let index = repo.foreign_index();
        let pre_dirty = worktree_paths(repo.name()).unwrap().into_iter().collect();
        repo.write("KatoResults/Result/partial.txt", "partial output\n");
        let paths =
            stage_file_results(repo.name(), "KatoResults/Result", &pre_dirty, false).unwrap();
        assert_eq!(paths, ["KatoResults/Result/partial.txt"]);
        finish_worktree(repo.name(), "main", "task", true, None, false).unwrap();
        repo.assert_owner_changes(&index);
        assert_eq!(repo.git(&["branch", "--show-current"]), "task");
        assert_eq!(
            repo.git(&["rev-parse", "task"]),
            repo.git(&["rev-parse", "HEAD"])
        );
        assert_eq!(
            repo.read("KatoResults/Result/partial.txt"),
            "partial output\n"
        );
    }

    #[test]
    fn out_of_scope_failure_preserves_user_files_and_unexpected_output() {
        let repo = Repo::new();
        repo.owner_changes();
        let index = repo.foreign_index();
        let pre_dirty = worktree_paths(repo.name()).unwrap().into_iter().collect();
        repo.write("KatoResults/Result/output.txt", "result\n");
        repo.write(
            "unexpected/new.txt",
            "unexpected output retained for review\n",
        );
        assert!(stage_file_results(repo.name(), "KatoResults/Result", &pre_dirty, true).is_err());
        finish_worktree(repo.name(), "main", "task", true, None, false).unwrap();
        repo.assert_owner_changes(&index);
        assert_eq!(
            repo.read("unexpected/new.txt"),
            "unexpected output retained for review\n"
        );
        assert_eq!(repo.read("KatoResults/Result/output.txt"), "result\n");
        assert_eq!(repo.git(&["branch", "--show-current"]), "task");
    }

    #[test]
    fn failed_wrapper_preserves_commits_made_by_a_child_or_other_writer() {
        let repo = Repo::new();
        repo.write("child.txt", "child commit must remain reachable\n");
        repo.git(&["add", "--", "child.txt"]);
        repo.git(&["commit", "-m", "fixture child commit"]);
        let child_tip = repo.git(&["rev-parse", "HEAD"]);
        repo.owner_changes();
        let index = repo.foreign_index();
        finish_worktree(repo.name(), "main", "task", true, None, false).unwrap();
        repo.assert_owner_changes(&index);
        assert_eq!(repo.git(&["rev-parse", "task"]), child_tip);
        assert_eq!(repo.git(&["branch", "--show-current"]), "task");
        assert_eq!(
            repo.read("child.txt"),
            "child commit must remain reachable\n"
        );
    }

    #[test]
    fn successful_file_run_commits_only_literal_results_and_preserves_foreign_index() {
        let repo = Repo::new();
        repo.owner_changes();
        // An existing sibling must not match the title's square brackets.
        repo.write("KatoResults/Result 1/owner.txt", "unrelated sibling\n");
        let index = repo.foreign_index();
        let pre_dirty = worktree_paths(repo.name()).unwrap().into_iter().collect();
        let scope = "KatoResults/Result [1]";
        repo.write("KatoResults/Result [1]/output.txt", "completed output\n");
        let paths = stage_file_results(repo.name(), scope, &pre_dirty, true).unwrap();
        assert_eq!(paths, ["KatoResults/Result [1]/output.txt"]);
        let commit = commit_file_results(repo.name(), scope, "fixture result commit").unwrap();
        assert_eq!(
            repo.git(&["diff-tree", "--no-commit-id", "--name-only", "-r", &commit]),
            "KatoResults/Result [1]/output.txt"
        );
        repo.assert_owner_changes(&index);
        finish_worktree(repo.name(), "main", "task", true, Some(&commit), true).unwrap();
        repo.assert_owner_changes(&index);
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), commit);
        assert_eq!(
            repo.read("KatoResults/Result 1/owner.txt"),
            "unrelated sibling\n"
        );
    }

    #[test]
    fn ignored_result_directory_still_produces_a_scoped_commit() {
        let repo = Repo::new();
        repo.write(".git/info/exclude", "KatoResults/\n");
        let pre_dirty = worktree_paths(repo.name()).unwrap().into_iter().collect();
        repo.write("KatoResults/Result/output.txt", "ignored result\n");
        let paths =
            stage_file_results(repo.name(), "KatoResults/Result", &pre_dirty, true).unwrap();
        assert_eq!(paths, ["KatoResults/Result/output.txt"]);
        let commit =
            commit_file_results(repo.name(), "KatoResults/Result", "fixture ignored result")
                .unwrap();
        assert_eq!(
            repo.git(&["diff-tree", "--no-commit-id", "--name-only", "-r", &commit]),
            "KatoResults/Result/output.txt"
        );
    }

    #[test]
    fn successful_wrapper_without_its_own_commit_cannot_force_delete_child_commits() {
        let repo = Repo::new();
        repo.write("child.txt", "child commit\n");
        repo.git(&["add", "--", "child.txt"]);
        repo.git(&["commit", "-m", "fixture child commit"]);
        let child_tip = repo.git(&["rev-parse", "HEAD"]);
        assert!(finish_worktree(repo.name(), "main", "task", false, None, true).is_err());
        assert_eq!(repo.git(&["rev-parse", "task"]), child_tip);
    }

    #[test]
    fn worktree_status_reports_both_rename_paths_without_malformed_records() {
        let repo = Repo::new();
        repo.git(&["mv", "source.txt", "renamed source.txt"]);
        let paths = worktree_paths(repo.name()).unwrap();
        assert!(paths.iter().any(|path| path == "source.txt"));
        assert!(paths.iter().any(|path| path == "renamed source.txt"));
        assert_eq!(paths.len(), 2);
    }
}
