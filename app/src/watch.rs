//! Changes to a repository's files, as macOS reports them, so its tab looks
//! with git only after something changed rather than every few seconds.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::stream::FusedStream;
use futures::{FutureExt, StreamExt};
use gpui::BackgroundExecutor;
use notify::{EventKind, RecursiveMode, Watcher};

/// Watches a repository's folders and tells every listener when a file in
/// them changes.
pub struct Watch {
    listeners: Arc<Mutex<Vec<UnboundedSender<()>>>>,
    watcher: Option<notify::RecommendedWatcher>,
    folders: Vec<PathBuf>,
    /// The folders watched, for the watcher's thread.
    roots: Arc<Mutex<Vec<PathBuf>>>,
}

impl Watch {
    pub fn new() -> Self {
        let listeners: Arc<Mutex<Vec<UnboundedSender<()>>>> = Arc::default();
        let told = listeners.clone();
        let roots: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let mut ignored = Ignored {
            roots: roots.clone(),
            ..Ignored::default()
        };
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return;
            };
            if matches!(event.kind, EventKind::Access(_))
                || !event
                    .paths
                    .iter()
                    .any(|path| counts(path) && !ignored.covers(path))
            {
                return;
            }
            if let Ok(mut listeners) = told.lock() {
                listeners.retain(|listener| listener.unbounded_send(()).is_ok());
            }
        })
        .ok();
        Self {
            listeners,
            watcher,
            folders: Vec::new(),
            roots,
        }
    }

    /// Whether changes are reported: without, listeners look on a timer.
    pub fn working(&self) -> bool {
        self.watcher.is_some() && !self.folders.is_empty()
    }

    /// A new listener, told of each change from now on.
    pub fn listen(&self) -> UnboundedReceiver<()> {
        let (sender, receiver) = unbounded();
        if let Ok(mut listeners) = self.listeners.lock() {
            listeners.push(sender);
        }
        receiver
    }

    /// Watches `folders`, and no others; the same ones again change nothing.
    pub fn set_folders(&mut self, folders: Vec<PathBuf>) {
        if folders == self.folders {
            return;
        }
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        for gone in self
            .folders
            .iter()
            .filter(|folder| !folders.contains(folder))
        {
            watcher.unwatch(gone).ok();
        }
        let mut watched = Vec::new();
        for folder in &folders {
            if self.folders.contains(folder)
                || watcher.watch(folder, RecursiveMode::Recursive).is_ok()
            {
                watched.push(folder.clone());
            }
        }
        // The listeners hear of the change, to look with the new folders.
        if watched != self.folders
            && let Ok(mut listeners) = self.listeners.lock()
        {
            listeners.retain(|listener| listener.unbounded_send(()).is_ok());
        }
        if let Ok(mut roots) = self.roots.lock() {
            roots.clone_from(&watched);
        }
        self.folders = watched;
    }
}

/// Whether a change to `path` can change what a tab shows: git's object
/// store only grows, and a lock only comes before the file it locks.
fn counts(path: &Path) -> bool {
    let text = path.to_string_lossy();
    !(text.contains("/.git/objects/")
        || text.contains("/.git/lfs/")
        || (text.contains("/.git/modules/") && text.contains("/objects/"))
        || text.ends_with(".lock"))
}

/// What git ignores, asked of it once a folder or file and kept: builds and
/// tools write there all the time, and nothing a tab shows changes.
#[derive(Default)]
struct Ignored {
    /// The worktrees watched, each asked about what is in it.
    roots: Arc<Mutex<Vec<PathBuf>>>,
    known: std::collections::HashMap<PathBuf, bool>,
}

/// How many answers are kept before they are asked again.
const MAX_KNOWN: usize = 10_000;

impl Ignored {
    fn covers(&mut self, path: &Path) -> bool {
        let text = path.to_string_lossy();
        if text.contains("/.git/") || text.ends_with("/.git") {
            return false;
        }
        // The worktree it is in, the innermost watched.
        let root = self.roots.lock().ok().and_then(|roots| {
            roots
                .iter()
                .filter(|root| path.starts_with(root))
                .max_by_key(|root| root.as_os_str().len())
                .cloned()
        });
        let Some(root) = root else {
            return false;
        };
        if self.known.len() > MAX_KNOWN {
            self.known.clear();
        }
        // Its folders from the worktree's top down: the first one ignored
        // covers all below it, and is asked about only once.
        let mut folders: Vec<&Path> = path
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != root)
            .collect();
        folders.reverse();
        for folder in folders {
            if self.ask(&root, folder, true) {
                return true;
            }
        }
        // New rules: what was ignored may not be any more.
        if text.ends_with("/.gitignore") || text.ends_with("/.git/info/exclude") {
            self.known.clear();
            return false;
        }
        self.ask(&root, path, false)
    }

    /// Whether git ignores `path` in the worktree at `root`, a folder when
    /// `folder`: from what is known, else from git.
    fn ask(&mut self, root: &Path, path: &Path, folder: bool) -> bool {
        if let Some(&known) = self.known.get(path) {
            return known;
        }
        let mut name = path.as_os_str().to_owned();
        if folder {
            name.push("/");
        }
        // Exit 0: ignored; 1: not; anything else: not, so the change counts.
        let ignored = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["check-ignore", "-q", "--"])
            .arg(&name)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        self.known.insert(path.to_path_buf(), ignored);
        ignored
    }
}

/// Waits for a change, or until `timeout`: whether one came. Changes that
/// came while away are taken together.
pub async fn changed(
    changes: &mut UnboundedReceiver<()>,
    timeout: Duration,
    executor: &BackgroundExecutor,
) -> bool {
    let mut timer = executor.timer(timeout).fuse();
    let came = futures::select! {
        change = changes.next() => change.is_some(),
        _ = timer => false,
    };
    // A watch gone reports nothing: the timer alone tells when to look.
    if !came && changes.is_terminated() {
        timer.await;
    }
    while changes.try_recv().is_ok() {}
    came
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_git_ignores_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let mut ignored = Ignored::default();
        ignored.roots.lock().unwrap().push(root.clone());
        assert!(ignored.covers(&root.join("target/deep/out.o")));
        assert!(ignored.covers(&root.join("target/deep/other.o")));
        assert!(ignored.covers(&root.join("src/run.log")));
        assert!(!ignored.covers(&root.join("src/main.rs")));
        assert!(!ignored.covers(&root.join(".git/index")));
        // A repository of its own in an ignored folder is ignored too.
        assert!(ignored.covers(&root.join("target/deep/fixture/.gitignore")));
        assert!(ignored.covers(&root.join("target/deep/out.o")), "kept");
        // A new rule counts, and is followed.
        assert!(!ignored.covers(&root.join(".gitignore")));
        std::fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        assert!(!ignored.covers(&root.join("target/deep/out.o")));
    }

    #[test]
    fn object_writes_and_locks_do_not_count() {
        assert!(counts(Path::new("/r/src/main.rs")));
        assert!(counts(Path::new("/r/.git/index")));
        assert!(counts(Path::new("/r/.git/refs/heads/main")));
        assert!(!counts(Path::new("/r/.git/objects/ab/cdef")));
        assert!(!counts(Path::new("/r/.git/index.lock")));
        assert!(!counts(Path::new("/r/.git/modules/sub/objects/pack/x")));
    }
}
