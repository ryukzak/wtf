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
    submodules(path)
        .into_iter()
        .map(|submodule| (submodule.path, submodule.state))
        .collect()
}

/// A submodule of a worktree, as its menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Its path in the worktree.
    pub path: String,
    pub state: SubmoduleSync,
    /// The commit checked out in it; the one recorded when it is not
    /// checked out.
    pub commit: String,
    /// What `git describe` calls the commit checked out: a tag, a branch.
    pub name: Option<String>,
    /// The commit the worktree's index records for it.
    pub recorded: Option<String>,
}

/// The submodules of the worktree at `path`, in `.gitmodules` order, with
/// what each has checked out and what is recorded for it. None, without
/// running git, in a worktree without `.gitmodules`.
pub fn submodules(path: &str) -> Vec<Submodule> {
    if !Path::new(path).join(".gitmodules").exists() {
        return Vec::new();
    }
    let quiet = |args: &[&str]| crate::console::as_refresh(|| git::run(path, args));
    let status = quiet(&["submodule", "status"]).unwrap_or_default();
    // Gitlinks in the index: `160000 <commit> <stage>\t<path>`.
    let index = quiet(&["ls-files", "--stage"]).unwrap_or_default();
    let recorded: Vec<(&str, &str)> = index
        .lines()
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            let mut meta = meta.split(' ');
            (meta.next()? == GITLINK_MODE).then_some(())?;
            Some((path, meta.next()?))
        })
        .collect();
    status
        .lines()
        .filter_map(parse_status)
        .map(|mut submodule| {
            submodule.recorded = recorded
                .iter()
                .find(|(at, _)| *at == submodule.path)
                .map(|(_, commit)| commit.to_string());
            submodule
        })
        .collect()
}

/// The mode git gives a submodule's entry in a tree or the index.
const GITLINK_MODE: &str = "160000";

/// A line of `git submodule status`, with its path and state.
#[cfg(test)]
fn parse_status_line(line: &str) -> Option<(String, SubmoduleSync)> {
    parse_status(line).map(|submodule| (submodule.path, submodule.state))
}

/// A line of `git submodule status`: a mark, the commit, the path and,
/// after it, a name in brackets.
fn parse_status(line: &str) -> Option<Submodule> {
    let mut chars = line.chars();
    let state = match chars.next()? {
        ' ' => SubmoduleSync::Current,
        '-' => SubmoduleSync::Missing,
        '+' => SubmoduleSync::Moved,
        'U' => SubmoduleSync::Conflict,
        _ => return None,
    };
    let rest = chars.as_str();
    let (commit, rest) = rest.split_once(' ')?;
    // A path may hold spaces; the name after it is in brackets.
    let (path, name) = match rest.rfind(" (") {
        Some(at) if rest.ends_with(')') => (&rest[..at], Some(&rest[at + 2..rest.len() - 1])),
        _ => (rest, None),
    };
    Some(Submodule {
        path: path.to_string(),
        state,
        commit: commit.to_string(),
        name: name.map(str::to_string),
        recorded: None,
    })
}

/// Moves every submodule, and theirs, to the tip of the branch it follows
/// on its remote, and stages the new pointers: `git submodule update
/// --init --recursive --remote`, then `git add` of each.
pub fn update_submodules_to_tips(path: &str) -> Result<(), crate::CoreError> {
    git::remote(
        path,
        &["submodule", "update", "--init", "--recursive", "--remote"],
    )?;
    let paths: Vec<String> = submodules(path).into_iter().map(|s| s.path).collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut args = vec!["add", "--"];
    args.extend(paths.iter().map(String::as_str));
    git::run(path, &args).map(|_| ())
}

/// Copies each submodule's url from `.gitmodules` into the repository's
/// config, and theirs: `git submodule sync --recursive`.
pub fn sync_submodule_urls(path: &str) -> Result<(), crate::CoreError> {
    git::run(path, &["submodule", "sync", "--recursive"]).map(|_| ())
}

/// Fetches every branch and tag of the submodule at `submodule`, then
/// checks it out at the commit recorded.
pub fn fetch_submodule(path: &str, submodule: &str) -> Result<(), crate::CoreError> {
    let dir = Path::new(path).join(submodule);
    if dir.join(".git").exists() {
        git::remote(&dir.to_string_lossy(), &["fetch", "--all", "--tags"])?;
    }
    update_submodules(path, &[submodule.to_string()])
}

/// Records the commit checked out in the submodule at `submodule` as the
/// one the worktree's next commit has: `git add` of it.
pub fn record_submodule(path: &str, submodule: &str) -> Result<(), crate::CoreError> {
    git::run(path, &["add", "--", submodule]).map(|_| ())
}

/// Which submodule an update failed on, from what git said, and whether
/// it was because its remote does not have the commit recorded.
pub fn submodule_failure(error: &str) -> Option<(String, bool)> {
    let path = error
        .split("submodule path '")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())?;
    let missing = error.contains("not our ref")
        || error.contains("did not contain")
        || error.contains("upload-pack: not our ref");
    Some((path.to_string(), missing))
}

/// Initializes and checks out the submodules at `only`, or every one with
/// none given, and theirs, at the commits the worktree at `path` records:
/// `git submodule update --init --recursive`. Git asks no password, as
/// with every fetch; as it may clone whole repositories, it has no time
/// limit.
pub fn update_submodules(path: &str, only: &[String]) -> Result<(), crate::CoreError> {
    let mut args = vec!["submodule", "update", "--init", "--recursive"];
    if !only.is_empty() {
        args.push("--");
        args.extend(only.iter().map(String::as_str));
    }
    git::remote_within(path, &args, None)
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

/// What `git worktree remove --force` would lose in the worktree at
/// `path`, where and what, or `None` when it holds no submodules: git removes
/// one with submodules only when forced. Its changes, and in each
/// submodule, whose repository goes with it, its changes, its commits on no
/// remote and its stashes.
pub fn force_removal_losses(path: &str) -> Option<Vec<(String, String)>> {
    if !Path::new(path).join(".gitmodules").exists() {
        return None;
    }
    let quiet = |args: &[&str]| crate::console::as_refresh(|| git::run(path, args));
    let mut losses = Vec::new();
    match quiet(&["status", "--porcelain", "--ignore-submodules=all"]) {
        Ok(changes) => {
            let count = changes.lines().filter(|line| !line.is_empty()).count();
            if count > 0 {
                losses.push((
                    "This worktree".to_string(),
                    plural(count, "uncommitted change"),
                ));
            }
        }
        Err(_) => losses.push((
            "This worktree".to_string(),
            "changes that could not be read".to_string(),
        )),
    }
    let count = "| grep -c . || true";
    let script = format!(
        "printf '%s\\t%s\\t%s\\t%s\\n' \"$displaypath\" \
         \"$(git status --porcelain --ignore-submodules=all {count})\" \
         \"$(git log --branches --not --remotes --oneline {count})\" \
         \"$(git stash list {count})\""
    );
    match quiet(&["submodule", "foreach", "--quiet", "--recursive", &script]) {
        Ok(text) => losses.extend(text.lines().filter_map(submodule_losses)),
        Err(_) => losses.push((
            "Submodules".to_string(),
            "work that could not be read".to_string(),
        )),
    }
    Some(losses)
}

/// What a submodule would lose, from its line of `force_removal_losses`'s
/// script: its path, then counts of changes, commits on no remote and
/// stashes.
fn submodule_losses(line: &str) -> Option<(String, String)> {
    let mut fields = line.split('\t');
    let path = fields.next()?;
    let mut count = || {
        fields
            .next()
            .and_then(|n| n.trim().parse::<usize>().ok())
            .unwrap_or(0)
    };
    let (changes, commits, stashes) = (count(), count(), count());
    let mut what = Vec::new();
    if changes > 0 {
        what.push(plural(changes, "uncommitted change"));
    }
    if commits > 0 {
        what.push(format!("{} on no remote", plural(commits, "commit")));
    }
    if stashes > 0 {
        what.push(plural(stashes, "stash"));
    }
    (!what.is_empty()).then(|| (path.to_string(), what.join(", ")))
}

fn plural(count: usize, what: &str) -> String {
    match (count, what.ends_with('h')) {
        (1, _) => format!("1 {what}"),
        (_, true) => format!("{count} {what}es"),
        _ => format!("{count} {what}s"),
    }
}

/// Whether the worktree at `path` holds submodules and `--force` removes
/// it losing nothing.
pub fn force_removal_safe(path: &str) -> bool {
    force_removal_losses(path).is_some_and(|losses| losses.is_empty())
}

#[cfg(test)]
mod loss_tests {
    use super::*;

    #[test]
    fn says_what_a_submodule_would_lose() {
        assert_eq!(
            submodule_losses("box/sof-test\t10\t0\t0"),
            Some((
                "box/sof-test".to_string(),
                "10 uncommitted changes".to_string()
            ))
        );
        assert_eq!(
            submodule_losses("lib\t0\t2\t1"),
            Some((
                "lib".to_string(),
                "2 commits on no remote, 1 stash".to_string()
            ))
        );
        assert_eq!(
            submodule_losses("lib\t0\t0\t3"),
            Some(("lib".to_string(), "3 stashes".to_string()))
        );
        assert_eq!(submodule_losses("lib\t0\t0\t0"), None);
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;
    use crate::test_repo::{TestRepo, git_in};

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
        let full = parse_status("+13a5071 box/sof-test (3.0.0-ballot-44-g13a5071)").unwrap();
        assert_eq!(full.commit, "13a5071");
        assert_eq!(full.name.as_deref(), Some("3.0.0-ballot-44-g13a5071"));
    }

    #[test]
    fn names_the_submodule_an_update_failed_on() {
        let error = "fatal: remote error: upload-pack: not our ref 7969489\n\
            fatal: Fetched in submodule path 'box/sof-test', but it did not contain 7969489. \
            Direct fetching of that commit failed.";
        assert_eq!(
            submodule_failure(error),
            Some(("box/sof-test".to_string(), true))
        );
        assert_eq!(
            submodule_failure("fatal: clone of 'x' into submodule path 'lib' failed"),
            Some(("lib".to_string(), false))
        );
        assert_eq!(submodule_failure("fatal: something else"), None);
    }

    #[test]
    fn updates_and_reports_a_submodule() {
        let (inner_repo, outer_repo) = (TestRepo::new("main"), TestRepo::new("main"));
        let inner = Path::new(inner_repo.path()).to_path_buf();
        let outer = Path::new(outer_repo.path()).to_path_buf();
        let elsewhere = tempfile::tempdir().unwrap();
        let git = |dir: &Path, args: &[&str]| {
            git_in(dir, args, &[]);
        };
        for dir in [&inner, &outer] {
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
        let listed = submodules(&path);
        assert_eq!(listed[0].recorded.as_deref().map(str::len), Some(40));
        assert_ne!(
            listed[0].recorded.as_deref(),
            Some(listed[0].commit.as_str())
        );
        update_submodules(&path, &["lib".to_string()]).unwrap();
        assert!(!lib.join("b.txt").exists());
        let listed = submodules(&path);
        assert_eq!(
            listed[0].recorded.as_deref(),
            Some(listed[0].commit.as_str())
        );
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
        let wt = elsewhere.path().join("wt");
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
    }
}
