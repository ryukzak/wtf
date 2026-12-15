//! Cherry-picks and merges worked out in git's object store, without
//! touching any files: whether commits apply somewhere, and applying them
//! onto, or merging into, a branch no worktree has checked out.

use crate::{CoreError, git};
use std::path::Path;

/// What applying commits, oldest first, onto a commit would do.
#[derive(Debug, Clone, PartialEq)]
pub enum Forecast {
    /// Every commit applies; `empty` of them change nothing there, as when
    /// they were applied before, and are left out.
    Clean { empty: usize },
    /// The commit at `step`, from 0, conflicts with what is there in `files`.
    Conflicts { step: usize, files: Vec<String> },
}

impl Forecast {
    /// A few words for a menu: "clean", "1 conflict", "already there".
    pub fn hint(&self, picked: usize) -> String {
        match self {
            Forecast::Clean { empty } if *empty == picked => "already there".into(),
            Forecast::Clean { .. } => "clean".into(),
            Forecast::Conflicts { files, .. } => match files.len() {
                1 => "1 conflict".into(),
                n => format!("{n} conflicts"),
            },
        }
    }
}

/// Applies `commits`, oldest first, onto `onto` as cherry-pick would, a merge
/// against its first parent: the new tip, or where it stops. Only objects
/// are written; no ref, index or file changes.
fn apply(repo: &str, onto: &str, commits: &[String]) -> Result<(String, Forecast), CoreError> {
    let mut tip = git::run(
        repo,
        &["rev-parse", "--verify", &format!("{onto}^{{commit}}")],
    )?
    .trim()
    .to_string();
    let mut empty = 0;
    for (step, commit) in commits.iter().enumerate() {
        let base = format!("--merge-base={commit}^1");
        let (clean, out) = git::run_answer(
            repo,
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                &base,
                &tip,
                commit,
            ],
            None,
            &[],
        )?;
        let mut lines = out.lines();
        let tree = lines.next().unwrap_or_default().trim().to_string();
        if !clean {
            let mut files: Vec<String> = lines
                .take_while(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
            files.dedup();
            return Ok((tip, Forecast::Conflicts { step, files }));
        }
        let before = git::run(repo, &["rev-parse", &format!("{tip}^{{tree}}")])?;
        if before.trim() == tree {
            empty += 1;
            continue;
        }
        tip = git::copy_commit_onto(repo, commit, &tree, &[&tip], None)?;
    }
    Ok((tip, Forecast::Clean { empty }))
}

/// Whether `commits`, oldest first, would apply onto `onto`, a branch or a
/// commit.
pub fn pick_forecast(repo: &str, onto: &str, commits: &[String]) -> Result<Forecast, CoreError> {
    apply(repo, onto, commits).map(|(_, forecast)| forecast)
}

/// Cherry-picks `commits`, oldest first, onto `branch` without checking it
/// out: only when all apply cleanly, else nothing changes. Returns what it
/// found either way.
pub fn pick_onto_branch(
    repo: &str,
    branch: &str,
    commits: &[String],
) -> Result<Forecast, CoreError> {
    let reference = format!("refs/heads/{branch}");
    let old = git::run(repo, &["rev-parse", "--verify", &reference])?
        .trim()
        .to_string();
    let (tip, forecast) = apply(repo, &old, commits)?;
    if matches!(forecast, Forecast::Clean { .. }) && tip != old {
        git::run(
            repo,
            &[
                "update-ref",
                "-m",
                "wtf: cherry-pick",
                &reference,
                &tip,
                &old,
            ],
        )?;
    }
    Ok(forecast)
}

/// Merges `from` into `branch` without checking it out, always with a
/// merge commit, as `git merge --no-ff` makes: only when it merges cleanly,
/// else nothing changes and the error names the files in conflict.
/// `Ok(false)` when `branch` has `from` already.
pub fn merge_into_branch(repo: &str, branch: &str, from: &str) -> Result<bool, CoreError> {
    let reference = format!("refs/heads/{branch}");
    let old = git::run(repo, &["rev-parse", "--verify", &reference])?
        .trim()
        .to_string();
    let theirs = git::run(
        repo,
        &["rev-parse", "--verify", &format!("{from}^{{commit}}")],
    )?
    .trim()
    .to_string();
    if has_commit(repo, &old, &theirs) {
        return Ok(false);
    }
    let (clean, out) = git::run_answer(
        repo,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            &old,
            &theirs,
        ],
        None,
        &[],
    )?;
    let mut lines = out.lines();
    let tree = lines.next().unwrap_or_default().trim().to_string();
    if !clean {
        let mut files: Vec<&str> = lines.take_while(|line| !line.is_empty()).collect();
        files.dedup();
        return Err(CoreError::new(format!(
            "Merging {from} into {branch} conflicts in {}: check {branch} out to merge it there.",
            files.join(", ")
        )));
    }
    let message = format!("Merge branch '{from}' into {branch}");
    let merged = git::run_with_input(
        repo,
        &["commit-tree", &tree, "-p", &old, "-p", &theirs, "-F", "-"],
        &message,
    )?
    .trim()
    .to_string();
    git::run(
        repo,
        &["update-ref", "-m", "wtf: merge", &reference, &merged, &old],
    )?;
    Ok(true)
}

/// Whether `rev`'s history holds `commit`.
pub fn has_commit(repo: &str, rev: &str, commit: &str) -> bool {
    git::run_answer(
        repo,
        &["merge-base", "--is-ancestor", commit, rev],
        None,
        &[],
    )
    .is_ok_and(|(yes, _)| yes)
}

/// Whether any of `commits` is a merge, which cherry-pick takes with `-m 1`.
pub fn has_merges(repo: &str, commits: &[String]) -> bool {
    let mut args = vec!["rev-list", "--no-walk", "--min-parents=2"];
    args.extend(commits.iter().map(String::as_str));
    git::run(repo, &args).is_ok_and(|out| !out.trim().is_empty())
}

/// Whether a cherry-pick in the worktree at `path` stopped and waits: on a
/// conflict, or for a commit it couldn't make.
pub fn picking(path: &str) -> bool {
    git::run(path, &["rev-parse", "--git-path", "CHERRY_PICK_HEAD"])
        .is_ok_and(|found| Path::new(path).join(found.trim()).exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_repo::TestRepo;
    use std::fs;

    /// A test repository whose commits are named by their file and text.
    struct Repo(TestRepo);

    impl std::ops::Deref for Repo {
        type Target = TestRepo;
        fn deref(&self) -> &TestRepo {
            &self.0
        }
    }

    impl Repo {
        fn new() -> Self {
            Repo(TestRepo::new("main"))
        }
        fn commit(&self, file: &str, text: &str) -> String {
            fs::write(self.join(file), text).unwrap();
            self.git(&["add", file]);
            self.git(&["commit", "--quiet", "-m", &format!("{file}: {text}")]);
            self.git(&["rev-parse", "HEAD"])
        }
    }

    #[test]
    fn picks_onto_a_branch_without_checking_it_out() {
        let repo = Repo::new();
        repo.commit("a.txt", "one\n");
        repo.git(&["branch", "release"]);
        let b = repo.commit("b.txt", "two\n");
        let c = repo.commit("c.txt", "three\n");
        let picks = vec![b.clone(), c.clone()];
        assert_eq!(
            pick_forecast(repo.path(), "release", &picks).unwrap(),
            Forecast::Clean { empty: 0 }
        );
        let head = repo.git(&["rev-parse", "HEAD"]);
        assert_eq!(
            pick_onto_branch(repo.path(), "release", &picks).unwrap(),
            Forecast::Clean { empty: 0 }
        );
        // The worktree and its branch stay as they were.
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
        let log = repo.git(&["log", "--format=%s", "release"]);
        assert_eq!(log, "c.txt: three\nb.txt: two\na.txt: one");
        assert_eq!(repo.git(&["log", "-1", "--format=%an", "release"]), "T");
        // Picked again, they change nothing: already there.
        let again = pick_forecast(repo.path(), "release", &picks).unwrap();
        assert_eq!(again.hint(2), "already there");
    }

    #[test]
    fn a_conflict_changes_nothing_and_names_the_files() {
        let repo = Repo::new();
        repo.commit("a.txt", "one\n");
        repo.git(&["checkout", "--quiet", "-b", "release"]);
        let release = repo.commit("a.txt", "release\n");
        repo.git(&["checkout", "--quiet", "main"]);
        let b = repo.commit("b.txt", "two\n");
        let fix = repo.commit("a.txt", "fix\n");
        let forecast = pick_onto_branch(repo.path(), "release", &[b, fix]).unwrap();
        assert_eq!(
            forecast,
            Forecast::Conflicts {
                step: 1,
                files: vec!["a.txt".into()]
            }
        );
        assert_eq!(forecast.hint(2), "1 conflict");
        assert_eq!(repo.git(&["rev-parse", "release"]), release);
    }

    #[test]
    fn knows_a_stopped_pick_and_where_commits_are() {
        let repo = Repo::new();
        let base = repo.commit("a.txt", "one\n");
        repo.git(&["checkout", "--quiet", "-b", "side"]);
        let side = repo.commit("a.txt", "side\n");
        repo.git(&["checkout", "--quiet", "main"]);
        repo.commit("a.txt", "main\n");
        assert!(has_commit(repo.path(), "main", &base));
        assert!(!has_commit(repo.path(), "main", &side));
        assert!(!picking(repo.path()));
        assert!(git::run(repo.path(), &["cherry-pick", &side]).is_err());
        assert!(picking(repo.path()));
        assert!(!has_merges(repo.path(), &[side]));
    }

    #[test]
    fn merges_into_a_branch_without_checking_it_out() {
        let repo = Repo::new();
        repo.commit("a.txt", "one\n");
        repo.git(&["branch", "release"]);
        let b = repo.commit("b.txt", "two\n");
        let head = repo.git(&["rev-parse", "HEAD"]);
        assert!(merge_into_branch(repo.path(), "release", "main").unwrap());
        // The worktree and its branch stay as they were.
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
        let parents = repo.git(&["log", "-1", "--format=%P", "release"]);
        assert_eq!(parents.split(' ').nth(1), Some(b.as_str()));
        assert_eq!(
            repo.git(&["log", "-1", "--format=%s", "release"]),
            "Merge branch 'main' into release"
        );
        // Merged again, there is nothing to do.
        assert!(!merge_into_branch(repo.path(), "release", "main").unwrap());
    }

    #[test]
    fn a_merge_with_conflicts_changes_nothing_and_names_the_files() {
        let repo = Repo::new();
        repo.commit("a.txt", "one\n");
        repo.git(&["checkout", "--quiet", "-b", "release"]);
        let release = repo.commit("a.txt", "release\n");
        repo.git(&["checkout", "--quiet", "main"]);
        repo.commit("a.txt", "fix\n");
        let error = merge_into_branch(repo.path(), "release", "main").unwrap_err();
        assert!(error.to_string().contains("a.txt"), "{error}");
        assert_eq!(repo.git(&["rev-parse", "release"]), release);
    }
}
