//! Files marked viewed in review, as GitHub's pull requests mark them.
//!
//! A mark is a step of one file, from the content it had to the content it
//! came to, by their blob ids. A diff of the file shows as viewed when its
//! own step was marked, or a chain of marked steps leads from its first
//! content to its last: so whatever range of commits is selected, the mark
//! holds while the file reads as it did, and drops once it changes again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::{ChangedFile, CoreError};

/// The marked steps of each file, by its path.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Viewed {
    steps: HashMap<String, HashSet<(String, String)>>,
}

/// What a changed file's mark is kept by: its path, and its contents before
/// and after, by blob id. A side read from a worktree's files has git's null
/// id: its id is worked out from the file on disk.
pub fn viewed_key(file: &ChangedFile) -> (String, String, String) {
    let new = match (&file.worktree, &file.new_path, file.submodule) {
        (Some(root), Some(path), false) => fs::read(Path::new(root).join(path))
            .ok()
            .and_then(|data| {
                gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, &data).ok()
            })
            .map_or_else(|| file.new_id.clone(), |id| id.to_string()),
        _ => file.new_id.clone(),
    };
    (file.path().to_string(), file.old_id.clone(), new)
}

impl Viewed {
    /// Whether the step of `path` from `old` to `new` is viewed: marked
    /// itself, or reached by marked steps.
    pub fn is_viewed(&self, path: &str, old: &str, new: &str) -> bool {
        self.steps
            .get(path)
            .is_some_and(|steps| reachable(steps, old).contains(new))
    }

    /// Marks the step viewed.
    pub fn mark(&mut self, path: &str, old: &str, new: &str) {
        self.steps
            .entry(path.to_string())
            .or_default()
            .insert((old.to_string(), new.to_string()));
    }

    /// Unmarks the step: every marked step on a way from `old` to `new`
    /// goes, so it no longer shows as viewed.
    pub fn unmark(&mut self, path: &str, old: &str, new: &str) {
        let Some(steps) = self.steps.get_mut(path) else {
            return;
        };
        let from_old = reachable(steps, old);
        let reversed: HashSet<(String, String)> =
            steps.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
        let to_new = reachable(&reversed, new);
        steps.retain(|(a, b)| !(from_old.contains(a) && to_new.contains(b)));
        if steps.is_empty() {
            self.steps.remove(path);
        }
    }

    /// The marks kept for the repository at `repo`.
    pub fn load(repo: &str) -> Self {
        read_all().remove(repo).unwrap_or_default()
    }

    pub fn save(&self, repo: &str) -> Result<(), CoreError> {
        let mut all = read_all();
        match self.steps.is_empty() {
            true => all.remove(repo),
            false => all.insert(repo.to_string(), self.clone()),
        };
        let raw: HashMap<&String, HashMap<&String, Vec<[&String; 2]>>> = all
            .iter()
            .map(|(repo, viewed)| {
                let files = viewed
                    .steps
                    .iter()
                    .map(|(path, steps)| (path, steps.iter().map(|(a, b)| [a, b]).collect()))
                    .collect();
                (repo, files)
            })
            .collect();
        let path = file();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(CoreError::new)?;
        }
        let json = serde_json::to_string(&raw).map_err(CoreError::new)?;
        fs::write(path, json).map_err(CoreError::new)
    }
}

/// The contents reached from `from` by marked steps, `from` among them.
fn reachable(steps: &HashSet<(String, String)>, from: &str) -> HashSet<String> {
    let mut seen = HashSet::from([from.to_string()]);
    let mut next = vec![from.to_string()];
    while let Some(at) = next.pop() {
        for (a, b) in steps {
            if *a == at && seen.insert(b.clone()) {
                next.push(b.clone());
            }
        }
    }
    seen
}

fn file() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join("Library/Application Support/wtf/viewed.json")
}

fn read_all() -> HashMap<String, Viewed> {
    let raw: HashMap<String, HashMap<String, Vec<[String; 2]>>> = fs::read_to_string(file())
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    raw.into_iter()
        .map(|(repo, files)| {
            let steps = files
                .into_iter()
                .map(|(path, steps)| (path, steps.into_iter().map(|[a, b]| (a, b)).collect()))
                .collect();
            (repo, Viewed { steps })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_holds_over_any_range_until_the_file_changes() {
        // Commits 1–3 change a once, and b; commit 4 changes b again.
        let mut viewed = Viewed::default();
        viewed.mark("a", "a0", "a1");
        viewed.mark("b", "b0", "b3");
        // Commits 1–4: a reads as viewed, b has changed since.
        assert!(viewed.is_viewed("a", "a0", "a1"));
        assert!(!viewed.is_viewed("b", "b0", "b4"));
        // Commit 1 alone, the one that changed a.
        assert!(viewed.is_viewed("a", "a0", "a1"));
        assert!(!viewed.is_viewed("c", "c0", "c1"));
    }

    #[test]
    fn marks_follow_the_selected_range_in_a_repository() {
        use crate::Revision;
        use crate::test_repo::TestRepo;
        let repo = TestRepo::new("main");
        let commit = |file: &str, text: &str| {
            std::fs::write(repo.join(file), text).unwrap();
            repo.git(&["add", "."]);
            repo.git(&["commit", "-qm", file]);
            repo.git(&["rev-parse", "HEAD"]).trim().to_string()
        };
        let root = commit("base", "base\n");
        let first = commit("a", "a\n");
        commit("b", "b\n");
        let third = commit("c", "c\n");
        let fourth = commit("b", "b changed\n");
        let files = |base: &str, tip: &str| {
            crate::changed_files(repo.path(), Some(base), &Revision::Commit(tip.to_string()))
                .unwrap()
                .iter()
                .map(viewed_key)
                .collect::<Vec<_>>()
        };
        let mut viewed = Viewed::default();
        for (path, old, new) in files(&root, &third) {
            viewed.mark(&path, &old, &new);
        }
        let shown = |viewed: &Viewed, base: &str, tip: &str| {
            files(base, tip)
                .into_iter()
                .map(|(path, old, new)| (viewed.is_viewed(&path, &old, &new), path))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(&viewed, &root, &fourth),
            [(true, "a".into()), (false, "b".into()), (true, "c".into())]
        );
        assert_eq!(shown(&viewed, &root, &first), [(true, "a".to_string())]);
        // Uncommitted, a file is known by what is on disk.
        std::fs::write(repo.join("c"), "c edited\n").unwrap();
        let worktree = Revision::Worktree(repo.path().to_string());
        let edited = crate::changed_files(repo.path(), Some(&fourth), &worktree).unwrap();
        let (path, old, new) = viewed_key(&edited[0]);
        assert!(!viewed.is_viewed(&path, &old, &new));
        viewed.mark(&path, &old, &new);
        let again = crate::changed_files(repo.path(), Some(&fourth), &worktree).unwrap();
        let (path, old, new) = viewed_key(&again[0]);
        assert!(viewed.is_viewed(&path, &old, &new));
    }

    #[test]
    fn steps_viewed_one_by_one_cover_them_together() {
        let mut viewed = Viewed::default();
        viewed.mark("a", "a0", "a1");
        viewed.mark("a", "a1", "a2");
        assert!(viewed.is_viewed("a", "a0", "a2"));
        assert!(!viewed.is_viewed("a", "a1", "a0"));
        // Unmarked together, neither step stays.
        viewed.unmark("a", "a0", "a2");
        assert!(!viewed.is_viewed("a", "a0", "a1"));
        assert!(!viewed.is_viewed("a", "a1", "a2"));
        assert_eq!(viewed, Viewed::default());
    }

    #[test]
    fn unmarking_keeps_steps_off_the_way() {
        let mut viewed = Viewed::default();
        viewed.mark("a", "a0", "a1");
        viewed.mark("a", "a1", "a2");
        viewed.mark("a", "x", "y");
        viewed.unmark("a", "a1", "a2");
        assert!(viewed.is_viewed("a", "a0", "a1"));
        assert!(viewed.is_viewed("a", "x", "y"));
        assert!(!viewed.is_viewed("a", "a0", "a2"));
    }
}
