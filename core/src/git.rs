use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gix::ObjectId;

use crate::{ChangedFile, Commit, CoreError, Revision, WorktreeStatus, console, patch};

/// Fields split by 0x1f, records ended by 0x1e; read by [`parse_log`].
pub const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%ct%x1f%an%x1f%ae%x1f%s%x1f%b%x1e";

const NULL_ID: &str = "0000000000000000000000000000000000000000";

/// Caps commit lists that reach back to the root commit.
const MAX_COMMITS: &str = "--max-count=1000";

/// How long a command that talks to a remote may take: a connection gone
/// dead, as after sleep, would hang it, and its ssh, forever.
const REMOTE_LIMIT: Duration = Duration::from_secs(5 * 60);

fn open(repo_path: &str) -> Result<gix::Repository, CoreError> {
    gix::open(repo_path).map_err(CoreError::new)
}

/// Runs git in `dir` and records it in the console log.
pub fn run<S: AsRef<OsStr>>(dir: &str, args: &[S]) -> Result<String, CoreError> {
    run_with_env(dir, args, None, &[])
}

/// A fingerprint of a repository's git state, read from the files git
/// writes: every worktree's HEAD and index, the refs, packed refs, the
/// stash, fetches and operations under way. It changes with a commit, a
/// checkout, staging, a fetch or a new worktree, but not with an edit to
/// a file in a worktree; it starts no process and takes no time.
pub fn state_stamp(repo_path: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let Some(common) = common_dir(Path::new(repo_path)).and_then(|dir| dir.canonicalize().ok())
    else {
        return 0;
    };
    let mut dirs = vec![common.clone()];
    if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
        let mut worktrees: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        worktrees.sort();
        dirs.extend(worktrees);
    }
    let stamp = |path: &Path, hasher: &mut std::collections::hash_map::DefaultHasher| {
        let meta = fs::symlink_metadata(path).ok();
        path.hash(hasher);
        meta.as_ref().map(|meta| meta.len()).hash(hasher);
        meta.and_then(|meta| meta.modified().ok()).hash(hasher);
    };
    for dir in &dirs {
        for name in [
            "HEAD",
            "index",
            "ORIG_HEAD",
            "FETCH_HEAD",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "logs/HEAD",
            "gitdir",
        ] {
            stamp(&dir.join(name), &mut hasher);
        }
    }
    for name in ["packed-refs", "config", "worktrees"] {
        stamp(&common.join(name), &mut hasher);
    }
    // Loose refs: a folder's time changes as refs come and go in it, a
    // file's as its ref moves.
    let mut stack = vec![common.join("refs")];
    while let Some(dir) = stack.pop() {
        stamp(&dir, &mut hasher);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(entry.path()),
                _ => stamp(&entry.path(), &mut hasher),
            }
        }
    }
    hasher.finish()
}

/// The folders to watch for a repository's changes: the `.git` its
/// worktrees share, which holds the main worktree's state, and every
/// worktree's folder, the main one first. Read from files, as git keeps
/// them, without running git.
pub fn watched_folders(repo_path: &str) -> Vec<PathBuf> {
    let Some(common) = common_dir(Path::new(repo_path)).and_then(|dir| dir.canonicalize().ok())
    else {
        return vec![PathBuf::from(repo_path)];
    };
    let mut folders = Vec::new();
    // A bare repository has no main worktree.
    if common.file_name() == Some(OsStr::new(".git"))
        && let Some(main) = common.parent()
    {
        folders.push(main.to_path_buf());
    } else {
        folders.push(common.clone());
    }
    if let Ok(entries) = fs::read_dir(common.join("worktrees")) {
        let mut linked: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| fs::read_to_string(entry.path().join("gitdir")).ok())
            .filter_map(|gitdir| Path::new(gitdir.trim()).parent().map(Path::to_path_buf))
            .filter(|folder| folder.is_dir())
            .filter_map(|folder| folder.canonicalize().ok())
            .filter(|folder| !folders.iter().any(|watched| folder.starts_with(watched)))
            .collect();
        linked.sort();
        folders.extend(linked);
    }
    // The shared `.git` sits in the main worktree, watched with it, unless
    // the repository is bare.
    if !folders.iter().any(|folder| common.starts_with(folder)) {
        folders.push(common);
    }
    folders
}

/// The folder a repository's worktrees share, from the `.git` of `dir`: the
/// folder itself, or a worktree's `gitdir:` file and its `commondir`.
fn common_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let git_dir = dir.join(text.strip_prefix("gitdir:")?.trim());
    match fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => Some(git_dir.join(common.trim())),
        Err(_) => Some(git_dir),
    }
}

/// Whether git ignores `name` in the worktree at `root`; a folder's name
/// ends in `/`. Asked of every path the file watcher reports, it is not
/// logged: its "no" is an exit of 1, not a failure.
pub fn is_ignored(root: &Path, name: &OsStr) -> bool {
    use std::process::Stdio;
    // Exit 0: ignored; 1: not; anything else: not, so the change counts.
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-q", "--"])
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A fingerprint of a repository's work under way: each worktree's HEAD,
/// its changed files, and when they were last written. It changes with an
/// edit, a commit or a checkout in any worktree. Run often for tabs not
/// shown, it is not logged and takes no locks an agent's git could meet.
pub fn activity(repo_path: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let quiet = |dir: &str, args: &[&str]| {
        Command::new("git")
            .arg("--no-optional-locks")
            .args(args)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let listed = quiet(repo_path, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    listed.hash(&mut hasher);
    for path in listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
    {
        // Edits inside submodules are left out: each would cost a git of
        // its own, every few seconds. A submodule moved to another commit
        // still shows.
        let args = [
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--ignore-submodules=dirty",
        ];
        let Some(status) = quiet(path, &args) else {
            continue;
        };
        status.hash(&mut hasher);
        // An edit to a file already changed leaves the status as it was:
        // its time of writing tells.
        for entry in status.split('\0').filter(|entry| entry.len() > 3) {
            let written = fs::metadata(Path::new(path).join(&entry[3..]))
                .and_then(|meta| meta.modified())
                .ok();
            written.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Fetches every remote, dropping remote branches deleted there when
/// `prune`. Git asks no password: with no terminal to answer it, a fetch
/// that needs one fails rather than waits.
pub fn fetch(repo: &str, prune: bool) -> Result<(), CoreError> {
    let prune = if prune { "--prune" } else { "--no-prune" };
    remote(repo, &["fetch", "--all", "--quiet", prune])
}

/// An object's raw bytes, such as `HEAD:src/main.rs`, recorded like [`run`].
pub fn show(dir: &str, object: &str) -> Result<Vec<u8>, CoreError> {
    run_bytes(dir, &["show", object], None, &[], None)
}

/// Runs a git command that talks to a remote, such as `pull --rebase`, in
/// `path`. Git asks no password, and is stopped past [`REMOTE_LIMIT`].
pub fn remote(path: &str, args: &[&str]) -> Result<(), CoreError> {
    remote_within(path, args, Some(REMOTE_LIMIT))
}

/// Runs a git command that talks to a remote, as [`remote`] does, for no
/// longer than `limit`, or as long as it takes with `None`.
pub(crate) fn remote_within(
    path: &str,
    args: &[&str],
    limit: Option<Duration>,
) -> Result<(), CoreError> {
    let env = [("GIT_TERMINAL_PROMPT", "0")];
    run_limited(path, args, None, &env, limit).map(|_| ())
}

/// Pushes the branch checked out in `path` with `options`, to `to` or else
/// where it tracks. A branch never pushed goes to `to`, else the remote git
/// config names for it, else `origin`, and tracks it from then on.
pub fn push(path: &str, to: Option<&str>, options: &[&str]) -> Result<(), CoreError> {
    let mut args = vec!["push"];
    args.extend(options);
    let branch = run(path, &["symbolic-ref", "--short", "HEAD"])?;
    let branch = branch.trim();
    let upstream = run(path, &["rev-parse", "--abbrev-ref", "@{upstream}"]).ok();
    let tracked = upstream
        .as_deref()
        .and_then(|upstream| upstream.trim().split_once('/'))
        .map(|(remote, name)| (remote.to_string(), name.to_string()));
    // A branch tracking one of another name, as one made from main tracks
    // main, goes to its own name and tracks that from then on: what it is
    // called is where it is pushed.
    let (tracked, renamed) = match tracked {
        Some((remote, name)) if name == branch => (Some(remote), None),
        Some((remote, _)) => (None, Some(remote)),
        None => (None, None),
    };
    match (to, &tracked) {
        (None, Some(_)) => return remote(path, &args),
        (Some(to), Some(tracked)) if to == tracked => return remote(path, &args),
        // A tracked branch sent elsewhere goes as it is, tracking unchanged.
        (Some(to), Some(_)) => {
            args.extend([to, "HEAD"]);
            return remote(path, &args);
        }
        _ => {}
    }
    let configured = |key: String| {
        run(path, &["config", "--get", &key])
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let to = to
        .map(str::to_string)
        .or(renamed)
        .or_else(|| configured(format!("branch.{branch}.pushRemote")))
        .or_else(|| configured("remote.pushDefault".to_string()))
        .unwrap_or_else(|| "origin".to_string());
    args.extend(["-u", to.as_str(), branch]);
    remote(path, &args)
}

/// Runs git with `input` on its standard input, recorded like [`run`].
pub(crate) fn run_with_input(dir: &str, args: &[&str], input: &str) -> Result<String, CoreError> {
    run_with_env(dir, args, Some(input), &[])
}

/// Whether `args` read git config: `config` with a `--get…` option.
fn reads_config<S: AsRef<OsStr>>(args: &[S]) -> bool {
    let mut words = args.iter().map(|arg| arg.as_ref().to_string_lossy());
    words.next().is_some_and(|word| word == "config") && words.any(|word| word.starts_with("--get"))
}

/// Starts git in `dir` with `input`, if any, on stdin and extra
/// environment variables, and waits for it, for no longer than `limit`
/// when one is given: its shell line, when it started and what it did.
fn spawn_git<S: AsRef<OsStr>>(
    dir: &str,
    args: &[S],
    input: Option<&str>,
    env: &[(&str, &str)],
    limit: Option<Duration>,
) -> (String, Instant, std::io::Result<std::process::Output>) {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let started = Instant::now();
    let line = console::shell_line("git", args);
    let id = console::started(dir, &line);
    // File names are paths, never patterns: `a*` names that one file.
    let mut command = Command::new("git");
    command
        .args(args)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .envs(env.iter().copied())
        .current_dir(dir)
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // In a group of its own, so what it starts, as ssh, goes with it.
    if limit.is_some() {
        command.process_group(0);
    }
    let output = command.spawn().and_then(|mut child| {
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
            stdin.write_all(input.as_bytes())?;
        }
        match limit {
            Some(limit) => wait_within(child, limit),
            None => child.wait_with_output(),
        }
    });
    console::finished(id);
    (line, started, output)
}

/// Waits for `child`, started in a group of its own, as `wait_with_output`
/// does, but for no longer than `limit`: then it and all it started are
/// killed.
fn wait_within(
    mut child: std::process::Child,
    limit: Duration,
) -> std::io::Result<std::process::Output> {
    // Read as it runs, so a full pipe never holds it up.
    fn read_all(
        pipe: Option<impl std::io::Read + Send + 'static>,
    ) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut out).ok();
            }
            out
        })
    }
    let (stdout, stderr) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            // SAFETY: kill only sends a signal, to the group the child leads.
            unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
            child.wait()?;
            let minutes = limit.as_secs().div_ceil(60);
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("No answer in {minutes} min, so it was stopped"),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Runs a git command that answers yes, exiting with 0, or no, with 1,
/// such as `merge-base --is-ancestor` or `merge-tree`: either is logged
/// as done, with what it printed; anything else is an error.
pub(crate) fn run_answer<S: AsRef<OsStr>>(
    dir: &str,
    args: &[S],
    input: Option<&str>,
    env: &[(&str, &str)],
) -> Result<(bool, String), CoreError> {
    let (line, started, output) = spawn_git(dir, args, input, env, None);
    let output = output.map_err(|error| {
        console::record(dir, line.clone(), false, started, error.to_string());
        CoreError::new(error)
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    match output.status.code() {
        Some(code @ (0 | 1)) => {
            console::record(dir, line, true, started, String::new());
            Ok((code == 0, stdout))
        }
        _ => {
            let mut error = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if error.is_empty() {
                error = format!("{line} failed with {}", output.status);
            }
            console::record(dir, line, false, started, error.clone());
            Err(CoreError::new(error))
        }
    }
}

pub(crate) fn run_with_env<S: AsRef<OsStr>>(
    dir: &str,
    args: &[S],
    input: Option<&str>,
    env: &[(&str, &str)],
) -> Result<String, CoreError> {
    run_limited(dir, args, input, env, None)
}

/// Runs git as [`run_with_env`] does, for no longer than `limit` if given.
fn run_limited<S: AsRef<OsStr>>(
    dir: &str,
    args: &[S],
    input: Option<&str>,
    env: &[(&str, &str)],
    limit: Option<Duration>,
) -> Result<String, CoreError> {
    run_bytes(dir, args, input, env, limit).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// Runs git as [`run_with_env`] does, and gives what it printed as it is.
fn run_bytes<S: AsRef<OsStr>>(
    dir: &str,
    args: &[S],
    input: Option<&str>,
    env: &[(&str, &str)],
    limit: Option<Duration>,
) -> Result<Vec<u8>, CoreError> {
    let (line, started, output) = spawn_git(dir, args, input, env, limit);
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            console::record(dir, line, false, started, error.to_string());
            return Err(CoreError::new(error));
        }
    };
    if !output.status.success() {
        // What it printed to both: a hook's checks often go to stdout.
        let mut error = [&output.stdout, &output.stderr]
            .iter()
            .map(|out| String::from_utf8_lossy(out).trim().to_string())
            .filter(|out| !out.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        // `git config --get…` exits with 1 and says nothing when the key
        // isn't set: an answer, not a failure, so the log shows it as one.
        // Callers still get an error, which is how they learn it's unset.
        let unset = error.is_empty() && output.status.code() == Some(1) && reads_config(args);
        if error.is_empty() {
            error = format!("{line} failed with {}", output.status);
        }
        console::record(
            dir,
            line,
            unset,
            started,
            match unset {
                true => String::new(),
                false => error.clone(),
            },
        );
        return Err(CoreError::new(error));
    }
    console::record(dir, line, true, started, String::new());
    Ok(output.stdout)
}

/// A worktree's changes: staged ones go from HEAD to the index, unstaged
/// ones from the index to the files on disk, untracked files included.
pub fn worktree_status(path: &str) -> Result<WorktreeStatus, CoreError> {
    let staged = run(
        path,
        &["diff", "--cached", "--raw", "-z", "--no-abbrev", "-M"],
    )?;
    let unstaged = worktree_diff(path, &["diff", "--raw", "-z", "--no-abbrev", "-M"])?;
    let (unstaged, inside) = changed_inside(path, unstaged);
    Ok(WorktreeStatus {
        staged: submodules_first(parse_raw(&staged, None)),
        unstaged,
        inside,
        picking: crate::pick::picking(path),
    })
}

/// Takes out the submodules changed only inside, whose checkout is still
/// at the commit the other side has: their paths go apart.
fn changed_inside(worktree: &str, files: Vec<ChangedFile>) -> (Vec<ChangedFile>, Vec<String>) {
    let (inside, files): (Vec<ChangedFile>, Vec<ChangedFile>) =
        files.into_iter().partition(|file| {
            file.submodule
                && file.new_path.is_some()
                && crate::submodule::checkout(&Path::new(worktree).join(file.path()))
                    .is_some_and(|(head, _)| head == file.old_id)
        });
    let paths = inside.iter().map(|file| file.path().to_string()).collect();
    (submodules_first(files), paths)
}

/// Submodules before files, each in the order they came.
fn submodules_first(mut files: Vec<ChangedFile>) -> Vec<ChangedFile> {
    files.sort_by_key(|file| !file.submodule);
    files
}

/// Runs a `git diff --raw` of a worktree's files, its untracked ones
/// counted, so a file moved on disk is a rename rather than a deleted one
/// and a new one. Untracked files go into a copy of the index as
/// `git add -N` puts them; the index itself is left alone.
fn worktree_diff(worktree: &str, args: &[&str]) -> Result<Vec<ChangedFile>, CoreError> {
    let untracked = untracked_files(worktree)?;
    let index = run(
        worktree,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    let index = PathBuf::from(index.trim());
    let copy = std::env::temp_dir().join(format!(
        "wtf-index-{}-{}",
        std::process::id(),
        TEMP_INDEX.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if untracked.is_empty() || fs::copy(&index, &copy).is_err() {
        let mut files = parse_raw(&run(worktree, args)?, Some(worktree));
        files.extend(untracked);
        return Ok(files);
    }
    let diff = (|| {
        let copy = copy.to_string_lossy();
        let env = [("GIT_INDEX_FILE", copy.as_ref())];
        let paths: String = untracked
            .iter()
            .map(|file| format!("{}\0", file.path()))
            .collect();
        // In a sparse checkout, files outside its cone are refused unless
        // asked for.
        run_with_env(
            worktree,
            &[
                "add",
                "-N",
                "--sparse",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            Some(&paths),
            &env,
        )?;
        run_with_env(worktree, args, None, &env)
    })();
    fs::remove_file(&copy).ok();
    // Renames of untracked files are a nicety: without them, the changes
    // still show, as they would with no untracked files.
    let Ok(diff) = diff else {
        let mut files = parse_raw(&run(worktree, args)?, Some(worktree));
        files.extend(untracked);
        return Ok(files);
    };
    // Untracked files still new come as they always do; the others are
    // renames' new names.
    let new: HashSet<&str> = untracked.iter().map(ChangedFile::path).collect();
    let mut files: Vec<ChangedFile> = parse_raw(&diff, Some(worktree))
        .into_iter()
        .filter(|file| !(file.status == "A" && new.contains(file.path())))
        .collect();
    let renamed: HashSet<&str> = files
        .iter()
        .filter_map(|file| file.new_path.as_deref())
        .collect();
    let new: Vec<ChangedFile> = untracked
        .into_iter()
        .filter(|file| !renamed.contains(file.path()))
        .collect();
    files.extend(new);
    Ok(files)
}

/// Numbers the copies of the index [`worktree_diff`] makes at once.
static TEMP_INDEX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Stages files; all of them when `files` is empty. A file renamed on
/// disk is staged by both its names, the old one going as the new comes.
pub fn stage(path: &str, files: &[String]) -> Result<(), CoreError> {
    let mut args = vec!["add".to_string(), "-A".into(), "--".into()];
    args.extend(files.iter().cloned());
    run(path, &args).map(drop)
}

/// Unstages files; all of them when `files` is empty.
pub fn unstage(path: &str, files: &[String]) -> Result<(), CoreError> {
    let mut args = vec!["reset".to_string(), "-q".into(), "--".into()];
    args.extend(files.iter().cloned());
    run(path, &args).map(drop)
}

/// Stages, or with `unstage` unstages, only some lines of a file: removed
/// lines by their old numbers and added ones by their new numbers.
pub fn stage_lines(
    repo_path: &str,
    worktree: &str,
    file: &ChangedFile,
    removed: &HashSet<u32>,
    added: &HashSet<u32>,
    unstage: bool,
) -> Result<(), CoreError> {
    if file.submodule {
        return Err(CoreError::new("A submodule is staged whole, not by lines"));
    }
    let (old, new) = read_blobs(repo_path, file)?;
    let (old, new) = (String::from_utf8_lossy(&old), String::from_utf8_lossy(&new));
    let path = file.path();
    // A new file needs an entry in the index before lines can go into it.
    let untracked = file.worktree.is_some() && file.status == "A" && file.old_id == NULL_ID;
    if untracked && !unstage {
        run(worktree, &["add", "-N", "--sparse", "--", path])?;
    }
    // Unstaging takes the index back toward HEAD, so the patch runs reversed.
    let patch = match unstage {
        false => patch::partial(path, &old, &new, removed, added),
        true => patch::partial(path, &new, &old, added, removed),
    };
    match patch {
        Some(patch) => run_with_input(worktree, &["apply", "--cached", "-"], &patch).map(drop),
        None => Ok(()),
    }
}

/// Throws away a worktree's unstaged changes to files: tracked ones go back
/// to what is staged, new ones are deleted, as `git add -N` left them too.
pub fn discard(path: &str, files: &[ChangedFile]) -> Result<(), CoreError> {
    for file in files {
        let name = file.path();
        let untracked = file.status == "A" && file.old_id == NULL_ID;
        if file.untracked_repository() {
            // A repository git does not track goes whole, but only with
            // nothing of its own in it to lose.
            let dir = Path::new(path).join(name);
            crate::submodule::keeps_nothing(&dir.to_string_lossy())
                .map_err(|why| CoreError::new(format!("{name} stays: {why}")))?;
            run(
                path,
                &["rm", "--cached", "-q", "--ignore-unmatch", "--", name],
            )?;
            run(path, &["clean", "-ffdx", "-q", "--", name])?;
        } else if file.submodule {
            // Back to the commit the index records for it.
            run(path, &["submodule", "update", "--init", "--", name])?;
        } else if file.status == "R"
            && let Some(old) = &file.old_path
        {
            // A file moved on disk goes back to its old name.
            run(path, &["restore", "--worktree", "--", old])?;
            run(path, &["clean", "-f", "-x", "-q", "--", name])?;
        } else if untracked {
            // An intent-to-add entry in the index would keep the file from
            // `git clean`, and so would an ignore rule once it is out: `-x`.
            run(
                path,
                &["rm", "--cached", "-q", "--ignore-unmatch", "--", name],
            )?;
            run(path, &["clean", "-f", "-x", "-q", "--", name])?;
        } else {
            run(path, &["restore", "--worktree", "--", name])?;
        }
    }
    Ok(())
}

/// Throws away some unstaged lines of a file: removed lines come back and
/// added ones go, by their numbers, as staging them would take them.
pub fn discard_lines(
    repo_path: &str,
    worktree: &str,
    file: &ChangedFile,
    removed: &HashSet<u32>,
    added: &HashSet<u32>,
) -> Result<(), CoreError> {
    if file.submodule {
        return Err(CoreError::new(
            "A submodule is discarded whole, not by lines",
        ));
    }
    let (old, new) = read_blobs(repo_path, file)?;
    let (old, new) = (String::from_utf8_lossy(&old), String::from_utf8_lossy(&new));
    let path = file.path();
    match patch::partial(path, &old, &new, removed, added) {
        Some(patch) => run_with_input(worktree, &["apply", "-R", "-"], &patch).map(drop),
        None => Ok(()),
    }
}

/// The stashes, newest first.
pub fn stashes(repo_path: &str) -> Result<Vec<crate::Stash>, CoreError> {
    let format = "--format=%gd%x1f%H%x1f%P%x1f%ct%x1f%gs";
    let list = run(repo_path, &["stash", "list", format])?;
    Ok(list
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\x1f').collect();
            let [name, id, parents, time, subject] = fields[..] else {
                return None;
            };
            let parents: Vec<&str> = parents.split(' ').collect();
            // "WIP on fix: 1a2b3c4 subject" or "On fix: message".
            let (branch, message) = subject
                .strip_prefix("WIP on ")
                .or_else(|| subject.strip_prefix("On "))
                .and_then(|rest| rest.split_once(": "))
                .map_or((None, subject), |(branch, message)| {
                    let branch = (branch != "(no branch)").then(|| branch.to_string());
                    (branch, message)
                });
            Some(crate::Stash {
                name: name.to_string(),
                id: id.to_string(),
                base: parents.first()?.to_string(),
                index: parents.get(1)?.to_string(),
                untracked: parents.get(2).map(|id| id.to_string()),
                message: message.to_string(),
                branch,
                time: time.parse().unwrap_or_default(),
            })
        })
        .collect())
}

/// What a stash holds: unstaged changes, then untracked files, then the
/// staged ones, which start at the returned index.
pub fn stash_files(
    repo_path: &str,
    stash: &crate::Stash,
) -> Result<(Vec<ChangedFile>, usize), CoreError> {
    let mut files = changed_files(
        repo_path,
        Some(&stash.index),
        &Revision::Commit(stash.id.clone()),
    )?;
    if let Some(untracked) = &stash.untracked {
        files.extend(changed_files(
            repo_path,
            None,
            &Revision::Commit(untracked.clone()),
        )?);
    }
    let split = files.len();
    files.extend(changed_files(
        repo_path,
        Some(&stash.base),
        &Revision::Commit(stash.index.clone()),
    )?);
    Ok((files, split))
}

/// Commits what is staged, with the message as typed; amending rewrites the
/// latest commit with them instead. `no_verify` skips the commit hooks.
pub fn commit(path: &str, message: &str, amend: bool, no_verify: bool) -> Result<(), CoreError> {
    let mut args = match amend {
        true => vec!["commit", "--amend", "--allow-empty"],
        false => vec!["commit"],
    };
    if no_verify {
        args.push("--no-verify");
    }
    args.extend(["-F", "-"]);
    run_with_input(path, &args, message).map(drop)
}

/// Checks a branch out in a worktree, or with `detach` a commit on no
/// branch. A remote branch's name alone makes a local branch tracking it.
pub fn switch(path: &str, to: &str, detach: bool) -> Result<(), CoreError> {
    match detach {
        true => run(path, &["switch", "--detach", to]),
        false => run(path, &["switch", to]),
    }
    .map(drop)
}

/// The full message of a worktree's latest commit.
pub fn head_message(path: &str) -> Result<String, CoreError> {
    Ok(run(path, &["log", "-1", "--format=%B"])?
        .trim_end()
        .to_string())
}

/// Rewrites the message of a commit in a worktree's history, copying the
/// commits after it; staged changes stay out of them.
pub fn reword(path: &str, commit: &str, message: &str) -> Result<(), CoreError> {
    let head = run(path, &["rev-parse", "HEAD"])?.trim().to_string();
    let base = run(path, &["merge-base", commit, &head])?;
    if base.trim() != commit {
        return Err(CoreError::new(
            "The commit is not in this worktree's history",
        ));
    }
    let range = format!("{commit}..{head}");
    if !run(path, &["rev-list", "--merges", &range])?
        .trim()
        .is_empty()
    {
        return Err(CoreError::new(
            "Merges follow this commit; reword it with an interactive rebase",
        ));
    }
    // Only messages change, so each commit keeps its tree and the index and
    // files stay as they are; later commits are copied onto the new one.
    let parents = run(path, &["rev-parse", &format!("{commit}^@")])?;
    let parents: Vec<&str> = parents.lines().collect();
    let mut rewritten = copy_commit(path, commit, &parents, message)?;
    for later in run(path, &["rev-list", "--reverse", &range])?.lines() {
        let message = run(path, &["show", "-s", "--format=%B", later])?;
        rewritten = copy_commit(path, later, &[&rewritten], message.trim_end())?;
    }
    // A branch moves; a detached HEAD moves itself.
    let name = run(path, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    match name.trim() {
        "HEAD" => run(
            path,
            &["update-ref", "--no-deref", "HEAD", &rewritten, &head],
        )?,
        branch => run(
            path,
            &["update-ref", "-m", "wtf: reword", branch, &rewritten, &head],
        )?,
    };
    Ok(())
}

/// A copy of `commit` with its tree, author and date on other parents and
/// with another message.
fn copy_commit(
    path: &str,
    commit: &str,
    parents: &[&str],
    message: &str,
) -> Result<String, CoreError> {
    let tree = format!("{commit}^{{tree}}");
    copy_commit_as(path, commit, &tree, parents, message, None)
}

/// A copy of `commit`, its author, date and message, with `tree` on
/// `parents`: what cherry-pick makes of it.
pub(crate) fn copy_commit_onto(
    path: &str,
    commit: &str,
    tree: &str,
    parents: &[&str],
    committed: Option<&str>,
) -> Result<String, CoreError> {
    let message = run(path, &["show", "-s", "--format=%B", commit])?;
    copy_commit_as(path, commit, tree, parents, message.trim_end(), committed)
}

/// A commit of `tree` on `parents` with `message`, by `commit`'s author;
/// committed at `committed`, a date git reads, else now.
pub(crate) fn copy_commit_as(
    path: &str,
    commit: &str,
    tree: &str,
    parents: &[&str],
    message: &str,
    committed: Option<&str>,
) -> Result<String, CoreError> {
    let author = run(
        path,
        &["show", "-s", "--format=%an%n%ae%n%ad", "--date=raw", commit],
    )?;
    let author: Vec<&str> = author.lines().collect();
    let [name, email, date] = author[..] else {
        return Err(CoreError::new(format!(
            "Cannot read the author of {commit}"
        )));
    };
    let mut args = vec!["commit-tree", tree];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-F", "-"]);
    let mut env = vec![
        ("GIT_AUTHOR_NAME", name),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_AUTHOR_DATE", date),
    ];
    env.extend(committed.map(|date| ("GIT_COMMITTER_DATE", date)));
    Ok(run_with_env(path, &args, Some(message), &env)?
        .trim()
        .to_string())
}

pub fn empty_tree(repo_path: &str) -> Result<String, CoreError> {
    Ok(open(repo_path)?.empty_tree().id.to_string())
}

/// `base`, or the empty tree when there is none: what a diff from the
/// root starts at.
fn base_or_empty_tree(repo_path: &str, base: Option<&str>) -> Result<String, CoreError> {
    match base {
        Some(base) => Ok(base.to_string()),
        None => empty_tree(repo_path),
    }
}

/// The directory to run git in and the revision to name there.
fn locate<'a>(repo_path: &'a str, tip: &'a Revision) -> (&'a str, &'a str) {
    match tip {
        Revision::Commit(id) => (repo_path, id),
        Revision::Worktree(path) => (path, "HEAD"),
    }
}

/// Returns each commit with all its parents.
pub fn parse_log(raw: &str) -> Vec<(Commit, Vec<String>)> {
    raw.split('\x1e')
        .filter_map(|record| {
            let fields: Vec<&str> = record.trim_start_matches('\n').split('\x1f').collect();
            let [id, parents, time, author, email, summary, body] = fields[..] else {
                return None;
            };
            let parents: Vec<String> = parents.split_whitespace().map(str::to_string).collect();
            let commit = Commit {
                id: id.to_string(),
                short_id: id.chars().take(7).collect(),
                summary: summary.to_string(),
                body: body.trim().to_string(),
                author: author.to_string(),
                email: email.to_string(),
                time: time.parse().unwrap_or_default(),
                parent: parents.first().cloned(),
            };
            Some((commit, parents))
        })
        .collect()
}

/// Commits in `base..tip`, newest first; `None` reaches back to the root.
pub fn range_commits(
    repo_path: &str,
    base: Option<&str>,
    tip: &Revision,
) -> Result<Vec<Commit>, CoreError> {
    let (dir, rev) = locate(repo_path, tip);
    // A worktree with no commits yet has none to list.
    let unborn = || run(dir, &["rev-parse", "--verify", "-q", rev]).is_err();
    if matches!(tip, Revision::Worktree(_)) && unborn() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "log".to_string(),
        "--topo-order".into(),
        MAX_COMMITS.into(),
        LOG_FORMAT.into(),
        rev.into(),
    ];
    args.extend(base.map(|base| format!("^{base}")));
    Ok(parse_log(&run(dir, &args)?)
        .into_iter()
        .map(|(commit, _)| commit)
        .collect())
}

/// The files a range changes, with how much, as `git diff --stat` puts it.
pub fn diff_stat(repo_path: &str, base: Option<&str>, tip: &Revision) -> Result<String, CoreError> {
    let base = base_or_empty_tree(repo_path, base)?;
    let (dir, rev) = locate(repo_path, tip);
    run(dir, &["diff", "--stat=100", &base, rev])
}

/// The changes from `base` (`None` is the empty tree) to `tip`, with a line
/// of context.
pub fn diff_text(repo_path: &str, base: Option<&str>, tip: &Revision) -> Result<String, CoreError> {
    let base = base_or_empty_tree(repo_path, base)?;
    let (dir, rev) = locate(repo_path, tip);
    run(dir, &["diff", "-U1", "--no-color", &base, rev])
}

/// How many files changed from `base` (`None` is the empty tree) to `tip`,
/// and how many lines came and went; a worktree's new files are left out.
pub fn diff_totals(
    repo_path: &str,
    base: Option<&str>,
    tip: &Revision,
) -> Result<(usize, u64, u64), CoreError> {
    let base = base_or_empty_tree(repo_path, base)?;
    let (dir, rev) = locate(repo_path, tip);
    let mut args = vec!["diff", "--shortstat", base.as_str()];
    if let Revision::Commit(_) = tip {
        args.push(rev);
    }
    Ok(parse_shortstat(&run(dir, &args)?))
}

/// " 3 files changed, 10 insertions(+), 2 deletions(-)", in its parts.
fn parse_shortstat(text: &str) -> (usize, u64, u64) {
    let mut totals = (0, 0, 0);
    for part in text.trim().split(", ") {
        let mut words = part.split_whitespace();
        let (Some(number), Some(word)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(number) = number.parse::<u64>() else {
            continue;
        };
        match word {
            w if w.starts_with("file") => totals.0 = number as usize,
            w if w.starts_with("insertion") => totals.1 = number,
            w if w.starts_with("deletion") => totals.2 = number,
            _ => {}
        }
    }
    totals
}

/// Files changed from `base` (`None` is the empty tree) to `tip`. A worktree tip
/// includes its uncommitted and untracked files.
pub fn changed_files(
    repo_path: &str,
    base: Option<&str>,
    tip: &Revision,
) -> Result<Vec<ChangedFile>, CoreError> {
    let base = base_or_empty_tree(repo_path, base)?;
    let (dir, rev) = locate(repo_path, tip);
    let args = ["diff", "--raw", "-z", "--no-abbrev", "-M", &base];
    match tip {
        Revision::Worktree(path) => Ok(changed_inside(path, worktree_diff(path, &args)?).0),
        Revision::Commit(_) => Ok(submodules_first(parse_raw(
            &run(dir, &[&args[..], &[rev]].concat())?,
            None,
        ))),
    }
}

/// A worktree's untracked files as added ones, read from disk.
fn untracked_files(worktree: &str) -> Result<Vec<ChangedFile>, CoreError> {
    Ok(untracked(worktree)?
        .into_iter()
        .map(|path| {
            // A folder git lists, not its files, is a repository of its
            // own: it shows as one, as a submodule does.
            let repository = path.ends_with('/');
            ChangedFile {
                status: "A".to_string(),
                old_path: None,
                new_path: Some(path.trim_end_matches('/').to_string()),
                old_id: NULL_ID.to_string(),
                new_id: NULL_ID.to_string(),
                worktree: Some(worktree.to_string()),
                submodule: repository,
            }
        })
        .collect())
}

pub fn untracked(worktree: &str) -> Result<Vec<String>, CoreError> {
    let raw = run(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    Ok(raw
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

/// Parses `git diff --raw -z`: `:mode mode id id status\0path\0[path\0]`.
fn parse_raw(raw: &str, worktree: Option<&str>) -> Vec<ChangedFile> {
    let mut fields = raw.split('\0');
    let mut files = Vec::new();
    while let Some(meta) = fields.next().filter(|meta| !meta.is_empty()) {
        let meta: Vec<&str> = meta.split(' ').collect();
        let [_, _, old_id, new_id, status] = meta[..] else {
            break;
        };
        let first = fields.next().unwrap_or_default().to_string();
        let kind = &status[..1];
        let submodule = meta[0].trim_start_matches(':') == GITLINK || meta[1] == GITLINK;
        let (old_path, new_path) = match kind {
            "A" => (None, Some(first)),
            "D" => (Some(first), None),
            "R" | "C" => (Some(first), fields.next().map(str::to_string)),
            _ => (Some(first.clone()), Some(first)),
        };
        files.push(ChangedFile {
            status: kind.to_string(),
            old_path,
            new_path,
            old_id: old_id.to_string(),
            new_id: new_id.to_string(),
            worktree: worktree.map(str::to_string),
            submodule,
        });
    }
    files
}

pub fn read_blobs(repo_path: &str, file: &ChangedFile) -> Result<(Vec<u8>, Vec<u8>), CoreError> {
    if file.submodule {
        return Ok(submodule_blobs(repo_path, file));
    }
    let repo = open(repo_path)?;
    let old = read_blob(&repo, &file.old_id)?;
    // Git reports worktree files with a null id; their content is on disk.
    let new = match (&file.worktree, &file.new_path) {
        (Some(root), Some(path)) => fs::read(Path::new(root).join(path)).map_err(CoreError::new)?,
        _ => read_blob(&repo, &file.new_id)?,
    };
    Ok((old, new))
}

/// A submodule's change as two texts: each side's commit, and the commits
/// only it has. Its commits are looked up in the worktree's checkout of it,
/// or the repository's; the worktree's side is what is checked out there.
fn submodule_blobs(repo_path: &str, file: &ChangedFile) -> (Vec<u8>, Vec<u8>) {
    let path = file.path();
    let root = file.worktree.as_deref().unwrap_or(repo_path);
    let dir = Path::new(root).join(path);
    let id = |id: &str| (id != NULL_ID && !id.is_empty()).then(|| id.to_string());
    let old = file.old_path.as_ref().and_then(|_| id(&file.old_id));
    let (new, dirty) = match (&file.worktree, &file.new_path) {
        (Some(_), Some(_)) => match crate::submodule::checkout(&dir) {
            Some((head, dirty)) => (Some(head), dirty),
            None => (None, false),
        },
        (None, Some(_)) => (id(&file.new_id), false),
        (_, None) => (None, false),
    };
    let text = |this: Option<&String>, other: Option<&String>, dirty: bool| {
        crate::submodule::side_text(
            &dir,
            path,
            this.map(String::as_str),
            other.map(String::as_str),
            dirty,
        )
        .into_bytes()
    };
    let mut new_text = text(new.as_ref(), old.as_ref(), dirty);
    if file.untracked_repository() {
        new_text.extend_from_slice(crate::submodule::untracked_note(&dir).as_bytes());
    }
    (text(old.as_ref(), new.as_ref(), false), new_text)
}

/// A submodule in a snapshot, as text: where its pointer is at `revision`.
/// `None` for anything else.
pub fn snapshot_submodule(repo: &str, revision: &Revision, file: &str) -> Option<String> {
    let (dir, id, dirty) = match revision {
        Revision::Worktree(root) => {
            let dir = Path::new(root).join(file);
            if !dir.is_dir() {
                return None;
            }
            let (head, dirty) = crate::submodule::checkout(&dir)?;
            (dir, head, dirty)
        }
        Revision::Commit(commit) => {
            let entry =
                crate::console::as_refresh(|| run(repo, &["ls-tree", commit, "--", file])).ok()?;
            let mut fields = entry.split_whitespace();
            if fields.next()? != GITLINK {
                return None;
            }
            let id = fields.nth(1)?.to_string();
            (Path::new(repo).join(file), id, false)
        }
    };
    Some(crate::submodule::side_text(
        &dir,
        file,
        Some(&id),
        None,
        dirty,
    ))
}

/// The mode git gives a submodule's entry.
const GITLINK: &str = "160000";

/// Null ids (added or deleted side) and submodule commits read as empty.
fn read_blob(repo: &gix::Repository, id: &str) -> Result<Vec<u8>, CoreError> {
    let id = ObjectId::from_hex(id.as_bytes()).map_err(CoreError::new)?;
    if id.is_null() {
        return Ok(Vec::new());
    }
    let object = repo.try_find_object(id).map_err(CoreError::new)?;
    Ok(object
        .map(|object| object.detach().data)
        .unwrap_or_default())
}

#[cfg(test)]
mod shortstat_tests {
    #[test]
    fn shortstats_read_in_their_parts() {
        let read = super::parse_shortstat;
        assert_eq!(
            read(" 3 files changed, 10 insertions(+), 2 deletions(-)\n"),
            (3, 10, 2)
        );
        assert_eq!(read(" 1 file changed, 1 deletion(-)"), (1, 0, 1));
        assert_eq!(read(""), (0, 0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_repo::TestRepo;

    /// `sh -c script` in a group of its own, its output piped.
    fn grouped_sh(script: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        Command::new("sh")
            .args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[test]
    fn the_state_stamp_follows_git_but_not_edits() {
        use crate::test_repo::git_in;
        let repo = TestRepo::new("main");
        std::fs::write(repo.join("a"), "1").unwrap();
        repo.git(&["add", "a"]);
        repo.git(&["commit", "-qm", "a"]);
        let path = repo.path();
        let worktree = repo.join("wt");
        let wt = worktree.to_str().unwrap();
        let steps: [(&str, &dyn Fn()); 6] = [
            ("staging", &|| repo.git(&["add", "a"]).clear()),
            ("a commit", &|| repo.git(&["commit", "-qm", "b"]).clear()),
            ("a new branch", &|| repo.git(&["branch", "side"]).clear()),
            ("a new worktree", &|| {
                repo.git(&["worktree", "add", "-q", wt, "side"]).clear()
            }),
            ("staging in a worktree", &|| {
                std::fs::write(worktree.join("b"), "1").unwrap();
                git_in(&worktree, &["add", "b"], &[]).clear()
            }),
            ("a commit in a worktree", &|| {
                git_in(&worktree, &["commit", "-qm", "c"], &[]).clear()
            }),
        ];
        let mut last = state_stamp(path);
        std::fs::write(repo.join("a"), "2").unwrap();
        assert_eq!(state_stamp(path), last, "an edit changes the stamp");
        for (what, step) in steps {
            step();
            let now = state_stamp(path);
            assert_ne!(now, last, "{what} leaves the stamp as it was");
            last = now;
        }
        // From the worktree, the stamp is the repository's.
        assert_eq!(state_stamp(wt), last);
        // Watched: the main worktree, with its `.git` and the worktree
        // inside it; one elsewhere, besides.
        let main = Path::new(path).canonicalize().unwrap();
        assert_eq!(watched_folders(path), std::slice::from_ref(&main));
        let elsewhere = tempfile::tempdir().unwrap();
        let away = elsewhere.path().join("away");
        repo.git(&[
            "worktree",
            "add",
            "-q",
            away.to_str().unwrap(),
            "-b",
            "away",
        ]);
        let away = away.canonicalize().unwrap();
        assert_eq!(watched_folders(path), [main.clone(), away.clone()]);
        assert_eq!(watched_folders(wt), [main, away]);
    }

    #[test]
    fn a_command_past_its_limit_is_stopped_with_what_it_started() {
        let started = Instant::now();
        let child = grouped_sh("sleep 30 & wait");
        let error = wait_within(child, Duration::from_millis(200)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        let done = wait_within(grouped_sh("echo hi"), Duration::from_secs(5)).unwrap();
        assert!(done.status.success());
        assert_eq!(done.stdout, b"hi\n");
    }

    #[test]
    fn activity_changes_with_edits_and_commits() {
        let repo = TestRepo::new("main");
        let path = repo.path();
        let idle = activity(path);
        assert_eq!(activity(path), idle);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        let edited = activity(path);
        assert_ne!(edited, idle);
        assert_eq!(activity(path), edited);
        // Edited again, its status is the same: its time of writing is not.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(repo.join("a.txt"), "two").unwrap();
        let again = activity(path);
        assert_ne!(again, edited);
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "--quiet", "-m", "a"]);
        assert_ne!(activity(path), again);
    }

    #[test]
    fn an_unset_config_key_is_no_failure_in_the_log() {
        let repo = TestRepo::new("main");
        let path = repo.path();
        let key = "wtf.nothing-here";
        assert!(run(path, &["config", "--local", "--get-all", key]).is_err());
        // Something that does fail stays a failure.
        assert!(run(path, &["config", "--local", "--bogus-option"]).is_err());
        let log = console::log_since(0);
        let entry = |text: &str| {
            log.iter()
                .rev()
                .find(|e| e.dir == path && e.command.contains(text))
                .unwrap()
        };
        assert!(entry(key).ok);
        assert!(entry(key).output.is_empty());
        assert!(!entry("--bogus-option").ok);
    }

    #[test]
    fn a_failing_hook_says_what_it_printed_and_can_be_skipped() {
        let repo = TestRepo::new("main");
        let path = repo.path();
        let hook = repo.join(".git/hooks/pre-commit");
        std::fs::write(
            &hook,
            "#!/bin/sh\necho lint on stdout\necho failed on stderr >&2\nexit 1\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        repo.git(&["add", "a.txt"]);
        let CoreError::Failed { message } = commit(path, "A", false, false).unwrap_err();
        assert!(message.contains("lint on stdout"), "{message}");
        assert!(message.contains("failed on stderr"), "{message}");
        commit(path, "A", false, true).unwrap();
    }

    #[test]
    fn parses_modified_added_and_renamed() {
        let raw = concat!(
            ":100644 100644 aaa bbb M\0src/a.rs\0",
            ":000000 100644 000 ccc A\0new.rs\0",
            ":100644 100644 ddd eee R087\0old name.rs\0new name.rs\0",
        );
        let files = parse_raw(raw, None);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, "M");
        assert_eq!(files[0].old_path.as_deref(), Some("src/a.rs"));
        assert_eq!(files[1].old_path, None);
        assert_eq!(files[1].new_path.as_deref(), Some("new.rs"));
        assert_eq!(files[2].status, "R");
        assert_eq!(files[2].old_path.as_deref(), Some("old name.rs"));
        assert_eq!(files[2].new_path.as_deref(), Some("new name.rs"));
    }

    #[test]
    fn parses_log_records() {
        let raw = "aaaaaaaaa\x1fbbb ccc\x1f100\x1fAnn\x1fann@x.org\x1fMerge it\x1fWhy:\nbecause\n\x1e\nddd\x1f\x1f50\x1fBob\x1f\x1fRoot\x1f\x1e\n";
        let log = parse_log(raw);
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].0.short_id, "aaaaaaa");
        assert_eq!(log[0].0.parent.as_deref(), Some("bbb"));
        assert_eq!(log[0].1, vec!["bbb", "ccc"]);
        assert_eq!(log[0].0.body, "Why:\nbecause");
        assert_eq!(log[0].0.email, "ann@x.org");
        assert_eq!(log[1].0.parent, None);
        assert_eq!(log[1].0.body, "");
        assert_eq!(log[1].0.time, 50);
    }
}
