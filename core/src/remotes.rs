//! A repository's remotes: listed with where they point, added, renamed,
//! pointed elsewhere, removed, fetched one at a time and pruned. Git keeps
//! them in the repository's config, shared by its worktrees.

use crate::{CoreError, git};

/// A remote, such as `origin`, and where it points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// Where it fetches from, and pushes to without a push URL.
    pub url: String,
    /// Where it pushes to, when not its URL.
    pub push_url: Option<String>,
    /// Pushes go here when the branch says nothing: git's
    /// `remote.pushDefault`.
    pub push_default: bool,
}

/// The repository's remotes by name, as `git remote` lists them.
pub fn remotes(repo: &str) -> Result<Vec<Remote>, CoreError> {
    let names = git::run(repo, &["remote"])?;
    let mut remotes: Vec<Remote> = names
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| Remote {
            name: name.to_string(),
            url: String::new(),
            push_url: None,
            push_default: false,
        })
        .collect();
    if remotes.is_empty() {
        return Ok(remotes);
    }
    // Without any URL git exits with an error: none is no error here.
    let pattern = r"^remote\.(.*\.(push)?url|pushdefault)$";
    let urls = git::run(repo, &["config", "--get-regexp", pattern]).unwrap_or_default();
    for line in urls.lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        if key.eq_ignore_ascii_case("remote.pushdefault") {
            for remote in &mut remotes {
                remote.push_default = remote.name == value;
            }
            continue;
        }
        // A remote's name may hold dots: the key is the last part.
        let Some((name, key)) = key
            .strip_prefix("remote.")
            .and_then(|rest| rest.rsplit_once('.'))
        else {
            continue;
        };
        let Some(remote) = remotes.iter_mut().find(|remote| remote.name == name) else {
            continue;
        };
        // The first of several URLs is the one git fetches from.
        match key.to_ascii_lowercase().as_str() {
            "url" if remote.url.is_empty() => remote.url = value.to_string(),
            "pushurl" if remote.push_url.is_none() => remote.push_url = Some(value.to_string()),
            _ => {}
        }
    }
    Ok(remotes)
}

/// Adds a remote; fetching it is up to the caller.
pub fn add_remote(repo: &str, name: &str, url: &str) -> Result<(), CoreError> {
    let (name, url) = (name.trim(), url.trim());
    if name.is_empty() || url.is_empty() {
        return Err(CoreError::new("A remote needs a name and a URL."));
    }
    git::run(repo, &["remote", "add", "--", name, url]).map(|_| ())
}

/// Removes a remote, its remote branches and the tracking of branches
/// that followed them.
pub fn remove_remote(repo: &str, name: &str) -> Result<(), CoreError> {
    git::run(repo, &["remote", "remove", name]).map(|_| ())
}

/// Renames a remote, its remote branches and what tracks them along.
pub fn rename_remote(repo: &str, from: &str, to: &str) -> Result<(), CoreError> {
    let to = to.trim();
    if to.is_empty() {
        return Err(CoreError::new("A remote needs a name."));
    }
    if to == from {
        return Ok(());
    }
    git::run(repo, &["remote", "rename", "--", from, to]).map(|_| ())
}

/// Points a remote at `url`; also where it pushes, unless it has a push
/// URL of its own.
pub fn set_remote_url(repo: &str, name: &str, url: &str) -> Result<(), CoreError> {
    let url = url.trim();
    if url.is_empty() {
        return Err(CoreError::new("A remote needs a URL."));
    }
    git::run(repo, &["remote", "set-url", "--", name, url]).map(|_| ())
}

/// Fetches one remote, dropping its branches deleted there when `prune`.
/// As with every fetch, git asks no password.
pub fn fetch_remote(repo: &str, name: &str, prune: bool) -> Result<(), CoreError> {
    let prune = if prune { "--prune" } else { "--no-prune" };
    git::remote(repo, &["fetch", "--quiet", prune, name])
}

/// Drops the remote's branches deleted there, fetching nothing else.
pub fn prune_remote(repo: &str, name: &str) -> Result<(), CoreError> {
    git::remote(repo, &["remote", "prune", name])
}

/// The remote a push goes to when the branch says nothing: git's
/// `remote.pushDefault`.
pub fn push_default(repo: &str) -> Option<String> {
    git::run(repo, &["config", "--get", "remote.pushDefault"])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Sets, or with `None` clears, the remote pushes go to by default.
pub fn set_push_default(repo: &str, name: Option<&str>) -> Result<(), CoreError> {
    match name {
        Some(name) => git::run(repo, &["config", "--local", "remote.pushDefault", name]),
        None if push_default(repo).is_none() => return Ok(()),
        None => git::run(
            repo,
            &["config", "--local", "--unset", "remote.pushDefault"],
        ),
    }
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("wtf-remotes-{name}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).unwrap();
            let repo = Repo(dir);
            repo.git(&["init", "--quiet", "-b", "main"]);
            repo.git(&["config", "user.name", "T"]);
            repo.git(&["config", "user.email", "t@example.com"]);
            repo
        }
        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
        fn git(&self, args: &[&str]) -> String {
            git::run(self.path(), args).unwrap().trim().to_string()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn adds_renames_repoints_and_removes() {
        let repo = Repo::new("edit");
        assert_eq!(remotes(repo.path()).unwrap(), Vec::new());
        add_remote(repo.path(), "origin", " https://example.com/a.git ").unwrap();
        add_remote(repo.path(), "my.fork", "git@example.com:me/a.git").unwrap();
        assert!(add_remote(repo.path(), "origin", "https://example.com/b.git").is_err());
        assert!(add_remote(repo.path(), "  ", "https://example.com/b.git").is_err());
        let listed = remotes(repo.path()).unwrap();
        assert_eq!(
            listed,
            vec![
                Remote {
                    name: "my.fork".into(),
                    url: "git@example.com:me/a.git".into(),
                    push_url: None,
                    push_default: false,
                },
                Remote {
                    name: "origin".into(),
                    url: "https://example.com/a.git".into(),
                    push_url: None,
                    push_default: false,
                },
            ]
        );

        repo.git(&["config", "remote.origin.pushurl", "git@example.com:a.git"]);
        set_remote_url(repo.path(), "origin", "https://example.com/c.git").unwrap();
        rename_remote(repo.path(), "my.fork", "fork").unwrap();
        let listed = remotes(repo.path()).unwrap();
        assert_eq!(listed[0].name, "fork");
        assert_eq!(listed[1].url, "https://example.com/c.git");
        assert_eq!(listed[1].push_url.as_deref(), Some("git@example.com:a.git"));

        set_push_default(repo.path(), Some("fork")).unwrap();
        assert_eq!(push_default(repo.path()).as_deref(), Some("fork"));
        let listed = remotes(repo.path()).unwrap();
        assert!(listed[0].push_default && !listed[1].push_default);
        set_push_default(repo.path(), None).unwrap();
        set_push_default(repo.path(), None).unwrap();
        assert_eq!(push_default(repo.path()), None);

        remove_remote(repo.path(), "fork").unwrap();
        let names: Vec<String> = remotes(repo.path())
            .unwrap()
            .into_iter()
            .map(|remote| remote.name)
            .collect();
        assert_eq!(names, ["origin"]);
    }

    #[test]
    fn fetches_one_remote_and_prunes_what_went() {
        let upstream = Repo::new("upstream");
        fs::write(upstream.0.join("a.txt"), "a\n").unwrap();
        upstream.git(&["add", "a.txt"]);
        upstream.git(&["commit", "--quiet", "-m", "a"]);
        upstream.git(&["branch", "gone"]);
        let repo = Repo::new("fetching");
        add_remote(repo.path(), "up", upstream.path()).unwrap();
        fetch_remote(repo.path(), "up", false).unwrap();
        let branches = repo.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/up/[a-z]*",
        ]);
        assert_eq!(branches, "refs/remotes/up/gone\nrefs/remotes/up/main");

        upstream.git(&["branch", "-D", "gone"]);
        prune_remote(repo.path(), "up").unwrap();
        let branches = repo.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/up/[a-z]*",
        ]);
        assert_eq!(branches, "refs/remotes/up/main");
    }
}
