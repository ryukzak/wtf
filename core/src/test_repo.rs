//! A git repository in a temporary folder, for tests.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A repository in a folder of its own, removed when it drops. The code
/// tested runs git with the user's config, so the repository's own config
/// sets what that could change: the identity commits are made with,
/// signing and hooks.
pub(crate) struct TestRepo {
    dir: tempfile::TempDir,
}

impl TestRepo {
    /// A new repository whose first branch is `branch`.
    pub(crate) fn new(branch: &str) -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q", "-b", branch]);
        let hooks = repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for (key, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            ("core.hooksPath", hooks.to_str().unwrap()),
        ] {
            repo.git(&["config", key, value]);
        }
        repo
    }

    pub(crate) fn path(&self) -> &str {
        self.dir.path().to_str().unwrap()
    }

    /// A path in the repository's folder.
    pub(crate) fn join(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    /// Runs git in the repository: its output, trimmed.
    pub(crate) fn git(&self, args: &[&str]) -> String {
        git_in(self.dir.path(), args, &[])
    }
}

/// Runs git in `dir` with `env` added, reading no config but the
/// repository's: its output, trimmed. A failure fails the test.
pub(crate) fn git_in(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}
