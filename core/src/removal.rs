//! Removing a worktree, which for a big one takes a while, and how far it
//! has got.

use std::path::{Path, PathBuf};

use crate::{CoreError, git};

/// Removes the worktree at `path`, forced as asked, then deletes `branch`
/// when given: a merged one as git checks it, else with its commits. The
/// branch stays when the worktree cannot go.
pub fn remove_worktree(
    repo: &str,
    path: &str,
    force: bool,
    branch: Option<(&str, bool)>,
) -> Result<(), CoreError> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(path);
    git::run(repo, &args)?;
    if let Some((name, merged)) = branch {
        delete_branch(repo, name, merged)?;
    }
    Ok(())
}

/// Deletes a branch: a merged one only once it is checked to be, else with
/// its commits. git checks a merged one against its upstream or `HEAD`; one
/// it refuses goes still when the main branch or a channel holds it, which
/// is how the prune dialog called it merged, without leaving `HEAD`.
pub fn delete_branch(repo: &str, name: &str, merged: bool) -> Result<(), CoreError> {
    if !merged {
        return git::run(repo, &["branch", "-D", name]).map(|_| ());
    }
    match git::run(repo, &["branch", "-d", name]) {
        Ok(_) => Ok(()),
        Err(error) => match crate::workflow::merged_into_a_channel(repo, name) {
            Ok(true) => git::run(repo, &["branch", "-D", name]).map(|_| ()),
            _ => Err(error),
        },
    }
}

/// Drops a stash, by its name as `stash@{2}`.
pub fn drop_stash(repo: &str, stash: &str) -> Result<(), CoreError> {
    git::run(repo, &["stash", "drop", stash]).map(|_| ())
}

/// How deep a folder is split into parts to watch go: deep enough that
/// no one part, as `node_modules` would be, holds most of it.
const DEPTH: usize = 3;

/// A folder counted before it is removed: its parts a few levels down,
/// each with how many files and folders it holds, so how much is gone can
/// be told by which parts are, without counting again.
#[derive(Debug, Default)]
pub struct Census {
    parts: Vec<(PathBuf, u64)>,
    total: u64,
}

impl Census {
    /// Counts what is under `path`, links not followed.
    pub fn of(path: &str) -> Self {
        let mut census = Census::default();
        census.walk(Path::new(path), 1);
        census.total = census.parts.iter().map(|(_, count)| count).sum();
        census
    }

    fn walk(&mut self, dir: &Path, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            match (folder, depth < DEPTH) {
                (true, true) => {
                    // The folder itself goes last, once emptied.
                    self.parts.push((path.clone(), 1));
                    self.walk(&path, depth + 1);
                }
                (true, false) => self.parts.push((path.clone(), 1 + count(&path))),
                (false, _) => self.parts.push((path, 1)),
            }
        }
    }

    /// How much of the folder is gone, from 0 to 1.
    pub fn gone(&self) -> f32 {
        if self.total == 0 {
            return 0.;
        }
        let gone: u64 = self
            .parts
            .iter()
            .filter(|(path, _)| std::fs::symlink_metadata(path).is_err())
            .map(|(_, count)| count)
            .sum();
        gone as f32 / self.total as f32
    }
}

/// How many files and folders are under `dir`.
fn count(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(
            |entry| match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                true => 1 + count(&entry.path()),
                false => 1,
            },
        )
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_repo::TestRepo;

    #[test]
    fn a_branch_merged_into_a_channel_alone_goes_as_merged() {
        // The fix is on the remote's release branch; master, checked out,
        // lacks it, so `git branch -d` alone refuses it.
        let repo = TestRepo::new("master");
        let path = repo.path();
        repo.git(&["commit", "-q", "--allow-empty", "-m", "base"]);
        repo.git(&["switch", "-q", "-c", "fix"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "fix"]);
        repo.git(&["branch", "v2410"]);
        repo.git(&["switch", "-q", "-c", "unmerged"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "work"]);
        repo.git(&["switch", "-q", "master"]);
        repo.git(&["remote", "add", "origin", path]);
        repo.git(&["fetch", "-q", "origin"]);
        repo.git(&["branch", "-q", "-D", "v2410"]);

        assert!(delete_branch(path, "fix", true).is_err(), "no channel yet");
        crate::add_channel(path, "v[0-9][0-9][0-9][0-9]").unwrap();
        delete_branch(path, "fix", true).unwrap();
        assert!(delete_branch(path, "unmerged", true).is_err(), "work kept");
        let left = repo.git(&["branch", "--format=%(refname:short)"]);
        assert_eq!(left.lines().collect::<Vec<_>>(), ["master", "unmerged"]);
    }

    #[test]
    fn tells_how_much_of_a_folder_is_gone() {
        let base = std::env::temp_dir().join(format!("wtf-census-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let deep = base.join("a/b/c/d");
        std::fs::create_dir_all(&deep).unwrap();
        for k in 0..6 {
            std::fs::write(deep.join(format!("{k}")), "").unwrap();
        }
        std::fs::write(base.join("top"), "").unwrap();
        let census = Census::of(&base.to_string_lossy());
        // top, a, a/b, a/b/c with its d and six files.
        assert_eq!(census.total, 11);
        assert_eq!(census.gone(), 0.);
        std::fs::remove_dir_all(base.join("a/b/c")).unwrap();
        assert!((census.gone() - 8. / 11.).abs() < 1e-6);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(census.gone(), 1.);
    }
}
