mod attention;
mod channels;
mod console;
mod difft;
mod git;
mod patch;
mod pick;
pub mod plan;
mod project;
mod remotes;
mod removal;
mod submodule;
mod summary;
#[cfg(test)]
mod test_repo;
mod text;
mod tools;
mod viewed;

pub use text::carry_line;
pub use text::diff as text_diff;
pub use text::word_changes;
mod workflow;

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub use attention::{Attention, Scope};
pub use channels::{add_channel, channel_patterns, glob, is_channel, remove_channel};
pub use console::{CommandKind, LogEntry, Running, log_seq, log_since, running};
pub use git::{
    activity, changed_files, commit, discard, discard_lines, head_message, is_ignored, push,
    range_commits, reword, stage, stage_lines, stash_files, state_stamp, switch, unstage,
    watched_folders, worktree_status,
};
pub use pick::{
    Forecast, has_commit, has_merges, merge_into_branch, pick_forecast, pick_onto_branch, picking,
};
pub use project::{ConfigScope, project_value, project_values, set_project_values};
pub use remotes::{
    Remote, add_remote, fetch_remote, prune_remote, push_default, remotes, remove_remote,
    rename_remote, set_push_default, set_remote_url,
};
pub use removal::{Census, delete_branch, drop_stash, remove_worktree};
pub use submodule::{
    Submodule, SubmoduleSync, fetch_submodule, force_removal_losses, force_removal_safe,
    record_submodule, submodule_failure, submodule_states, submodules, sync_submodule_urls,
    update_submodules, update_submodules_to_tips,
};
pub use tools::{ToolCheck, check_tools};
pub use viewed::{Viewed, viewed_key};
pub use workflow::{Branch, Divergence, GraphNode, NodeKind, WorkflowGraph};

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("{message}")]
    Failed { message: String },
}

impl CoreError {
    pub(crate) fn new(message: impl std::fmt::Display) -> Self {
        Self::Failed {
            message: message.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub id: String,
    pub short_id: String,
    pub summary: String,
    /// The message after the summary line.
    pub body: String,
    pub author: String,
    pub email: String,
    pub time: i64,
    /// First parent; `None` for a root commit.
    pub parent: Option<String>,
}

/// One end of a diff.
#[derive(Debug, Clone, PartialEq)]
pub enum Revision {
    Commit(String),
    /// The files on disk in this worktree.
    Worktree(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangedFile {
    pub status: String,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_id: String,
    pub new_id: String,
    /// Set when the new side is read from this worktree's files.
    pub worktree: Option<String>,
    /// A submodule's pointer, not a file.
    pub submodule: bool,
}

impl ChangedFile {
    /// Its path: the new one, or the old one of a deleted file.
    pub fn path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or_default()
    }

    /// A folder in a worktree that is a repository of its own and that git
    /// does not track: what is left of a submodule a commit removed, or one
    /// cloned there.
    pub fn untracked_repository(&self) -> bool {
        self.submodule
            && self.status == "A"
            && self.worktree.is_some()
            && self.old_id.bytes().all(|byte| byte == b'0')
    }
}

/// Half-open byte range on char boundaries, ready for GPUI text highlights.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRange {
    pub start: usize,
    pub end: usize,
}

/// `changes` to `text` with the spaces between them changed too, or the
/// whole line when they cover at least two thirds of its non-space
/// characters: changed words with unmarked spaces or a kept word or two
/// between them read as noise.
fn joined_changes(text: &str, mut changes: Vec<TextRange>) -> Vec<TextRange> {
    let blank = |start: usize, end: usize| text[start.min(end)..end].trim().is_empty();
    changes.sort_by_key(|change| change.start);
    let mut joined: Vec<TextRange> = Vec::new();
    for change in changes {
        match joined.last_mut() {
            Some(last) if blank(last.end, change.start) => last.end = last.end.max(change.end),
            _ => joined.push(change),
        }
    }
    let solid = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
    let changed: usize = joined
        .iter()
        .map(|change| text.get(change.start..change.end).map_or(0, solid))
        .sum();
    if joined.is_empty() || changed * 3 < solid(text) * 2 {
        return joined;
    }
    vec![TextRange {
        start: 0,
        end: text.len(),
    }]
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffSide {
    /// 1-based.
    pub line_number: u32,
    pub text: String,
    pub changes: Vec<TextRange>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffRow {
    pub left: Option<DiffSide>,
    pub right: Option<DiffSide>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    pub language: String,
    /// Old and new side by side.
    pub rows: Vec<DiffRow>,
    /// The same in one column: unchanged lines once, with both sides,
    /// and each run of changes as its old lines, then its new ones.
    pub unified: Vec<DiffRow>,
    /// A binary file, shown by its sizes rather than rows.
    pub binary: Option<BinarySizes>,
}

/// A binary file's size in bytes on each side: `None` for a side it is
/// not on, as an added or deleted file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BinarySizes {
    pub old: Option<u64>,
    pub new: Option<u64>,
}

impl FileDiff {
    pub fn new(language: String, rows: Vec<DiffRow>) -> Self {
        let unified = unify(&rows);
        Self {
            language,
            rows,
            unified,
            binary: None,
        }
    }

    /// A binary file: no rows, its sizes.
    pub fn binary(sizes: BinarySizes) -> Self {
        Self {
            binary: Some(sizes),
            ..Self::new("Binary".to_string(), Vec::new())
        }
    }
}

/// The longest line a diff shows whole; past it, a line is cut and says
/// how much is left out. A minified file's one line can run to megabytes,
/// too long to lay out and color as it is drawn.
pub const MAX_LINE: usize = 10_000;

/// `text` cut to at most `MAX_LINE` bytes, at a character, with a note of
/// how much is left out; as it is when shorter.
pub fn cap_line(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= MAX_LINE {
        return text.into();
    }
    let cut = line_cut(text);
    let rest = text.len() - cut;
    format!("{} … ({rest} more bytes on this line)", &text[..cut]).into()
}

/// Where a line longer than `MAX_LINE` is cut: the last character
/// boundary at or before it.
fn line_cut(text: &str) -> usize {
    let mut cut = MAX_LINE.min(text.len());
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    cut
}

/// `diff` with its lines past `MAX_LINE` cut, their changes with them.
fn cap_long_lines(diff: FileDiff) -> FileDiff {
    let long =
        |side: &Option<DiffSide>| side.as_ref().is_some_and(|side| side.text.len() > MAX_LINE);
    if !diff
        .rows
        .iter()
        .any(|row| long(&row.left) || long(&row.right))
    {
        return diff;
    }
    let rows = diff
        .rows
        .into_iter()
        .map(|mut row| {
            for side in [&mut row.left, &mut row.right].into_iter().flatten() {
                if side.text.len() <= MAX_LINE {
                    continue;
                }
                let cut = line_cut(&side.text);
                let capped = cap_line(&side.text).into_owned();
                side.changes.retain(|change| change.start < cut);
                for change in &mut side.changes {
                    change.end = change.end.min(cut);
                }
                side.text = capped;
            }
            row
        })
        .collect();
    FileDiff {
        binary: diff.binary,
        ..FileDiff::new(diff.language, rows)
    }
}

/// Whether `bytes` read as binary, as git judges: a zero byte in the first
/// 8000.
pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&byte| byte == 0)
}

/// Side-by-side rows in one column, as `git diff` reads: an unchanged row
/// stays whole; a run of changed rows becomes its old sides, then its new
/// ones, each a row of one side.
pub fn unify(rows: &[DiffRow]) -> Vec<DiffRow> {
    let unchanged = |row: &DiffRow| match (&row.left, &row.right) {
        (Some(left), Some(right)) => left.changes.is_empty() && right.changes.is_empty(),
        _ => false,
    };
    let mut out = Vec::with_capacity(rows.len());
    let mut at = 0;
    while at < rows.len() {
        if unchanged(&rows[at]) {
            out.push(rows[at].clone());
            at += 1;
            continue;
        }
        let end = (at..rows.len())
            .find(|&k| unchanged(&rows[k]))
            .unwrap_or(rows.len());
        let run = &rows[at..end];
        out.extend(
            run.iter()
                .filter_map(|row| row.left.clone())
                .map(|left| DiffRow {
                    left: Some(left),
                    right: None,
                }),
        );
        out.extend(
            run.iter()
                .filter_map(|row| row.right.clone())
                .map(|right| DiffRow {
                    left: None,
                    right: Some(right),
                }),
        );
        at = end;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiffMode {
    Structural,
    Text,
}

/// Builds the workflow graph: worktrees, the main branch and the local branches
/// `attention` shows. With `combine`, linear runs of commits share a node.
pub fn workflow_graph(
    repo_path: &str,
    attention: &Attention,
    combine: bool,
    history: usize,
) -> Result<WorkflowGraph, CoreError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64);
    console::as_refresh(|| workflow::build(repo_path, attention, combine, history, now))
}

pub use summary::{MESSAGE_PROMPT, Request, SUMMARY_PROMPT, Sent, Summary, last_sent};

/// A commit message for what a worktree has staged, written by the model
/// from the staged files and a short diff of them.
pub fn write_commit_message(
    worktree: &str,
    template: &str,
    varied: bool,
) -> Result<String, CoreError> {
    let (instructions, input) = summary::render(template, |name, count| match name {
        "files" => {
            Some(git::run(worktree, &["diff", "--cached", "--stat=100"]).unwrap_or_default())
        }
        "diff" => {
            Some(git::run(worktree, &["diff", "--cached", "-U1", "--no-color"]).unwrap_or_default())
        }
        "examples" => Some(summary::style_examples(&subjects(worktree, "HEAD", count))),
        _ => None,
    });
    summary::commit_message(&instructions, &input, varied)
}

/// The subjects of the latest `count` commits at `rev`, examples of the
/// repository's style; a repository with no commits yet has none.
fn subjects(dir: &str, rev: &str, count: Option<usize>) -> String {
    let count = count.unwrap_or(summary::EXAMPLES).to_string();
    git::run(
        dir,
        &["log", "-n", &count, "--no-merges", "--format=%s", rev],
    )
    .unwrap_or_default()
}

/// How many files changed from `base` to `tip`, and lines added and
/// removed. Read quietly, with the refresh commands.
pub fn diff_totals(
    repo_path: &str,
    base: Option<&str>,
    tip: &Revision,
) -> Result<(usize, u64, u64), CoreError> {
    console::as_refresh(|| git::diff_totals(repo_path, base, tip))
}

/// A summary of commits, newest first, and the changes from `base` to
/// `tip` they make.
pub fn summarize_commits(
    repo_path: &str,
    commits: &[Commit],
    base: Option<&str>,
    tip: &Revision,
    template: &str,
) -> Result<Summary, CoreError> {
    let (instructions, input) = summary::render(template, |name, count| match name {
        "commits" => Some(summary::commits_text(commits)),
        "files" => Some(git::diff_stat(repo_path, base, tip).unwrap_or_default()),
        "diff" => Some(git::diff_text(repo_path, base, tip).unwrap_or_default()),
        "examples" => Some(summary::style_examples(&subjects(repo_path, "HEAD", count))),
        _ => None,
    });
    summary::summarize(&instructions, &input)
}

/// A stash: its name as git lists it, its commit, the commit it was made
/// on, its index and untracked commits, and what it says.
#[derive(Debug, Clone, PartialEq)]
pub struct Stash {
    pub name: String,
    pub id: String,
    pub base: String,
    pub index: String,
    pub untracked: Option<String>,
    pub message: String,
    /// The branch it was made on; `None` from a detached HEAD.
    pub branch: Option<String>,
    pub time: i64,
}

/// The top of the repository or worktree holding `path`: a folder or file
/// anywhere inside it. `None` outside any repository.
pub fn repository_root(path: &str) -> Option<String> {
    let path = std::path::Path::new(path);
    let dir = if path.is_dir() { path } else { path.parent()? };
    let root = git::run(&dir.to_string_lossy(), &["rev-parse", "--show-toplevel"]).ok()?;
    Some(root.trim().to_string())
}

/// A worktree's staged and unstaged changes, as in Sublime Merge.
#[derive(Debug, Clone, Default)]
pub struct WorktreeStatus {
    pub staged: Vec<ChangedFile>,
    pub unstaged: Vec<ChangedFile>,
    /// Submodules with changes of their own but where the index has them:
    /// nothing for this repository to commit.
    pub inside: Vec<String>,
    /// A cherry-pick stopped here and waits to go on, or to be undone.
    pub picking: bool,
}

/// Fetches every remote of a repository. A background fetch is logged as
/// a refresh command, hidden with them.
pub fn fetch(repo: &str, prune: bool, background: bool) -> Result<(), CoreError> {
    match background {
        true => console::as_refresh(|| git::fetch(repo, prune)),
        false => git::fetch(repo, prune),
    }
}

/// A revision's commit in `path`, as `rev-parse` names it; asked
/// quietly, so it is not logged.
pub fn resolve(path: &str, revision: &str) -> Option<String> {
    console::as_refresh(|| git::run(path, &["rev-parse", "--verify", "--quiet", revision]))
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// How many commits `to` has that `from` hasn't, asked quietly.
pub fn commits_between(path: &str, from: &str, to: &str) -> usize {
    let range = format!("{from}..{to}");
    console::as_refresh(|| git::run(path, &["rev-list", "--count", &range]))
        .ok()
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

/// Brings local branch `name`, checked out nowhere, up to the remote
/// branch it tracks, `upstream` such as `origin/main`: fetches that one
/// straight into it, which git does only as a fast-forward, so a branch
/// with commits of its own is refused, not rewritten.
pub fn fast_forward(repo: &str, name: &str, upstream: &str) -> Result<(), CoreError> {
    let Some((remote, branch)) = upstream.split_once('/') else {
        return Err(CoreError::new(format!("{upstream} is not a remote branch")));
    };
    let refspec = format!("refs/heads/{branch}:refs/heads/{name}");
    git::remote(repo, &["fetch", remote, &refspec])
}

/// Runs a pull or fetch, such as `["pull", "--rebase"]`, in a worktree.
pub fn pull(path: &str, args: &[&str]) -> Result<(), CoreError> {
    git::remote(path, args)
}

/// The largest file a snapshot shows.
const MAX_SNAPSHOT_FILE: usize = 2 * 1024 * 1024;

/// The submodules of the repository as it is at `revision`, by path.
pub fn snapshot_submodules(repo: &str, revision: &Revision) -> Vec<String> {
    let text = match revision {
        // Asked first whether the commit has the file, so one without it
        // shows no failed command.
        Revision::Commit(id) => console::as_refresh(|| {
            let listed = git::run(repo, &["ls-tree", "--name-only", id, "--", ".gitmodules"])?;
            match listed.trim().is_empty() {
                true => Ok(Vec::new()),
                false => git::show(repo, &format!("{id}:.gitmodules")),
            }
        })
        .ok(),
        Revision::Worktree(path) => std::fs::read(Path::new(path).join(".gitmodules")).ok(),
    };
    text.map_or_else(Vec::new, |text| {
        submodule::paths(&String::from_utf8_lossy(&text))
    })
}

/// Every file of the repository as it is at `revision`: in a commit's
/// tree, or in a worktree, tracked or new and not ignored. Read quietly,
/// with the refresh commands.
pub fn snapshot_files(repo: &str, revision: &Revision) -> Result<Vec<String>, CoreError> {
    console::as_refresh(|| {
        let listing = match revision {
            Revision::Commit(id) => git::run(repo, &["ls-tree", "-r", "--name-only", "-z", id])?,
            Revision::Worktree(path) => git::run(
                path,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
            )?,
        };
        let mut files: Vec<String> = listing
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        // A worktree lists tracked files it has deleted too.
        if let Revision::Worktree(path) = revision {
            files.retain(|name| Path::new(path).join(name).exists());
        }
        files.sort();
        files.dedup();
        Ok(files)
    })
}

/// A line of a file that a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub path: String,
    /// From 1.
    pub line: u32,
    pub text: String,
}

/// How many lines a search lists at most, and from one file.
const MAX_FOUND: usize = 300;
const MAX_FOUND_IN_FILE: &str = "--max-count=20";

/// The lines holding every word of `query`, in any order, ignoring case, in the repository as it is at
/// `revision`: a commit's tree, or a worktree's files, new ones too but not
/// ignored ones. Binary files are left out. Read quietly, with the refresh
/// commands.
pub fn snapshot_grep(repo: &str, revision: &Revision, query: &str) -> Vec<Found> {
    let mut base = vec!["grep", "-n", "-I", "-i", "-F", "-z", MAX_FOUND_IN_FILE];
    if let Revision::Worktree(_) = revision {
        base.push("--untracked");
    }
    // A line with every word, in any order.
    for (i, word) in query.split_whitespace().enumerate() {
        if i > 0 {
            base.push("--and");
        }
        base.extend(["-e", word]);
    }
    let output = console::as_refresh(|| match revision {
        Revision::Commit(id) => {
            let mut args = base.clone();
            args.push(id.as_str());
            git::run(repo, &args)
        }
        Revision::Worktree(path) => git::run(path, &base),
    });
    // git grep fails when it finds nothing.
    let Ok(output) = output else {
        return Vec::new();
    };
    let prefix = match revision {
        Revision::Commit(id) => format!("{id}:"),
        Revision::Worktree(_) => String::new(),
    };
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\0');
            let path = parts.next()?;
            let number = parts.next()?.parse().ok()?;
            let text = parts.next()?.trim().to_string();
            Some(Found {
                path: path.strip_prefix(&prefix).unwrap_or(path).to_string(),
                line: number,
                text,
            })
        })
        .take(MAX_FOUND)
        .collect()
}

/// A file's text as it is at `revision`; an error for binary files and very
/// large ones.
pub fn snapshot_file(repo: &str, revision: &Revision, file: &str) -> Result<String, CoreError> {
    if let Some(text) = git::snapshot_submodule(repo, revision, file) {
        return Ok(text);
    }
    let bytes = match revision {
        Revision::Commit(id) => console::as_refresh(|| git::show(repo, &format!("{id}:{file}")))?,
        Revision::Worktree(path) => {
            std::fs::read(Path::new(path).join(file)).map_err(CoreError::new)?
        }
    };
    if bytes.len() > MAX_SNAPSHOT_FILE {
        return Err(CoreError::new("Too large to show"));
    }
    if bytes.contains(&0) {
        return Err(CoreError::new("Binary file"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The commits that changed `file` on the line of history ending at `tip`,
/// newest first, following renames, and where among them is the newest
/// change at or before `at`. Read in `dir`, quietly.
pub fn file_history(
    dir: &str,
    tip: &str,
    at: &str,
    file: &str,
) -> Result<(Vec<String>, Option<usize>), CoreError> {
    console::as_refresh(|| {
        let log = |from: &str, limit: Option<&str>| -> Result<Vec<String>, CoreError> {
            let mut args = vec!["log", "--format=%H", "--follow"];
            args.extend(limit);
            args.extend([from, "--", file]);
            Ok(git::run(dir, &args)?.lines().map(str::to_string).collect())
        };
        let history = log(tip, None)?;
        let last = log(at, Some("-1"))?;
        let position = last
            .first()
            .and_then(|change| history.iter().position(|id| id == change));
        Ok((history, position))
    })
}

/// Files the structural diff leaves to the text one: by glob, on the file
/// name or, with a `/`, the whole path; and past a size, in bytes.
#[derive(Debug, Clone)]
pub struct TextDiff {
    pub patterns: Vec<String>,
    pub max_bytes: usize,
}

impl Default for TextDiff {
    fn default() -> Self {
        Self {
            patterns: Vec::new(),
            max_bytes: usize::MAX,
        }
    }
}

impl TextDiff {
    /// Whether `path`, with sides of `size` bytes at most, is diffed as text.
    pub fn takes(&self, path: &str, size: usize) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        size > self.max_bytes
            || self
                .patterns
                .iter()
                .any(|pattern| match pattern.contains('/') {
                    true => glob(pattern, path),
                    false => glob(pattern, name),
                })
    }
}

pub fn file_diff(
    repo_path: &str,
    file: &ChangedFile,
    mode: DiffMode,
    text_diff: &TextDiff,
) -> Result<FileDiff, CoreError> {
    let (old, new) = git::read_blobs(repo_path, file)?;
    if !file.submodule && (is_binary(&old) || is_binary(&new)) {
        return Ok(FileDiff::binary(BinarySizes {
            old: file.old_path.as_ref().map(|_| old.len() as u64),
            new: file.new_path.as_ref().map(|_| new.len() as u64),
        }));
    }
    let mode = match text_diff.takes(file.path(), old.len().max(new.len())) {
        true => DiffMode::Text,
        false => mode,
    };
    let diff = match mode {
        DiffMode::Structural => difft::diff(file.path(), &old, &new)?,
        DiffMode::Text => text::diff(&old, &new),
    };
    Ok(cap_long_lines(diff))
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    #[test]
    fn cuts_only_lines_too_long_to_draw() {
        assert_eq!(cap_line("short"), "short");
        let long = format!("{}é{}", "a".repeat(MAX_LINE - 1), "b".repeat(500));
        let capped = cap_line(&long);
        // é would straddle the cut: it goes whole to what is left out.
        assert!(capped.starts_with(&"a".repeat(MAX_LINE - 1)));
        assert!(capped.ends_with(" … (502 more bytes on this line)"));

        let side = |text: &str, change: std::ops::Range<usize>| DiffSide {
            line_number: 1,
            text: text.to_string(),
            changes: vec![TextRange {
                start: change.start,
                end: change.end,
            }],
        };
        let row = DiffRow {
            left: Some(side("x", 0..1)),
            right: Some(side(&"c".repeat(MAX_LINE * 2), MAX_LINE - 5..MAX_LINE + 5)),
        };
        let diff = cap_long_lines(FileDiff::new("JS".into(), vec![row]));
        let right = diff.rows[0].right.as_ref().unwrap();
        assert!(right.text.len() < MAX_LINE + 60);
        assert_eq!(
            right.changes[0].start..right.changes[0].end,
            MAX_LINE - 5..MAX_LINE
        );
        assert_eq!(diff.rows[0].left.as_ref().unwrap().text, "x");
        assert_eq!(diff.unified.len(), 2);
    }
}

#[cfg(test)]
mod text_diff_tests {
    use super::TextDiff;

    #[test]
    fn some_files_are_diffed_as_text() {
        let rule = TextDiff {
            patterns: vec!["*.snap".into(), "docs/*.md".into()],
            max_bytes: 100,
        };
        assert!(rule.takes("test/__snapshots__/a.test.ts.snap", 10));
        assert!(rule.takes("docs/guide.md", 10), "a path pattern");
        assert!(!rule.takes("src/guide.md", 10));
        assert!(rule.takes("src/main.rs", 101), "too large");
        assert!(!rule.takes("src/main.rs", 100));
    }
}

#[cfg(test)]
mod unify_tests {
    use super::*;

    fn side(n: u32, changed: bool) -> Option<DiffSide> {
        Some(DiffSide {
            line_number: n,
            text: format!("line {n}"),
            changes: match changed {
                true => vec![TextRange { start: 0, end: 1 }],
                false => Vec::new(),
            },
        })
    }

    #[test]
    fn changes_read_old_lines_then_new_ones() {
        let rows = vec![
            DiffRow {
                left: side(1, false),
                right: side(1, false),
            },
            DiffRow {
                left: side(2, true),
                right: side(2, true),
            },
            DiffRow {
                left: side(3, true),
                right: None,
            },
            DiffRow {
                left: None,
                right: side(3, true),
            },
            DiffRow {
                left: side(4, false),
                right: side(4, false),
            },
        ];
        let lines: Vec<(Option<u32>, Option<u32>)> = unify(&rows)
            .iter()
            .map(|row| {
                (
                    row.left.as_ref().map(|side| side.line_number),
                    row.right.as_ref().map(|side| side.line_number),
                )
            })
            .collect();
        assert_eq!(
            lines,
            [
                (Some(1), Some(1)),
                (Some(2), None),
                (Some(3), None),
                (None, Some(2)),
                (None, Some(3)),
                (Some(4), Some(4)),
            ]
        );
    }
}
