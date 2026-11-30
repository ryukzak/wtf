//! Submodules: a change to one is its pointer moving from one commit to
//! another. Shown as text a diff can show: the commits it gained, those it
//! lost, and changes left inside.

use std::path::Path;

use crate::git;

/// How many commits either way a pointer change lists.
const MAX_COMMITS: usize = 100;

/// The text a side of a submodule's change reads as: where its pointer is,
/// and the commits only that side has. `dir` is the submodule's checkout,
/// where its commits are looked up; `id` its commit, `None` when not there;
/// `other` the other side's commit. With `dirty`, the checkout is the
/// worktree's and its own changes are said too.
pub fn side_text(
    dir: &Path,
    path: &str,
    id: Option<&str>,
    other: Option<&str>,
    dirty: bool,
) -> String {
    let Some(id) = id else {
        return String::new();
    };
    let dir = dir.to_string_lossy();
    let quiet = |args: &[&str]| crate::console::as_refresh(|| git::run(&dir, args)).ok();
    let name = quiet(&["describe", "--tags", "--always", id])
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && !id.starts_with(name.as_str()));
    let short: String = id.chars().take(7).collect();
    let mut text = format!("Submodule {path}\n");
    text.push_str(&match name {
        Some(name) => format!("at {short} ({name})\n"),
        None => format!("at {short}\n"),
    });
    if let Some(other) = other.filter(|other| *other != id) {
        let range = format!("{other}..{id}");
        let count = format!("--max-count={MAX_COMMITS}");
        match quiet(&["log", "--format=%h %s", &count, &range]) {
            Some(log) => {
                for line in log.lines() {
                    text.push_str(&format!("  {line}\n"));
                }
            }
            None => text.push_str(
                "  (its commits are not in the submodule's repository: fetch there to see them)\n",
            ),
        }
    }
    if dirty {
        text.push_str("\n⊙ uncommitted changes inside\n");
    }
    text
}

/// The commit a worktree's submodule has checked out, and whether it has
/// changes of its own; `None` when it is not checked out.
pub fn checkout(dir: &Path) -> Option<(String, bool)> {
    let dir = dir.to_string_lossy();
    let head = crate::console::as_refresh(|| git::run(&dir, &["rev-parse", "HEAD"])).ok()?;
    let status = crate::console::as_refresh(|| {
        git::run(
            &dir,
            &["status", "--porcelain", "--ignore-submodules=dirty"],
        )
    })
    .unwrap_or_default();
    Some((head.trim().to_string(), !status.trim().is_empty()))
}

/// The submodules' paths in `.gitmodules` text.
pub fn paths(gitmodules: &str) -> Vec<String> {
    gitmodules
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "path").then(|| value.trim().to_string())
        })
        .collect()
}

/// Whether a submodule is checked out as the worktree's commit records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleSync {
    /// Checked out at the recorded commit.
    Current,
    /// Not initialized or not checked out yet.
    Missing,
    /// Checked out at another commit than the recorded one.
    Moved,
    /// Merge conflicts in it.
    Conflict,
}

/// The submodules of the worktree at `path`, by their paths, each with
/// whether it matches what the worktree records. None, without running git,
/// in a worktree without `.gitmodules`.
pub fn submodule_states(path: &str) -> Vec<(String, SubmoduleSync)> {
    if !Path::new(path).join(".gitmodules").exists() {
        return Vec::new();
    }
    let status =
        crate::console::as_refresh(|| git::run(path, &["submodule", "status"])).unwrap_or_default();
    status.lines().filter_map(parse_status_line).collect()
}

/// A line of `git submodule status`: a mark, the commit, the path and,
/// after it, a name in brackets.
fn parse_status_line(line: &str) -> Option<(String, SubmoduleSync)> {
    let mut chars = line.chars();
    let state = match chars.next()? {
        ' ' => SubmoduleSync::Current,
        '-' => SubmoduleSync::Missing,
        '+' => SubmoduleSync::Moved,
        'U' => SubmoduleSync::Conflict,
        _ => return None,
    };
    let rest = chars.as_str();
    let (_, rest) = rest.split_once(' ')?;
    // A path may hold spaces; the name after it is in brackets.
    let path = match rest.rfind(" (") {
        Some(at) if rest.ends_with(')') => &rest[..at],
        _ => rest,
    };
    Some((path.to_string(), state))
}

/// Initializes and checks out the submodules at `only`, or every one with
/// none given, and theirs, at the commits the worktree at `path` records:
/// `git submodule update --init --recursive`. Git asks no password, as
/// with every fetch.
pub fn update_submodules(path: &str, only: &[String]) -> Result<(), crate::CoreError> {
    let mut args = vec!["submodule", "update", "--init", "--recursive"];
    if !only.is_empty() {
        args.push("--");
        args.extend(only.iter().map(String::as_str));
    }
    git::remote(path, &args)
}

/// Whether the repository at `dir` has nothing that deleting it would
/// lose: no changes, no commits on no remote, no stash. Else why not.
pub fn keeps_nothing(dir: &str) -> Result<(), String> {
    let quiet = |args: &[&str]| crate::console::as_refresh(|| git::run(dir, args));
    let changes = quiet(&["status", "--porcelain", "--ignore-submodules=none"])
        .map_err(|error| error.to_string())?;
    if !changes.trim().is_empty() {
        return Err("it has uncommitted changes".to_string());
    }
    let commits = quiet(&[
        "log",
        "--oneline",
        "--branches",
        "HEAD",
        "--not",
        "--remotes",
    ])
    .map_err(|error| error.to_string())?;
    if !commits.trim().is_empty() {
        return Err("it has commits on no remote".to_string());
    }
    let stashes = quiet(&["stash", "list"]).map_err(|error| error.to_string())?;
    if !stashes.trim().is_empty() {
        return Err("it has stashes".to_string());
    }
    Ok(())
}

/// What a repository folder git does not track is, under its commit in the
/// diff: left of a submodule, or a repository of its own; and what Discard
/// and Stage do with it.
pub fn untracked_note(dir: &Path) -> String {
    // A submodule's checkout keeps its repository in the worktree's own
    // git folder, and points there.
    let pointer = std::fs::read_to_string(dir.join(".git")).unwrap_or_default();
    let left = pointer.starts_with("gitdir:") && pointer.contains("/modules/");
    let what = match left {
        true => "Not tracked: left from a submodule a commit removed.",
        false => "Not tracked: a repository of its own in this folder.",
    };
    format!(
        "\n{what}\nDiscard deletes the folder, when nothing in it is only here.\n\
         Stage adds it as a submodule.\n"
    )
}

/// Whether the worktree at `path` holds submodules, which `git worktree
/// remove` refuses without `--force`, and `--force` loses nothing: no
/// changes in it or in them, no commits of theirs on no remote, no stash.
pub fn force_removal_safe(path: &str) -> bool {
    if !Path::new(path).join(".gitmodules").exists() {
        return false;
    }
    let quiet = |args: &[&str]| crate::console::as_refresh(|| git::run(path, args));
    let changes = quiet(&["status", "--porcelain", "--ignore-submodules=none"]);
    if !changes.is_ok_and(|changes| changes.trim().is_empty()) {
        return false;
    }
    // Their own repositories go with the worktree's: what only they have
    // would be lost.
    let only_here = "git log --branches --not --remotes --oneline; git stash list";
    let kept = quiet(&["submodule", "foreach", "--quiet", "--recursive", only_here]);
    kept.is_ok_and(|kept| kept.trim().is_empty())
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn reads_each_submodules_state() {
        let line = |text| parse_status_line(text);
        assert_eq!(
            line(" 1234abc lib/a (v1.0)"),
            Some(("lib/a".into(), SubmoduleSync::Current))
        );
        assert_eq!(
            line("-1234abc lib/my b"),
            Some(("lib/my b".into(), SubmoduleSync::Missing))
        );
        assert_eq!(
            line("+1234abc c (heads/main)"),
            Some(("c".into(), SubmoduleSync::Moved))
        );
        assert_eq!(
            line("U1234abc d"),
            Some(("d".into(), SubmoduleSync::Conflict))
        );
        assert_eq!(line(""), None);
    }

    #[test]
    fn updates_and_reports_a_submodule() {
        let base = std::env::temp_dir().join(format!("wtf-submodules-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let (inner, outer) = (base.join("inner"), base.join("outer"));
        let git = |dir: &Path, args: &[&str]| {
            git::run(&dir.to_string_lossy(), args).unwrap();
        };
        for dir in [&inner, &outer] {
            std::fs::create_dir_all(dir).unwrap();
            git(dir, &["init", "-q", "-b", "main"]);
            git(dir, &["config", "user.name", "T"]);
            git(dir, &["config", "user.email", "t@example.com"]);
            git(dir, &["config", "protocol.file.allow", "always"]);
        }
        std::fs::write(inner.join("a.txt"), "a\n").unwrap();
        git(&inner, &["add", "a.txt"]);
        git(&inner, &["commit", "-q", "-m", "a"]);
        let url = inner.to_string_lossy().to_string();
        git(
            &outer,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &url,
                "lib",
            ],
        );
        git(&outer, &["commit", "-q", "-m", "lib"]);
        let path = outer.to_string_lossy().to_string();
        let lib = outer.join("lib");
        assert_eq!(
            submodule_states(&path),
            vec![("lib".to_string(), SubmoduleSync::Current)]
        );
        // Moved inside, it goes back to the commit recorded.
        std::fs::write(lib.join("b.txt"), "b\n").unwrap();
        git(&lib, &["add", "b.txt"]);
        git(&lib, &["commit", "-q", "-m", "b"]);
        assert_eq!(
            submodule_states(&path),
            vec![("lib".to_string(), SubmoduleSync::Moved)]
        );
        update_submodules(&path, &["lib".to_string()]).unwrap();
        assert!(!lib.join("b.txt").exists());
        // Taken out, it is checked out again.
        git(&outer, &["submodule", "deinit", "-q", "-f", "lib"]);
        assert_eq!(
            submodule_states(&path),
            vec![("lib".to_string(), SubmoduleSync::Missing)]
        );
        update_submodules(&path, &[]).unwrap();
        assert_eq!(
            submodule_states(&path),
            vec![("lib".to_string(), SubmoduleSync::Current)]
        );
        assert!(lib.join("a.txt").exists());

        // A worktree of it with the submodule checked out goes with --force
        // only while nothing in it would be lost.
        let wt = base.join("wt");
        let wt_path = wt.to_string_lossy().to_string();
        git(&outer, &["worktree", "add", "-q", &wt_path, "-b", "feat"]);
        git(
            &wt,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "update",
                "-q",
                "--init",
            ],
        );
        assert!(!force_removal_safe(&inner.to_string_lossy()));
        assert!(force_removal_safe(&wt_path));
        // A commit only the submodule has, on a branch of its own.
        let sub = wt.join("lib");
        git(&sub, &["config", "user.name", "T"]);
        git(&sub, &["config", "user.email", "t@example.com"]);
        git(&sub, &["checkout", "-q", "-b", "side"]);
        git(&sub, &["commit", "-q", "--allow-empty", "-m", "side"]);
        git(&sub, &["checkout", "-q", "--detach", "HEAD~1"]);
        assert!(!force_removal_safe(&wt_path));
        git(&sub, &["branch", "-q", "-D", "side"]);
        assert!(force_removal_safe(&wt_path));
        std::fs::write(wt.join("lib/new.txt"), "new\n").unwrap();
        assert!(!force_removal_safe(&wt_path));
        assert!(submodule_states(&inner.to_string_lossy()).is_empty());

        // A repository cloned into the worktree, which git does not track:
        // one entry, a repository, with what it is said under it.
        git(&outer, &["clone", "-q", &url, "vendor"]);
        let listed = crate::changed_files(
            &path,
            Some("HEAD"),
            &crate::Revision::Worktree(path.clone()),
        )
        .unwrap();
        let vendor: Vec<_> = listed
            .iter()
            .filter(|file| file.path().starts_with("vendor"))
            .collect();
        assert_eq!(vendor.len(), 1);
        assert!(vendor[0].untracked_repository());
        let (_, text) = git::read_blobs(&path, vendor[0]).unwrap();
        assert!(String::from_utf8_lossy(&text).contains("a repository of its own"));
        // With a commit only it has, Discard leaves it; without, it goes.
        let inside = outer.join("vendor");
        git(&inside, &["config", "user.name", "T"]);
        git(&inside, &["config", "user.email", "t@example.com"]);
        git(
            &inside,
            &["commit", "-q", "--allow-empty", "-m", "only here"],
        );
        let error = crate::discard(&path, &[vendor[0].clone()]).unwrap_err();
        assert!(
            error.to_string().contains("commits on no remote"),
            "{error}"
        );
        assert!(inside.exists());
        git(&inside, &["reset", "-q", "--hard", "HEAD~1"]);
        crate::discard(&path, &[vendor[0].clone()]).unwrap();
        assert!(!inside.exists());
        std::fs::remove_dir_all(&base).ok();
    }
}
