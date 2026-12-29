//! Menus and dialogs over the window: context menu, Go To, prompts, prune and stash.

use super::*;

/// The menus and dialogs over the window: what each has open, and the
/// focus each takes.
pub(super) struct Overlays {
    pub context_menu: Option<(Target, Point<Pixels>)>,
    /// The context menu's folded run open beside it.
    pub context_submenu: Option<usize>,
    /// A dropdown open under its button.
    pub dropdown: Option<(Dropdown, Point<Pixels>)>,
    pub prompt: Option<Prompt>,
    pub prompt_focus: FocusHandle,
    /// The prompt's caret shows; it blinks while the prompt is open.
    pub caret_on: bool,
    pub blink_task: Option<Task<()>>,
    /// A worktree removal that would lose work, asking first.
    pub force_removal: Option<ForceRemoval>,
    pub force_focus: FocusHandle,
    pub prune: Prune,
    pub goto: Option<Goto>,
    pub goto_focus: FocusHandle,
    /// The Stash picker, open on a worktree: its path and the highlighted
    /// row, the first one running the stash.
    pub stash_picker: Option<(String, usize)>,
    /// The flags the Stash picker has on, by their place in its list.
    pub stash_flags: [bool; popups::STASH_FLAGS.len()],
    pub stash_focus: FocusHandle,
}

impl Overlays {
    pub fn new(cx: &mut Context<RepoView>) -> Self {
        Self {
            context_menu: None,
            context_submenu: None,
            dropdown: None,
            prompt: None,
            prompt_focus: cx.focus_handle(),
            caret_on: true,
            blink_task: None,
            force_removal: None,
            force_focus: cx.focus_handle(),
            prune: Prune::new(cx),
            goto: None,
            goto_focus: cx.focus_handle(),
            stash_picker: None,
            stash_flags: [true, false, false],
            stash_focus: cx.focus_handle(),
        }
    }
}

/// A path's last folder, as a worktree is known by.
fn folder(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// How long something took, as "12s" or "2m 05s".
fn elapsed(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        _ => format!("{}m {:02}s", seconds / 60, seconds % 60),
    }
}

/// How long a job took, as " in 12s"; nothing under two seconds.
pub(super) fn took(started: std::time::Instant) -> String {
    match started.elapsed().as_secs() {
        0..2 => String::new(),
        seconds => format!(" in {}", elapsed(seconds)),
    }
}

/// What a pull or push option is doing, as "Pulling", and the git
/// commands it runs.
pub(super) fn sync_doing(push: bool, args: &[&str]) -> (&'static str, &'static [&'static str]) {
    match (push, args.first()) {
        (true, _) => ("Pushing", &["push"]),
        (false, Some(&"fetch")) => ("Fetching", &["fetch"]),
        (false, _) => ("Pulling", &["pull"]),
    }
}

/// How a pull or push option ended, done or failed.
pub(super) fn sync_words(push: bool, args: &[&str]) -> (&'static str, &'static str) {
    match (push, args.first()) {
        (true, _) => ("Pushed", "Push failed"),
        (false, Some(&"fetch")) => ("Fetched", "Fetch failed"),
        (false, _) => ("Pulled", "Pull failed"),
    }
}

/// The newest git command running in `dir` whose subcommand is one of
/// `subcommands`, as the activity panel shows it.
fn running_in(dir: Option<&str>, subcommands: &[&str]) -> Option<String> {
    let dir = dir?.trim_end_matches('/');
    wtf_core::running()
        .into_iter()
        .rev()
        .find(|command| {
            command.dir.trim_end_matches('/') == dir
                && command
                    .command
                    .split_whitespace()
                    .skip(1)
                    .find(|word| !word.starts_with('-') && !word.contains('='))
                    .is_some_and(|sub| subcommands.contains(&sub))
        })
        .map(|command| command.command)
}

/// The strip button a job's card stands beside: the one that started
/// it, or Terminal for removals and prunes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Anchor {
    Push,
    Pull,
    Submodules,
    Terminal,
}

/// A row of an activity card: what runs, the git command under way,
/// since when, and how much is done when that can be told.
struct ActivityRow {
    anchor: Anchor,
    what: String,
    command: Option<String>,
    started: std::time::Instant,
    gone: Option<f32>,
    /// The removal's key, when it has steps left that it can stop before.
    cancel: Option<String>,
}

/// How wide a removal's progress bar is.
const REMOVAL_BAR: f32 = 280.;

/// How wide an activity card grows for its notice before it wraps.
const NOTICE_WIDTH: f32 = 460.;

/// How often the cards redraw while a job runs, for its time; the moving
/// bars animate on their own, with every frame.
const ACTIVITY_TICK: std::time::Duration = std::time::Duration::from_millis(500);

/// How long the moving bar takes to cross.
pub(super) const SWEEP: std::time::Duration = std::time::Duration::from_millis(1400);

/// How wide the forced removal dialog is.
const FORCE_WIDTH: f32 = 480.;

/// A worktree removal that needs `--force` and would lose work, waiting
/// for an answer.
pub(super) struct ForceRemoval {
    /// What it asks, as "Remove worktree sansara-8853?".
    question: String,
    path: String,
    /// What goes: where, then what.
    losses: Vec<(String, String)>,
    /// What removes it.
    job: RemovalJob,
    /// Ticked as understood: Force Remove works only then.
    sure: bool,
}

/// A worktree to remove, forced or not, and the branch to delete after,
/// with whether it is merged.
#[derive(Clone)]
pub(super) struct RemovalJob {
    repo: String,
    path: String,
    force: bool,
    branch: Option<(String, bool)>,
}

/// One thing a background job deletes.
#[derive(Clone)]
enum Step {
    Worktree(RemovalJob),
    Branch {
        repo: String,
        name: String,
        merged: bool,
    },
    Stash {
        repo: String,
        stash: String,
    },
}

impl Step {
    /// What it is, as the progress panel names it.
    fn name(&self) -> String {
        match self {
            Step::Worktree(job) => match &job.branch {
                Some((branch, _)) => format!("{} and {branch}", folder(&job.path)),
                None => folder(&job.path).to_string(),
            },
            Step::Branch { name, .. } => name.clone(),
            Step::Stash { stash, .. } => stash.clone(),
        }
    }
}

/// How far a background job has got: steps done, the one under way, and
/// that one's folder as counted, while it is a worktree's.
#[derive(Default)]
struct JobProgress {
    done: usize,
    current: String,
    census: Option<std::sync::Arc<wtf_core::Census>>,
    /// Asked to stop: it does, once the step under way is done, so no
    /// worktree is left half removed.
    cancelled: bool,
}

/// A background job deleting worktrees, branches or stashes: a removal
/// asked for alone, or a prune of several, one after another.
pub(super) struct Removal {
    /// What it is known by, so it is not started twice.
    key: String,
    prune: bool,
    total: usize,
    started: std::time::Instant,
    progress: std::sync::Arc<std::sync::Mutex<JobProgress>>,
    /// How much of it is done, from 0 to 1, as last read.
    gone: Option<f32>,
    _tasks: [Task<()>; 2],
}

/// How often a removal's progress is read again.
const REMOVAL_TICK: std::time::Duration = std::time::Duration::from_millis(250);

/// How many places Go To keeps as picked lately, all repositories together.
const GOTO_RECENT_KEPT: usize = 200;

impl RepoView {
    pub fn open_context_menu(
        &mut self,
        target: Target,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let target = self.widen_to_selection(target);
        self.pick_generation += 1;
        self.pick_branches.clear();
        self.pick_places.clear();
        let picks = target.picks();
        if !picks.is_empty() {
            self.pick_places = self
                .checkout_worktrees(&target)
                .into_iter()
                .map(|(path, place)| PickPlace {
                    place,
                    path: Some(path),
                    hint: None,
                })
                .collect();
            self.forecast_picks(false, picks, cx);
        }
        self.overlays.context_menu = Some((target, position));
        self.overlays.context_submenu = None;
        cx.notify();
    }

    /// A commit among several picked in the commit list, or in the graph's
    /// beads, stands for all of them: the menu acts on the selection.
    fn widen_to_selection(&self, target: Target) -> Target {
        let Target::Commit { commit, .. } = &target else {
            return target;
        };
        let picked = self.commits.iter().position(|c| c.id == *commit);
        if self.narrowed.len() < 2 || !picked.is_some_and(|i| self.narrowed.contains(&i)) {
            return target;
        }
        // The list runs newest first: oldest first is from the end.
        let mut indices = self.narrowed.clone();
        indices.sort_unstable_by(|a, b| b.cmp(a));
        let commits: Vec<(String, String)> = indices
            .iter()
            .filter_map(|&i| self.commits.get(i))
            .map(|c| (c.id.clone(), super::header::full_message(c)))
            .collect();
        Target::Commits {
            title: format!("{} commits", commits.len()),
            commits,
            section: false,
        }
    }

    /// The branches to cherry-pick onto in place of the menu: the local ones
    /// no worktree has, channels first, then the latest, as many as fit.
    fn open_pick_branches(
        &mut self,
        picks: Vec<(String, String)>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut branches: Vec<&wtf_core::Branch> = self
            .graph
            .branches
            .iter()
            .filter(|b| !b.remote && !b.worktree && !b.unrelated && (b.shown || b.channel))
            .collect();
        branches.sort_by_key(|b| (!b.channel, -b.time));
        branches.truncate(PICK_BRANCHES);
        let branches: Vec<PickPlace> = branches
            .into_iter()
            .map(|b| PickPlace {
                place: popups::Place::new(&b.name, false, false),
                path: None,
                hint: None,
            })
            .collect();
        self.pick_generation += 1;
        self.pick_branches = branches;
        let ids = picks.iter().map(|(id, _)| id.clone()).collect();
        self.forecast_picks(true, ids, cx);
        self.overlays.context_menu = Some((Target::PickBranches { commits: picks }, position));
        self.overlays.context_submenu = None;
        cx.notify();
    }

    /// Works out, one place after another, what cherry-picking `picks` into
    /// each worktree, or onto each branch, would do, for the menu's hints.
    fn forecast_picks(&mut self, branches: bool, picks: Vec<String>, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path.clone() else {
            return;
        };
        let list = match branches {
            true => &self.pick_branches,
            false => &self.pick_places,
        };
        let ontos: Vec<(String, String)> = list
            .iter()
            .map(|pick| match &pick.path {
                Some(path) => (path.clone(), "HEAD".to_string()),
                None => (repo.clone(), format!("refs/heads/{}", pick.place.name)),
            })
            .collect();
        let generation = self.pick_generation;
        cx.spawn(async move |this, cx| {
            for (k, (dir, onto)) in ontos.into_iter().enumerate() {
                let picks = picks.clone();
                let hint = cx
                    .background_executor()
                    .spawn(async move {
                        if picks.iter().all(|c| wtf_core::has_commit(&dir, &onto, c)) {
                            return "already there".to_string();
                        }
                        match wtf_core::pick_forecast(&dir, &onto, &picks) {
                            Ok(forecast) => forecast.hint(picks.len()),
                            Err(_) => "can't tell".to_string(),
                        }
                    })
                    .await;
                let going = this.update(cx, |this, cx| {
                    if this.pick_generation != generation {
                        return false;
                    }
                    let list = match branches {
                        true => &mut this.pick_branches,
                        false => &mut this.pick_places,
                    };
                    if let Some(pick) = list.get_mut(k) {
                        pick.hint = Some(hint);
                    }
                    cx.notify();
                    true
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Over the changes of a worktree where a cherry-pick stopped: what to
    /// do, and the ways on.
    pub(super) fn picking_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.picking {
            return None;
        }
        let path = self.staging_worktree()?;
        let button = |id: &'static str, label: &'static str, step: &'static str| {
            let line = popups::cherry_pick_step(&path, step);
            crate::button::button(id, crate::button::Kind::Normal, theme)
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_in_terminal(line.clone(), window, cx)
                }))
        };
        Some(
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .border_b_1()
                .border_color(theme.separator)
                .bg(theme.error.opacity(0.08))
                .text_sm()
                .child(
                    div().flex_1().min_w_0().text_color(theme.foreground).child(
                        "Cherry-pick stopped: fix the conflicts, stage them, then Continue.",
                    ),
                )
                .child(button("pick-continue", "Continue", "--continue"))
                .child(button("pick-skip", "Skip Commit", "--skip"))
                .child(button("pick-abort", "Abort", "--abort"))
                .into_any_element(),
        )
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, position)) = self.overlays.context_menu.take() else {
            return;
        };
        // A section's newest commit stands for it where one commit is meant.
        let target = match (target, command) {
            (
                Target::Commits {
                    commits,
                    section: true,
                    ..
                },
                Command::CheckoutIn(_) | Command::NewBranch | Command::NewWorktree,
            ) => match commits.last() {
                Some((commit, message)) => Target::Commit {
                    commit: commit.clone(),
                    message: message.clone(),
                },
                None => return,
            },
            (target, _) => target,
        };
        let picks = target.picks();
        if let Target::Group { remote } = target {
            let section = if remote {
                Section::Remote
            } else {
                Section::Local
            };
            self.attention_group(section, command, cx);
            return;
        }
        if let Target::File { name, path, .. } = &target {
            return self.file_command(name, path, command, cx);
        }
        if let Target::Facts { facts } = &target {
            let text = match command {
                Command::CopyFact(k) => facts.get(k).map(|(_, value)| value.clone()),
                _ => None,
            };
            if let Some(text) = text {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return;
        }
        let repo = self.repo_path.clone().unwrap_or_default();
        let (name, path, commit) = match &target {
            Target::Branch { name, commit, .. } => (Some(name.clone()), None, commit.clone()),
            Target::Commit { commit, .. } => (None, None, commit.clone()),
            Target::Remote {
                remote,
                branch,
                commit,
            } => (Some(format!("{remote}/{branch}")), None, commit.clone()),
            Target::Tag { name, commit } => (Some(name.clone()), None, commit.clone()),
            Target::Stash { name, id } => (Some(name.clone()), None, id.clone()),
            Target::Worktree {
                path,
                branch,
                commit,
                ..
            } => (branch.clone(), Some(path.clone()), commit.clone()),
            Target::Group { .. } | Target::File { .. } | Target::Facts { .. } => return,
            Target::Commits { .. } | Target::PickBranches { .. } => (None, None, String::new()),
        };
        match command {
            Command::CopyName
            | Command::CopyHash
            | Command::CopyShortHash
            | Command::CopyMessage
            | Command::CopyPath
            | Command::CopyHashes
            | Command::CopyMessages => {
                let text = copy_text(command, &target, name, path, commit, &picks);
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Command::DropCommits
            | Command::Squash
            | Command::Fixup
            | Command::Reword
            | Command::Edit
            | Command::MoveUp
            | Command::MoveDown
            | Command::RebaseHere
            | Command::CherryPick(_)
            | Command::CherryPickOnto(_) => self.history_command(command, &target, picks, cx),
            Command::Delete
            | Command::DeleteWithCommits
            | Command::DeleteTag
            | Command::DeleteRemote
            | Command::DropStash => self.delete_command(command, &target, &repo, name, window, cx),
            Command::RemoveWorktreeAndBranch => {
                if let (Some(path), Some(name)) = (path, name) {
                    self.remove_worktree(&target, &repo, path, Some(name), window, cx);
                }
            }
            Command::RemoveWorktree => {
                if let Some(path) = path {
                    self.remove_worktree(&target, &repo, path, None, window, cx);
                }
            }
            Command::Title | Command::Submenu(_) => {}
            Command::MergeHere => {
                let path = self
                    .current_worktree_path()
                    .or(self.repo_path.as_deref())
                    .map(str::to_string);
                if let (Some(path), Some(name)) = (path, &name) {
                    self.run_in_terminal(popups::merge(&path, name), window, cx);
                }
            }
            // The current worktree's branch into the one right-clicked: in
            // the worktree that has it checked out, else without checking
            // it out.
            Command::MergeInto => {
                let places = self.checkout_worktrees(&target);
                let from = places
                    .iter()
                    .find(|(_, place)| place.current)
                    .and_then(|(_, place)| place.branch.clone());
                let (Some(from), Some(into)) = (from, name) else {
                    return;
                };
                match places.iter().find(|(_, place)| place.has) {
                    Some((path, _)) => self.run_in_terminal(popups::merge(path, &from), window, cx),
                    None => self.merge_into_branch(into, from, cx),
                }
            }
            Command::CherryPickInto => {
                self.open_pick_branches(target.picked(), position, cx);
                return;
            }
            // Files only, handled above.
            Command::CopyRelativePath
            | Command::Open
            | Command::ShowFullFile
            | Command::CopyFact(_) => {}
            Command::OpenWithRecent(k) => {
                if let (Some(path), Some(command)) = (path, self.open_with.get(k).cloned()) {
                    self.run_in_terminal(popups::open_with(&command, &path), window, cx);
                    self.remember_open_with(&command);
                }
            }
            Command::RevealInFinder => {
                let opened = std::process::Command::new("open")
                    .arg("-R")
                    .arg(path.unwrap_or_default())
                    .spawn();
                if let Err(error) = opened {
                    self.error_message = Some(format!("Cannot open Finder: {error}"));
                }
            }
            Command::OpenWith => {
                if let Some(path) = path {
                    let last = self.open_with.first().cloned().unwrap_or_default();
                    self.show_prompt(PromptKind::OpenWith(path), last, window);
                }
            }
            Command::PullBranch => match &target {
                Target::Branch {
                    name,
                    upstream: Some((upstream, _)),
                    ..
                } => self.pull_branch(name.clone(), upstream.clone(), cx),
                // Checked out, it pulls in its worktree.
                Target::Worktree { path, .. } => self.pull_in(path.clone(), window, cx),
                _ => {}
            },
            Command::Rename => {
                if let Some(name) = name {
                    self.show_prompt(PromptKind::Rename(name.clone()), name, window);
                }
            }
            Command::NewWorktree => match &target {
                // By its name alone, git makes a local branch tracking it.
                Target::Branch { name, .. } | Target::Remote { branch: name, .. } => {
                    let path = popups::worktree_path(&repo, name);
                    self.show_prompt(PromptKind::WorktreeFor(name.clone()), path, window);
                }
                Target::Commit { .. } => {
                    let kind = PromptKind::NewBranch {
                        commit: commit.clone(),
                        worktree: true,
                    };
                    self.show_prompt(kind, name.unwrap_or_default(), window);
                }
                _ => {}
            },
            // A commit asks for a name.
            Command::NewBranch => {
                if let Target::Commit { .. } = &target {
                    let kind = PromptKind::NewBranch {
                        commit: commit.clone(),
                        worktree: false,
                    };
                    self.show_prompt(kind, name.unwrap_or_default(), window);
                }
            }
            Command::Uncommit(k) => {
                if let Some((path, _)) = self.checkout_worktrees(&target).get(k).cloned() {
                    self.run_in_terminal(popups::uncommit(&path), window, cx);
                }
            }
            Command::StashApply(k) | Command::StashPop(k) => {
                let pop = matches!(command, Command::StashPop(_));
                if let (Some(name), Some((path, _))) =
                    (name, self.checkout_worktrees(&target).get(k).cloned())
                {
                    self.run_in_terminal(popups::stash_apply(&path, &name, pop), window, cx);
                }
            }
            Command::StashWorktree => {
                if let Target::Stash { name, .. } = &target
                    && let Some(stash) = self.graph.stashes.iter().find(|s| s.name == *name)
                {
                    let kind = PromptKind::StashWorktree {
                        stash: stash.name.clone(),
                        base: stash.base.clone(),
                    };
                    self.show_prompt(kind, String::new(), window);
                }
            }
            Command::StashChanges => {
                if let Target::Worktree { path, .. } = &target {
                    self.open_stash_picker(path.clone(), window, cx);
                }
            }
            Command::SelectWorktree(k) => {
                let Some((path, _)) = self.checkout_worktrees(&target).get(k).cloned() else {
                    return;
                };
                let index = self
                    .graph
                    .nodes
                    .iter()
                    .position(|node| matches!(&node.tip, Revision::Worktree(p) if *p == path));
                if let Some(index) = index {
                    self.select_and_reveal(index, cx);
                }
            }
            Command::CheckoutIn(k) => {
                if let Some((path, _)) = self.checkout_worktrees(&target).get(k).cloned() {
                    self.check_out(&target, &path, cx);
                }
            }
            Command::Hide => self.hide_branch(&popups::attention_name(&target), cx),
            Command::FollowFilters => self.follow_filters(&popups::attention_name(&target), cx),
            Command::ToggleUpstream => {
                if let Some((name, shown)) = self.upstream_shown(&target) {
                    match (shown, self.attention.remotes) {
                        // Shown only as pinned, it goes back to the filters.
                        (true, false) => self.follow_filters(&name, cx),
                        (true, true) => self.hide_branch(&name, cx),
                        (false, _) => self.change_attention(
                            |attention| {
                                attention.hidden.retain(|hidden| *hidden != name);
                                if !attention.pinned.contains(&name) {
                                    attention.pinned.push(name.clone());
                                }
                            },
                            cx,
                        ),
                    }
                }
            }
            Command::ToggleChannel => {
                if let Some(name) = self.channel_name(&target) {
                    match self.graph.channels.contains(&name) {
                        true => self.remove_channel(&name, cx),
                        false => self.add_channel(&name, cx),
                    }
                }
            }
            Command::Pin => {
                let name = popups::attention_name(&target);
                self.change_attention(
                    |attention| {
                        attention.hidden.retain(|hidden| *hidden != name);
                        if !attention.pinned.contains(&name) {
                            attention.pinned.push(name.clone());
                        }
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// History changes from the context menu: at once when clean, else
    /// into the plan.
    fn history_command(
        &mut self,
        command: Command,
        target: &Target,
        picks: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::DropCommits => self.history_action(HistoryAction::Drop(picks), cx),
            Command::Squash => self.history_action(HistoryAction::Squash(picks), cx),
            Command::Fixup => self.history_action(HistoryAction::Fixup(picks), cx),
            Command::Reword | Command::Edit | Command::MoveUp | Command::MoveDown => {
                if let Some(commit) = picks.first().cloned() {
                    let action = match command {
                        Command::Reword => HistoryAction::Reword(commit),
                        Command::Edit => HistoryAction::Edit(commit),
                        Command::MoveUp => HistoryAction::MoveUp(commit),
                        _ => HistoryAction::MoveDown(commit),
                    };
                    self.history_action(action, cx);
                }
            }
            // The current worktree's branch, onto the commit or branch
            // right-clicked.
            Command::RebaseHere => {
                let path = self
                    .current_worktree_path()
                    .or(self.repo_path.as_deref())
                    .map(str::to_string);
                let base = match &target {
                    Target::Branch { name, .. } => Some(name.clone()),
                    _ => picks.first().cloned(),
                };
                if let (Some(path), Some(base)) = (path, base) {
                    let onto = wtf_core::plan::Onto::Worktree(path);
                    self.history_action(HistoryAction::Rebase { onto, base }, cx);
                }
            }
            // Worked out in the Rewrite tab first; nothing changes until Apply.
            Command::CherryPick(k) => {
                if let Some(path) = self.pick_places.get(k).and_then(|pick| pick.path.clone()) {
                    let action = HistoryAction::Pick {
                        onto: wtf_core::plan::Onto::Worktree(path),
                        commits: picks,
                    };
                    self.history_action(action, cx);
                }
            }
            Command::CherryPickOnto(k) => {
                if let Some(pick) = self.pick_branches.get(k) {
                    let branch = pick.place.name.clone();
                    let action = HistoryAction::Pick {
                        onto: wtf_core::plan::Onto::Branch(branch),
                        commits: picks,
                    };
                    self.history_action(action, cx);
                }
            }
            _ => {}
        }
    }

    /// Deletes from the context menu, each asked about first.
    fn delete_command(
        &mut self,
        command: Command,
        target: &Target,
        repo: &str,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::Delete => {
                if let Some(name) = name {
                    let (question, detail, command) = match self.lost_worktree(&name) {
                        Some(path) => (
                            format!("Delete branch {name} and its worktree?"),
                            format!(
                                "Its worktree's folder, {path}, is gone, but git keeps the \
                                 branch for it until the worktree is removed too. git \
                                 refuses to delete a branch that is not merged."
                            ),
                            popups::forget_worktree_then(
                                repo,
                                path,
                                popups::delete_branch(repo, &name),
                            ),
                        ),
                        None => (
                            format!("Delete branch {name}?"),
                            "git refuses to delete a branch that is not merged.".to_string(),
                            popups::delete_branch(repo, &name),
                        ),
                    };
                    self.confirm(question, &detail, "Delete", command, window, cx);
                }
            }
            Command::DropStash => {
                if let Some(name) = name {
                    self.confirm(
                        format!("Drop {name}?"),
                        "Its changes are gone once dropped.",
                        "Drop",
                        popups::stash_drop(repo, &name),
                        window,
                        cx,
                    );
                }
            }
            Command::DeleteWithCommits => {
                if let Some(name) = name {
                    let detail = "Nothing else grows from it and the main branch has not \
                                  merged it; its commits are lost unless they were pushed.";
                    let (question, detail, command) = match self.lost_worktree(&name) {
                        Some(path) => (
                            format!("Delete branch {name}, its commits and its worktree?"),
                            format!(
                                "{detail} Its worktree's folder, {path}, is gone; the \
                                 worktree is removed with it."
                            ),
                            popups::forget_worktree_then(
                                repo,
                                path,
                                popups::delete_branch_with_commits(repo, &name),
                            ),
                        ),
                        None => (
                            format!("Delete branch {name} and its commits?"),
                            detail.to_string(),
                            popups::delete_branch_with_commits(repo, &name),
                        ),
                    };
                    self.confirm(question, &detail, "Delete", command, window, cx);
                }
            }
            Command::DeleteTag => {
                if let Some(name) = name {
                    self.confirm(
                        format!("Delete tag {name}?"),
                        "Only this repository's tag goes; a pushed tag stays on its remote.",
                        "Delete",
                        popups::delete_tag(repo, &name),
                        window,
                        cx,
                    );
                }
            }
            Command::DeleteRemote => {
                if let Target::Remote { remote, branch, .. } = &target {
                    self.confirm(
                        format!("Delete {branch} on {remote}?"),
                        "This pushes the deletion: the branch goes from the shared repository for everyone.",
                        "Delete on Remote",
                        popups::delete_remote_branch(repo, remote, branch),
                        window,
                        cx,
                    );
                }
            }
            _ => {}
        }
    }

    /// Removes the worktree at `path`, deleting its `branch` too when one
    /// is given; asks first, and says what would be lost.
    fn remove_worktree(
        &mut self,
        target: &Target,
        repo: &str,
        path: String,
        branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let merged = matches!(
            target,
            Target::Worktree {
                leaf: Some(true),
                ..
            }
        );
        let gone = matches!(
            target,
            Target::Worktree {
                stale: true,
                leaf: None | Some(false),
                ..
            }
        );
        let (question, title, detail, action) = match &branch {
            Some(name) => (
                format!("Remove worktree {path} and delete branch {name}?"),
                format!(
                    "Remove worktree {} and delete branch {name}?",
                    folder(&path)
                ),
                match merged {
                    false if gone => {
                        "Its remote branch is gone, as after a pull request is merged. \
                         Commits kept only here are lost: a squashed or rebased merge \
                         has them in another form."
                    }
                    true => {
                        "The main branch has merged it, so no work is lost. git refuses to \
                         remove a worktree with uncommitted changes."
                    }
                    false => {
                        "Nothing else grows from this branch; its commits are lost unless \
                         they were pushed. git refuses to remove a worktree with uncommitted \
                         changes."
                    }
                },
                "Remove Both",
            ),
            None => (
                format!("Remove worktree {path}?"),
                format!("Remove worktree {}?", folder(&path)),
                "git refuses to remove a worktree with uncommitted changes.",
                "Remove",
            ),
        };
        let job = |force: bool| RemovalJob {
            repo: repo.to_string(),
            path: path.clone(),
            force,
            branch: branch.clone().map(|name| (name, merged)),
        };
        match wtf_core::force_removal_losses(&path) {
            Some(losses) if !losses.is_empty() => {
                self.confirm_losses(title, &path, losses, job(true), window, cx)
            }
            // With submodules and nothing to lose, forced, as git asks;
            // without, git says why it stays.
            losses => {
                self.confirm_removal(question, detail, action, job(losses.is_some()), window, cx)
            }
        }
    }

    /// Asks before running a command that changes the repository.
    fn confirm(
        &mut self,
        question: String,
        detail: &str,
        action: &str,
        line: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(detail),
            &[action, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |this, window, cx| {
                    this.run_in_terminal(line, window, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    /// Asks before removing a worktree with submodules, which git removes
    /// only forced, when forcing loses work: what, and Force Remove only
    /// once ticked as understood.
    fn confirm_losses(
        &mut self,
        question: String,
        path: &str,
        losses: Vec<(String, String)>,
        job: RemovalJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlays.force_removal = Some(ForceRemoval {
            question,
            path: path.to_string(),
            losses,
            job,
            sure: false,
        });
        self.overlays.force_focus.focus(window);
        cx.notify();
    }

    fn close_force_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.force_removal = None;
        self.focus.focus(window);
        cx.notify();
    }

    /// Removes the worktree, once ticked as understood.
    fn force_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removal) = self.overlays.force_removal.take_if(|removal| removal.sure) else {
            return;
        };
        self.close_force_removal(window, cx);
        self.start_removal(removal.job, cx);
    }

    /// Asks before removing a worktree, then removes it in the background.
    fn confirm_removal(
        &mut self,
        question: String,
        detail: &str,
        action: &str,
        job: RemovalJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(detail),
            &[action, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.start_removal(job, cx)).ok();
            }
        })
        .detach();
    }

    /// Removes a worktree, and its branch after, in the background: big
    /// ones take a while, so a panel shows how much of the folder is gone
    /// until it is, then the graph is read again.
    fn start_removal(&mut self, job: RemovalJob, cx: &mut Context<Self>) {
        let key = job.path.clone();
        self.start_job(key, false, vec![Step::Worktree(job)], Vec::new(), cx);
    }

    /// Deletes `steps` one after another in the background, so no two git
    /// commands meet over a lock, with a panel showing how far it has got;
    /// a step that fails leaves the rest to go. Then says what went and
    /// reads the graph again. `folders` are the worktree folders going,
    /// with their sizes, to say what was freed.
    fn start_job(
        &mut self,
        key: String,
        prune: bool,
        steps: Vec<Step>,
        folders: Vec<(String, u64)>,
        cx: &mut Context<Self>,
    ) {
        if steps.is_empty() || self.removals.iter().any(|removal| removal.key == key) {
            return;
        }
        let total = steps.len();
        let start = match prune {
            false => format!("▸ Removing {}", folder(&key)),
            true => format!(
                "▸ Pruning {total} item{}",
                if total == 1 { "" } else { "s" }
            ),
        };
        self.announce_job(start, true, cx);
        let progress = std::sync::Arc::new(std::sync::Mutex::new(JobProgress::default()));
        let run = cx.background_executor().spawn({
            let progress = progress.clone();
            async move {
                let set = |change: &dyn Fn(&mut JobProgress)| {
                    change(&mut progress.lock().unwrap_or_else(|error| error.into_inner()));
                };
                let mut errors = Vec::new();
                for (k, step) in steps.iter().enumerate() {
                    let cancelled = progress
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .cancelled;
                    if cancelled {
                        return (errors, Some(k));
                    }
                    set(&|progress| {
                        progress.done = k;
                        progress.current = step.name();
                        progress.census = None;
                    });
                    let result = match step {
                        Step::Worktree(job) => {
                            let census = std::sync::Arc::new(wtf_core::Census::of(&job.path));
                            set(&|progress| progress.census = Some(census.clone()));
                            let branch = job
                                .branch
                                .as_ref()
                                .map(|(name, merged)| (name.as_str(), *merged));
                            wtf_core::remove_worktree(&job.repo, &job.path, job.force, branch)
                        }
                        Step::Branch { repo, name, merged } => {
                            wtf_core::delete_branch(repo, name, *merged)
                        }
                        Step::Stash { repo, stash } => wtf_core::drop_stash(repo, stash),
                    };
                    if let Err(error) = result {
                        errors.push(message(error));
                    }
                }
                (errors, None)
            }
        });
        // Reads how far it has got until it is done.
        let ticker = cx.spawn({
            let key = key.clone();
            let progress = progress.clone();
            async move |this, cx| {
                loop {
                    cx.background_executor().timer(REMOVAL_TICK).await;
                    let progress = progress.clone();
                    let gone = cx
                        .background_executor()
                        .spawn(async move {
                            let (done, census) = {
                                let progress =
                                    progress.lock().unwrap_or_else(|error| error.into_inner());
                                (progress.done, progress.census.clone())
                            };
                            let part = census.map_or(0., |census| census.gone());
                            (done as f32 + part) / total as f32
                        })
                        .await;
                    let shown = this.update(cx, |this, cx| {
                        let removal = this.removals.iter_mut().find(|removal| removal.key == key);
                        let shown = removal.is_some();
                        if let Some(removal) = removal {
                            removal.gone = Some(gone);
                        }
                        cx.notify();
                        shown
                    });
                    if !shown.unwrap_or(false) {
                        break;
                    }
                }
            }
        });
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let (errors, stopped) = run.await;
                this.update(cx, |this, cx| {
                    let removal = this.removals.iter().position(|removal| removal.key == key);
                    if let Some(at) = removal {
                        let removal = this.removals.remove(at);
                        let took = removal.started.elapsed().as_secs();
                        let took = match took {
                            0..2 => String::new(),
                            _ => format!(" in {}", elapsed(took)),
                        };
                        let freed: Vec<u64> = folders
                            .iter()
                            .filter(|(path, _)| !std::path::Path::new(path).exists())
                            .map(|(_, size)| *size)
                            .collect();
                        let stopped = stopped.map(|done| {
                            format!("Prune stopped after {done} of {}", removal.total)
                        });
                        let text = match (removal.prune, freed.len()) {
                            _ if stopped.is_some() => match freed.len() {
                                0 => stopped.map(|text| format!("{text}{took}")),
                                n => stopped.map(|text| {
                                    format!(
                                        "{text}, freed {} ({n} worktree{}){took}",
                                        human_size(freed.iter().sum()),
                                        if n == 1 { "" } else { "s" }
                                    )
                                }),
                            },
                            (false, _) if errors.is_empty() => {
                                Some(format!("Removed {}{took}", folder(&key)))
                            }
                            (false, _) => None,
                            (true, 0) => Some(format!("Prune done{took}")),
                            (true, n) => Some(format!(
                                "Prune freed {} ({n} worktree{}){took}",
                                human_size(freed.iter().sum()),
                                if n == 1 { "" } else { "s" }
                            )),
                        };
                        match &text {
                            Some(text) => this.announce_job(format!("✓ {text}"), true, cx),
                            None => this.announce_job(
                                format!("✗ Removing {} failed{took}", folder(&key)),
                                false,
                                cx,
                            ),
                        }
                        if let Some(text) = text {
                            this.show_notice(text, Anchor::Terminal, cx);
                        }
                    }
                    // Asked for, a failure shows in the review area, as Git
                    // said it.
                    if !errors.is_empty() {
                        this.error_message = Some(errors.join("\n"));
                    }
                    this.start_refresh(cx);
                    cx.notify();
                })
                .ok();
            }
        });
        self.removals.push(Removal {
            key,
            prune,
            total,
            started: std::time::Instant::now(),
            progress,
            gone: None,
            _tasks: [task, ticker],
        });
        cx.notify();
    }

    /// Stops the removal or prune `key` once the step under way is done.
    fn cancel_job(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(removal) = self.removals.iter().find(|removal| removal.key == key) {
            removal
                .progress
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .cancelled = true;
            cx.notify();
        }
    }

    /// Says in the terminal, when it is open, that a job started or how it
    /// ended, after the commands it ran so far.
    pub(super) fn announce_job(&mut self, text: String, ok: bool, cx: &mut Context<Self>) {
        if !self.console_open(cx) {
            return;
        }
        self.sync_log(cx);
        let tone = match ok {
            true => console_view::Tone::Plain,
            false => console_view::Tone::Error,
        };
        let line = console_view::Line { text, tone };
        self.terminal
            .update(cx, |terminal, cx| terminal.announce(vec![line], cx));
    }

    /// Whether a pull, push or submodule update runs.
    fn timed_jobs(&self) -> bool {
        self.remotes.sync_task.is_some()
            || self.remotes.submodule_task.is_some()
            || self.branch_pull.is_some()
    }

    /// Redraws the activity panel often while a job of unknown length
    /// runs, until none does.
    pub(super) fn tick_activities(&mut self, cx: &mut Context<Self>) {
        if self.activity_tick.is_some() {
            return;
        }
        self.activity_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ACTIVITY_TICK).await;
                let going = this.update(cx, |this, cx| {
                    let going = this.timed_jobs();
                    if !going {
                        this.activity_tick = None;
                    }
                    cx.notify();
                    going
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Whether the card beside the strip's button `anchor` shows: a job
    /// from it runs, or how its last one ended is still said.
    pub(super) fn card_shown(&self, anchor: Anchor) -> bool {
        self.notice.as_ref().is_some_and(|(_, at)| *at == anchor)
            || (anchor == Anchor::Pull && self.pull_question.is_some())
            || self.activity_rows().iter().any(|row| row.anchor == anchor)
    }

    /// The cards' rows: pull or push, a submodule update, then removals
    /// and prunes.
    fn activity_rows(&self) -> Vec<ActivityRow> {
        let mut rows = Vec::new();
        let worktree = self.command_path();
        if let Some((push, args, started, _)) = &self.remotes.sync_task {
            let (doing, subcommands) = sync_doing(*push, args);
            rows.push(ActivityRow {
                anchor: match push {
                    true => Anchor::Push,
                    false => Anchor::Pull,
                },
                what: doing.to_string(),
                command: running_in(worktree.as_deref(), subcommands),
                started: *started,
                gone: None,
                cancel: None,
            });
        }
        if let Some((name, started, _)) = &self.branch_pull {
            rows.push(ActivityRow {
                anchor: Anchor::Pull,
                what: format!("Pulling {name}"),
                command: running_in(self.repo_path.as_deref(), &["fetch"]),
                started: *started,
                gone: None,
                cancel: None,
            });
        }
        if let Some((job, started, _)) = &self.remotes.submodule_task {
            rows.push(ActivityRow {
                anchor: Anchor::Submodules,
                what: super::submodule_words(job).0,
                command: running_in(worktree.as_deref(), &["submodule"]),
                started: *started,
                gone: None,
                cancel: None,
            });
        }
        for removal in &self.removals {
            let (done, current, cancelled) = {
                let progress = removal
                    .progress
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                (progress.done, progress.current.clone(), progress.cancelled)
            };
            rows.push(ActivityRow {
                anchor: Anchor::Terminal,
                what: match removal.prune {
                    _ if cancelled => format!("Stopping after {current}"),
                    false => format!("Removing {current}"),
                    true => format!(
                        "Pruning {} of {} · {current}",
                        (done + 1).min(removal.total),
                        removal.total
                    ),
                },
                command: None,
                started: removal.started,
                gone: Some(removal.gone.unwrap_or(0.)),
                cancel: (!cancelled && done + 1 < removal.total).then(|| removal.key.clone()),
            });
        }
        rows
    }

    /// The jobs started from the strip's button `anchor`, each with what
    /// it runs, its time and a bar: filling as a removal goes, or moving
    /// while a job that cannot tell how far it has got runs. It stands to
    /// the left of the button, over the terminal when that is open.
    pub(super) fn activity_card(
        &self,
        anchor: Anchor,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rows: Vec<ActivityRow> = self
            .activity_rows()
            .into_iter()
            .filter(|row| row.anchor == anchor)
            .collect();
        // How the last job from this button ended, until it fades.
        let notice = self
            .notice
            .as_ref()
            .filter(|(_, at)| *at == anchor)
            .map(|(text, _)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child(text.clone()))
                    .child(
                        div()
                            .id("notice-close")
                            .flex_none()
                            .px(px(4.))
                            .text_color(theme.secondary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child("×"),
                    )
            });
        // A pull git refused as the branch and its remote diverged: how to
        // pull it instead, asked here until answered.
        let question = self
            .pull_question
            .clone()
            .filter(|_| anchor == Anchor::Pull);
        let question = question.map(|path| {
            let (ahead, behind) = self.counts_at(&path);
            let pull = |id: &'static str, label: &'static str, args: &'static [&'static str]| {
                let path = path.clone();
                crate::button::button(id, crate::button::Kind::Normal, theme)
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_sync(false, args, path.clone(), window, cx);
                    }))
            };
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("The branch and its remote have diverged"),
                        )
                        .child(
                            div()
                                .id("pull-question-close")
                                .flex_none()
                                .px(px(4.))
                                .text_color(theme.secondary)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pull_question = None;
                                    cx.notify();
                                }))
                                .child("×"),
                        ),
                )
                .child(div().text_color(theme.secondary).child(format!(
                    "The branch has {ahead} commit(s) the remote does not, and the remote \
                     {behind} it does not. Rebase puts yours on top of the remote's; Merge \
                     joins both with a merge commit."
                )))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(pull("pull-rebase", "Rebase", &["pull", "--rebase"]))
                        .child(pull("pull-merge", "Merge", &["pull", "--no-rebase"])),
                )
        });
        if rows.is_empty() && notice.is_none() && question.is_none() {
            return None;
        }
        let rows = rows.into_iter().enumerate().map(|(k, row)| {
            let took = elapsed(row.started.elapsed().as_secs());
            let status = match row.gone {
                Some(gone) => format!("{:.0}% · {took}", gone * 100.),
                None => took,
            };
            let fill = match row.gone {
                Some(gone) => div()
                    .h_full()
                    .rounded_full()
                    .bg(theme.accent)
                    .w(px(REMOVAL_BAR * gone.clamp(0., 1.)))
                    .into_any_element(),
                None => {
                    let width = REMOVAL_BAR * 0.3;
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .rounded_full()
                        .bg(theme.accent)
                        .w(px(width))
                        .with_animation(
                            SharedString::from(format!("sweep-{anchor:?}-{k}")),
                            Animation::new(SWEEP).repeat(),
                            move |bar, phase| bar.left(px(phase * (REMOVAL_BAR + width) - width)),
                        )
                        .into_any_element()
                }
            };
            let bar = div()
                .relative()
                .overflow_hidden()
                .w(px(REMOVAL_BAR))
                .h(px(4.))
                .rounded_full()
                .bg(theme.foreground.opacity(0.12))
                .child(fill);
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex_1().truncate().child(row.what))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.secondary)
                                .child(status),
                        )
                        .children(row.cancel.map(|key| {
                            div()
                                .id(SharedString::from(format!("cancel-{anchor:?}-{k}")))
                                .flex_none()
                                .text_xs()
                                .text_color(theme.secondary)
                                .cursor_pointer()
                                .hover(|style| style.text_color(theme.foreground))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_job(&key, cx);
                                }))
                                .child("Cancel")
                        })),
                )
                .children(row.command.map(|command| {
                    div()
                        .truncate()
                        .text_xs()
                        .font_family(preferences::code_font())
                        .text_color(theme.secondary)
                        .child(command)
                }))
                .child(div().pt(px(2.)).child(bar))
        });
        let card = div()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(10.))
            // As wide as its bars, wider for a long notice, wrapping past
            // that.
            .min_w(px(REMOVAL_BAR + 28.))
            .max_w(px(NOTICE_WIDTH))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(8.))
            .map(|card| floating(card, theme))
            .text_sm()
            .children(rows)
            .children(notice)
            .children(question);
        // Its foot beside Terminal's in the strip, so it never runs off the
        // window's bottom; under Pull, Push or Submodules in the corner,
        // their right edges level.
        let (corner, at, offset) = match anchor {
            Anchor::Terminal => (
                gpui::Corner::BottomRight,
                div().absolute().left_0().bottom_0(),
                point(px(-8.), px(0.)),
            ),
            _ => (
                gpui::Corner::TopRight,
                div().absolute().right_0().bottom_0(),
                point(px(0.), px(4.)),
            ),
        };
        Some(
            at.child(
                deferred(
                    anchored()
                        .anchor(corner)
                        .offset(offset)
                        .snap_to_window_with_margin(px(8.))
                        .child(card),
                )
                .with_priority(1),
            )
            .into_any_element(),
        )
    }

    fn force_removal_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_force_removal(window, cx),
            "space" => {
                if let Some(removal) = &mut self.overlays.force_removal {
                    removal.sure = !removal.sure;
                }
                cx.notify();
            }
            "enter" => self.force_remove(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The dialog that asks before a forced removal: what goes, each
    /// submodule on a line, a tick to say so, then Cancel or Force Remove.
    pub(super) fn force_removal_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const SHOWN: usize = 8;
        let removal = self.overlays.force_removal.as_ref()?;
        let sure = removal.sure;
        let code = |text: String| {
            div()
                .font_family(preferences::code_font())
                .font_weight(preferences::code_weight())
                .child(text)
        };
        let losses = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.error.opacity(0.35))
            .bg(theme.error.opacity(0.08))
            .children(removal.losses.iter().take(SHOWN).map(|(place, what)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(code(place.clone()).flex_1().min_w_0().truncate())
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.error)
                            .child(what.clone()),
                    )
            }))
            .when(removal.losses.len() > SHOWN, |losses| {
                losses.child(
                    div()
                        .text_color(theme.secondary)
                        .child(format!("and {} more", removal.losses.len() - SHOWN)),
                )
            });
        let tick = div()
            .id("force-removal-sure")
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(removal) = &mut this.overlays.force_removal {
                    removal.sure = !removal.sure;
                }
                cx.notify();
            }))
            .child(attention_checkbox(
                "force-removal-box",
                Some(sure),
                true,
                theme,
            ))
            .child("I understand this work is lost for good");
        let force = crate::button::button("force-remove", crate::button::Kind::Danger, theme)
            .child("Force Remove")
            .when(!sure, |button| button.opacity(0.4).cursor_default())
            .on_click(cx.listener(|this, _, window, cx| this.force_remove(window, cx)));
        let cancel = crate::button::button("force-cancel", crate::button::Kind::Normal, theme)
            .child("Cancel")
            .on_click(cx.listener(|this, _, window, cx| this.close_force_removal(window, cx)));
        let panel = div()
            .id("force-removal")
            .track_focus(&self.overlays.force_focus)
            .on_key_down(cx.listener(Self::force_removal_key))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .map(|panel| dialog_chrome(panel, FORCE_WIDTH, theme, window))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(removal.question.clone()),
                    )
                    .child(
                        code(popups::tilde(&removal.path))
                            .text_xs()
                            .text_color(theme.secondary),
                    ),
            )
            .child(div().text_color(theme.secondary).child(
                "It has submodules, so git removes it only with --force, \
                     and that deletes this work with it:",
            ))
            .child(losses)
            .child(tick)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(cancel)
                    .child(force),
            )
            // A click anywhere else cancels, as Esc does.
            .on_mouse_down_out(
                cx.listener(|this, _, window, cx| this.close_force_removal(window, cx)),
            );
        Some(dialog_overlay(panel, FORCE_WIDTH, 80., window))
    }

    /// Types a command into the terminal, opening the dock to show it.
    /// Merges `from` into `into`, a branch no worktree has checked out,
    /// without checking it out; a conflict changes nothing and says where.
    fn merge_into_branch(&mut self, into: String, from: String, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path.clone() else {
            return;
        };
        let run = cx.background_executor().spawn({
            let (into, from) = (into.clone(), from.clone());
            async move { wtf_core::merge_into_branch(&repo, &into, &from) }
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                let text = match result {
                    Ok(true) => format!("Merged {from} into {into}"),
                    Ok(false) => format!("{into} has {from} already"),
                    Err(error) => message(error),
                };
                this.show_toast(text, None, cx);
                this.start_refresh(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn run_in_terminal(
        &mut self,
        line: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.console_open(cx) {
            self.toggle_console(window, cx);
        }
        self.terminal
            .update(cx, |terminal, cx| terminal.run(&line, cx));
    }

    /// Lists what looks stale, worktrees, branches and stashes, merged
    /// branches ticked to go.
    pub(super) fn open_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.prune.list = Some(self.prune_items());
        self.overlays.prune.focus.focus(window);
        self.measure_prune_worktrees(cx);
        cx.notify();
    }

    /// The folders of the worktrees the prune dialog offers.
    fn prune_paths(&self) -> Vec<(String, String)> {
        self.overlays
            .prune
            .list
            .iter()
            .flatten()
            .filter(|item| item.kind == PruneKind::Worktree)
            .filter_map(|item| match &self.prune_worktree(&item.name)?.tip {
                Revision::Worktree(path) => Some((item.name.clone(), path.clone())),
                Revision::Commit(_) => None,
            })
            .collect()
    }

    /// Measures each offered worktree's folder on disk, one after another,
    /// for the dialog to say what deleting it frees.
    fn measure_prune_worktrees(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .prune_paths()
            .into_iter()
            .map(|(_, path)| path)
            .filter(|path| !self.overlays.prune.sizes.contains_key(path))
            .collect();
        cx.spawn(async move |this, cx| {
            for path in paths {
                let measured = path.clone();
                let size = cx
                    .background_executor()
                    .spawn(async move { folder_size(&measured) })
                    .await;
                let Some(size) = size else {
                    continue;
                };
                if this
                    .update(cx, |this, cx| {
                        this.overlays.prune.sizes.insert(path, size);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// The size on disk of a ticked worktree's folder, once measured.
    fn prune_size(&self, name: &str) -> Option<u64> {
        let path = match &self.prune_worktree(name)?.tip {
            Revision::Worktree(path) => path,
            Revision::Commit(_) => return None,
        };
        self.overlays.prune.sizes.get(path).copied()
    }

    /// Shows how a job ended in the card beside the strip's button
    /// `anchor` that started it, for a while.
    pub(super) fn show_notice(&mut self, text: String, anchor: Anchor, cx: &mut Context<Self>) {
        self.notice = Some((text, anchor));
        self.notice_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// What the prune dialog offers, in its sections' order: worktrees with
    /// their branches, branches alone, then stashes; each with whether it
    /// starts ticked. Merged branches start ticked; the rest, idle or with a
    /// gone remote, may still hold work, and stashes are work set aside, so
    /// they wait to be ticked.
    pub(super) fn prune_items(&self) -> Vec<PruneItem> {
        let status_of = |name: &str| {
            let branch = self.graph.branches.iter().find(|b| b.name == name);
            let has = |reason: &str| branch.is_some_and(|b| b.stale.iter().any(|r| r == reason));
            let gone = has("remote gone") || has("worktree gone");
            match (branch, has("merged"), gone) {
                (_, true, _) => PruneStatus::Merged,
                // A branch that is no more is as gone as its remote one.
                (None, _, _) | (_, _, true) => PruneStatus::Gone,
                _ => PruneStatus::Idle,
            }
        };
        let mut items: Vec<PruneItem> = self
            .graph
            .branches
            .iter()
            .filter(|branch| !branch.remote && !branch.unrelated && branch.name != self.graph.main)
            .filter(|branch| graph_view::stale_note(&self.graph, &branch.name).is_some())
            // The main worktree never goes, nor, while it holds it, its branch.
            .filter(|branch| !self.in_main_worktree(&branch.name))
            .map(|branch| {
                let status = status_of(&branch.name);
                PruneItem {
                    kind: match self.prune_worktree(&branch.name).is_some()
                        || branch.lost_worktree.is_some()
                    {
                        true => PruneKind::Worktree,
                        false => PruneKind::Branch,
                    },
                    name: branch.name.clone(),
                    status,
                    on: status == PruneStatus::Merged,
                    time: branch.time,
                }
            })
            .collect();
        // A stash goes by its age alone: its branch merged or gone says
        // nothing of whether its changes were ever committed.
        let now = now_seconds();
        let idle = i64::from(
            self.graph
                .idle_days
                .unwrap_or(preferences::DEFAULT_IDLE_DAYS),
        ) * 86_400;
        items.extend(self.graph.stashes.iter().map(|stash| {
            let status = match now - stash.time >= idle {
                true => PruneStatus::Idle,
                false => PruneStatus::Recent,
            };
            PruneItem {
                kind: PruneKind::Stash,
                name: stash.name.clone(),
                status,
                on: false,
                time: stash.time,
            }
        }));
        // Merged first, then gone, idle and recent; in each, worktrees,
        // branches, then stashes; in a group, the one left alone longest
        // first.
        items.sort_by_key(|item| (item.status, item.kind, item.time));
        items
    }

    /// The prune list again, as the graph now reads, keeping what was
    /// ticked or cleared by hand: after its idle time changes.
    pub(super) fn refresh_prune_items(&mut self) {
        let Some(old) = self.overlays.prune.list.take() else {
            return;
        };
        let mut items = self.prune_items();
        for item in &mut items {
            if let Some(was) = old
                .iter()
                .find(|was| (was.kind, &was.name) == (item.kind, &item.name))
            {
                item.on = was.on;
            }
        }
        self.overlays.prune.list = Some(items);
    }

    /// How long until a branch is idle, in the prune dialog, as Settings
    /// show it: kept as this repository's own when changed here.
    fn prune_idle_row(&self, theme: &Theme, _: &mut Context<Self>) -> Option<AnyElement> {
        let repo = self.repo_path.as_deref()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_xs()
                .child(div().text_color(theme.secondary).child("Idle after"))
                .child(preferences::idle_days_control(repo, theme))
                .into_any_element(),
        )
    }

    /// The worktree that has a branch the prune dialog offers checked out.
    fn prune_worktree(&self, name: &str) -> Option<&wtf_core::GraphNode> {
        self.graph.nodes.iter().find(|node| {
            node.kind == wtf_core::NodeKind::Uncommitted && node.branch.as_deref() == Some(name)
        })
    }

    /// The folder, now gone, of a worktree git still holds a branch the
    /// prune dialog offers for: removed with the branch, as git asks.
    pub(super) fn lost_worktree(&self, name: &str) -> Option<&str> {
        self.graph
            .branches
            .iter()
            .find(|branch| branch.name == name && !branch.remote)?
            .lost_worktree
            .as_deref()
    }

    /// Whether the branch is checked out in the repository's own folder,
    /// which git cannot remove.
    fn in_main_worktree(&self, name: &str) -> bool {
        matches!(
            self.prune_worktree(name).map(|node| &node.tip),
            Some(Revision::Worktree(path)) if self.graph.main_worktree.as_deref() == Some(path.as_str())
        )
    }

    fn close_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.prune.list = None;
        self.focus.focus(window);
        cx.notify();
    }

    /// Deletes what is ticked, in the terminal: each worktree, then its
    /// branch, a merged one as git checks it, others with their commits;
    /// then the stashes, the last first, so the others keep their names.
    /// One that fails leaves the rest to go on.
    fn run_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(list), Some(repo)) = (self.overlays.prune.list.take(), self.repo_path.clone())
        else {
            return;
        };
        let ticked: Vec<PruneItem> = list.into_iter().filter(|item| item.on).collect();
        // The worktree folders going, with their sizes, to say what is freed.
        let folders: Vec<(String, u64)> = ticked
            .iter()
            .filter(|item| item.kind == PruneKind::Worktree)
            .filter_map(|item| {
                let size = self.prune_size(&item.name).unwrap_or(0);
                match &self.prune_worktree(&item.name)?.tip {
                    Revision::Worktree(path) => Some((path.clone(), size)),
                    Revision::Commit(_) => None,
                }
            })
            .collect();
        let mut steps: Vec<Step> = ticked
            .iter()
            .filter(|item| item.kind != PruneKind::Stash)
            .filter_map(|item| {
                let name = &item.name;
                let branch = self.graph.branches.iter().find(|b| b.name == *name)?;
                let merged = branch.stale.iter().any(|reason| reason == "merged");
                Some(match self.prune_worktree(name).map(|node| &node.tip) {
                    // Forced only when that loses nothing; else git says
                    // why it stays.
                    Some(Revision::Worktree(path)) => Step::Worktree(RemovalJob {
                        repo: repo.clone(),
                        path: path.clone(),
                        force: wtf_core::force_removal_safe(path),
                        branch: Some((name.clone(), merged)),
                    }),
                    // Its folder gone, git only forgets the worktree: nothing
                    // is lost by forcing it.
                    _ => match &branch.lost_worktree {
                        Some(path) => Step::Worktree(RemovalJob {
                            repo: repo.clone(),
                            path: path.clone(),
                            force: true,
                            branch: Some((name.clone(), merged)),
                        }),
                        None => Step::Branch {
                            repo: repo.clone(),
                            name: name.clone(),
                            merged,
                        },
                    },
                })
            })
            .collect();
        // The newest last, so each drop leaves the others' names as they were.
        let mut stashes: Vec<&str> = ticked
            .iter()
            .filter(|item| item.kind == PruneKind::Stash)
            .map(|item| item.name.as_str())
            .collect();
        stashes.sort_by_key(|name| std::cmp::Reverse(stash_index(name)));
        steps.extend(stashes.into_iter().map(|name| Step::Stash {
            repo: repo.clone(),
            stash: name.to_string(),
        }));
        self.focus.focus(window);
        self.start_job(format!("prune {repo}"), true, steps, folders, cx);
        cx.notify();
    }

    fn prune_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_prune(window, cx),
            "enter" => self.run_prune(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The prune list: each stale branch with why, ticked to go, and a button
    /// that deletes the ticked ones.
    /// A prune dialog section's heading, folding its section on a click;
    /// its checkbox ticks all its rows, or clears them when all are.
    #[allow(clippy::too_many_arguments)]
    fn prune_header(
        &self,
        fold: PruneFold,
        title: String,
        count: String,
        top: bool,
        group: Vec<usize>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folded = self.overlays.prune.folds.contains(&fold);
        let list = self.overlays.prune.list.as_deref().unwrap_or_default();
        let picked = group
            .iter()
            .filter(|&&k| list.get(k).is_some_and(|item| item.on))
            .count();
        let state = match picked {
            0 => Some(false),
            n if n == group.len() => Some(true),
            _ => None,
        };
        let checkbox = (!group.is_empty()).then(|| {
            attention_checkbox(
                SharedString::from(format!("prune-all-{fold:?}")),
                state,
                true,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let on = state != Some(true);
                if let Some(list) = this.overlays.prune.list.as_mut() {
                    for &k in &group {
                        if let Some(item) = list.get_mut(k) {
                            item.on = on;
                        }
                    }
                }
                cx.notify();
            }))
        });
        let kind_level = fold.1.is_none();
        div()
            .id(SharedString::from(format!("prune-fold-{fold:?}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .pt(px(match (kind_level, top) {
                (true, true) => 0.,
                (true, false) => 10.,
                (false, _) => 4.,
            }))
            .pb(px(2.))
            .pl(px(if kind_level { 2. } else { 16. }))
            .pr(px(8.))
            .text_xs()
            .cursor_pointer()
            .when(kind_level, |header| {
                header
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
            })
            .when(!kind_level, |header| header.text_color(theme.secondary))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.overlays.prune.folds.remove(&fold) {
                    this.overlays.prune.folds.insert(fold);
                }
                cx.notify();
            }))
            .child(panel_chevron(!folded, theme))
            .child(div().flex_1().child(title))
            .child(div().text_color(theme.secondary).child(count))
            .children(checkbox)
            .into_any_element()
    }

    /// A row of the prune dialog, ticked or not by a click: a worktree by
    /// its folder with its branch beside it, a branch by its name, a stash
    /// by what it says with the branch it was made on; why it looks stale,
    /// or for a stash its place and age, after.
    fn prune_row(&self, k: usize, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self
            .overlays
            .prune
            .list
            .as_ref()
            .and_then(|list| list.get(k))
        else {
            return div().into_any_element();
        };
        let (name, on) = (&item.name, item.on);
        let (title, beside, note) = match item.kind {
            PruneKind::Stash => {
                let stash = self.graph.stashes.iter().find(|stash| stash.name == *name);
                match stash {
                    Some(stash) => (
                        stash_words(&stash.message),
                        Some(stash.branch.clone().unwrap_or_else(|| "detached".into())),
                        format!("{} · {}", name, short_age(stash.time, now)),
                    ),
                    None => (name.clone(), None, String::new()),
                }
            }
            kind => {
                let note = graph_view::stale_note(&self.graph, name).unwrap_or_default();
                match self
                    .prune_worktree(name)
                    .filter(|_| kind == PruneKind::Worktree)
                {
                    // A worktree says how much room its folder takes.
                    Some(node) => {
                        let size = self
                            .prune_size(name)
                            .map_or("measuring…".to_string(), human_size);
                        let note = match note.is_empty() {
                            true => size,
                            false => format!("{size} · {note}"),
                        };
                        (
                            graph_view::worktree_label(node, WorktreeNames::Folder),
                            Some(name.clone()),
                            note,
                        )
                    }
                    // A worktree whose folder is gone: its folder's name,
                    // and its note says it is gone.
                    None => match self
                        .lost_worktree(name)
                        .filter(|_| kind == PruneKind::Worktree)
                    {
                        Some(path) => (folder(path).to_string(), Some(name.clone()), note),
                        None => (name.clone(), None, note),
                    },
                }
            }
        };
        div()
            .id(("prune", k))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .pl(px(34.))
            .pr(px(8.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|row| row.bg(theme.selection.opacity(0.5)))
            .when(!on, |row| row.text_color(theme.secondary))
            // The row shows it in the graph, as the attention panel's do;
            // its checkbox ticks it.
            .on_click(cx.listener(move |this, _, _, cx| this.reveal_prune_item(k, cx)))
            .child(div().min_w_0().truncate().child(title))
            .children(beside.map(|beside| {
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(theme.tag_background)
                    .text_xs()
                    .child(beside)
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.secondary)
                    .italic()
                    .child(note),
            )
            // At the row's end, as in the attention panel.
            .child(
                attention_checkbox(("prune-check", k), Some(on), true, theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(item) = this
                            .overlays
                            .prune
                            .list
                            .as_mut()
                            .and_then(|list| list.get_mut(k))
                        {
                            item.on = !item.on;
                            cx.notify();
                        }
                    }),
                ),
            )
            .into_any_element()
    }

    /// Shows a prune item in the graph: its worktree's or branch's node;
    /// for a branch attention leaves out, its last commit, where the graph
    /// has it or else on its own; for a stash, the commit it was made on.
    fn reveal_prune_item(&mut self, k: usize, cx: &mut Context<Self>) {
        let Some(item) = self
            .overlays
            .prune
            .list
            .as_ref()
            .and_then(|list| list.get(k))
        else {
            return;
        };
        let (name, kind) = (item.name.clone(), item.kind);
        let branch = self
            .graph
            .branches
            .iter()
            .find(|branch| branch.name == name && !branch.remote);
        let commit = match (kind, branch) {
            (PruneKind::Stash, _) => self
                .graph
                .stashes
                .iter()
                .find(|stash| stash.name == name)
                .map(|stash| stash.base.clone()),
            (_, Some(branch)) if branch.shown || branch.worktree => {
                return self.reveal_branch(&name, cx);
            }
            (_, branch) => branch.map(|branch| branch.commit.clone()),
        };
        if let Some(commit) = commit {
            self.reveal_commit(commit, cx);
        }
    }

    /// Moves the prune dialog after the mouse while its title is held.
    fn drag_prune(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((start, moved)) = self.overlays.prune.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.overlays.prune.drag = None;
            return;
        }
        self.overlays.prune.moved = point(
            moved.x + event.position.x - start.x,
            moved.y + event.position.y - start.y,
        );
        cx.notify();
    }

    pub(super) fn prune_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.overlays.prune.list.as_ref()?;
        let ticked = list.iter().filter(|item| item.on).count();
        // What deleting frees: the ticked worktrees' folders, as measured.
        let freed: u64 = list
            .iter()
            .filter(|item| item.on && item.kind == PruneKind::Worktree)
            .filter_map(|item| self.prune_size(&item.name))
            .sum();
        let delete_label = match freed {
            0 => format!("Delete {ticked}"),
            bytes => format!("Delete {ticked} · frees {}", human_size(bytes)),
        };
        let now = now_seconds();
        // A heading for each status with anything in it, and under it one
        // for each kind; each folds with a click, as the attention panel's
        // do.
        let mut rows: Vec<AnyElement> = Vec::new();
        let statuses = [
            PruneStatus::Merged,
            PruneStatus::Gone,
            PruneStatus::Idle,
            PruneStatus::Recent,
        ];
        for status in statuses {
            let of_status: Vec<usize> = (0..list.len())
                .filter(|&k| list[k].status == status)
                .collect();
            if of_status.is_empty() {
                continue;
            }
            let picked = of_status.iter().filter(|&&k| list[k].on).count();
            let title = match status {
                PruneStatus::Merged => "Merged",
                PruneStatus::Gone => "Gone from the remote",
                PruneStatus::Idle => "Idle",
                PruneStatus::Recent => "Recent",
            };
            let count = match picked {
                0 => of_status.len().to_string(),
                picked => format!("{picked} of {}", of_status.len()),
            };
            rows.push(self.prune_header(
                (status, None),
                title.to_string(),
                count,
                rows.is_empty(),
                of_status.clone(),
                theme,
                cx,
            ));
            if self.overlays.prune.folds.contains(&(status, None)) {
                continue;
            }
            for kind in [PruneKind::Worktree, PruneKind::Branch, PruneKind::Stash] {
                let of_kind: Vec<usize> = of_status
                    .iter()
                    .copied()
                    .filter(|&k| list[k].kind == kind)
                    .collect();
                if of_kind.is_empty() {
                    continue;
                }
                let title = match kind {
                    PruneKind::Worktree => "Worktrees, with their branches",
                    PruneKind::Branch => "Branches",
                    PruneKind::Stash => "Stashes",
                };
                rows.push(self.prune_header(
                    (status, Some(kind)),
                    title.to_string(),
                    of_kind.len().to_string(),
                    false,
                    of_kind.clone(),
                    theme,
                    cx,
                ));
                if self.overlays.prune.folds.contains(&(status, Some(kind))) {
                    continue;
                }
                rows.extend(
                    of_kind
                        .into_iter()
                        .map(|k| self.prune_row(k, now, theme, cx)),
                );
            }
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .py(px(2.))
                    .text_xs()
                    .italic()
                    .text_color(theme.secondary)
                    .child("Nothing looks stale: no merged, gone or idle worktrees, branches or stashes.")
                    .into_any_element(),
            );
        }
        let button = |id: &'static str, label: String| {
            crate::button::button(id, crate::button::Kind::Normal, theme)
                .px(px(12.))
                .child(label)
        };
        let panel = div()
            .id("prune-panel")
            .track_focus(&self.overlays.prune.focus)
            .on_key_down(cx.listener(Self::prune_key))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .map(|panel| dialog_chrome(panel, GOTO_WIDTH, theme, window))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_prune(window, cx)))
            // A drag follows the mouse over the dialog and its backdrop alike.
            .on_mouse_move(cx.listener(Self::drag_prune))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.overlays.prune.drag = None),
            )
            // The title drags the dialog aside, to see the graph under it.
            .child(
                div()
                    .cursor(CursorStyle::OpenHand)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.overlays.prune.drag =
                                Some((event.position, this.overlays.prune.moved));
                        }),
                    )
                    .child("Prune stale worktrees, branches and stashes"),
            )
            .child(div().text_xs().text_color(theme.secondary).child(
                "Tick what goes. Worktrees go first, then their branches: merged ones as \
                 git checks them, others with their commits. Stashes are dropped.",
            ))
            .children(self.prune_idle_row(theme, cx))
            .child(
                div()
                    .id("prune-list")
                    .flex()
                    .flex_col()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    // What counts as merged: the repository's channels.
                    .child(
                        button("prune-channels", "Channels…".to_string()).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.close_prune(window, cx);
                                if let Some(repo) = this.repo_path.clone() {
                                    preferences::open_channels(repo, cx);
                                }
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        button("prune-cancel", "Cancel".to_string()).on_click(
                            cx.listener(|this, _, window, cx| this.close_prune(window, cx)),
                        ),
                    )
                    .when(ticked > 0, |buttons| {
                        buttons.child(
                            crate::button::button("prune-run", crate::button::Kind::Danger, theme)
                                .px(px(12.))
                                .child(delete_label.clone())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.run_prune(window, cx)),
                                ),
                        )
                    }),
            );
        let backdrop = |backdrop: Stateful<gpui::Div>| {
            backdrop
                .on_mouse_move(cx.listener(Self::drag_prune))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.overlays.prune.drag = None),
                )
        };
        Some(moved_dialog_overlay(
            panel,
            GOTO_WIDTH,
            60.,
            self.overlays.prune.moved,
            backdrop,
            window,
        ))
    }

    /// Asks for a command to open a worktree with, the last one offered:
    /// worktree node `node`, or the one selected, or the repository's.
    pub(super) fn open_worktree_with(
        &mut self,
        node: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = node.or_else(|| match self.selected_nodes[..] {
            [selected] => Some(selected),
            _ => None,
        });
        let path = node
            .and_then(|node| match &self.graph.nodes.get(node)?.tip {
                Revision::Worktree(path) => Some(path.clone()),
                Revision::Commit(_) => None,
            })
            .or_else(|| self.repo_path.clone());
        if let Some(path) = path {
            let last = self.open_with.first().cloned().unwrap_or_default();
            self.show_prompt(PromptKind::OpenWith(path), last, window);
            cx.notify();
        }
    }

    /// Notes what the palette ran, for the top of its list next time.
    fn remember_palette_run(&mut self, kind: &str, what: &str) {
        popups::remember(&mut self.palette_recent, &format!("{kind}\t{what}"));
        recent::save_list("palette-recent", &self.palette_recent);
    }

    /// What Go To picked lately in this repository, newest first, as
    /// `goto::recent_key` writes it.
    fn goto_recent_here(&self) -> Vec<String> {
        let repo = self.repo_path.as_deref().unwrap_or_default();
        self.goto_recent
            .iter()
            .filter_map(|known| known.strip_prefix(repo)?.strip_prefix('\u{1f}'))
            .map(str::to_string)
            .collect()
    }

    /// Notes what Go To picked, for the top of its list next time.
    fn remember_goto(&mut self, entry: &goto::Entry) {
        let (Some(repo), Some(key)) = (&self.repo_path, goto::recent_key(entry)) else {
            return;
        };
        crate::recent::put_first(
            &mut self.goto_recent,
            &format!("{repo}\u{1f}{key}"),
            GOTO_RECENT_KEPT,
        );
        recent::save_list("goto-recent", &self.goto_recent);
    }

    fn remember_open_with(&mut self, command: &str) {
        popups::remember(&mut self.open_with, command);
        recent::save_list("open-with", &self.open_with);
    }

    /// The worktree the palette runs commands on: the selected one, or
    /// the repository's.
    pub(super) fn command_path(&self) -> Option<String> {
        self.current_worktree_path()
            .map(str::to_string)
            .or_else(|| self.repo_path.clone())
    }

    /// What the picker lists for its query. Go To: the places it matches.
    /// The palette: the commands it matches and those run before on the
    /// worktree; with ⌥ held, the query itself run on the worktree.
    fn goto_found(&self, window: &Window) -> Vec<goto::Entry> {
        let Some(Goto { query, palette, .. }) = &self.overlays.goto else {
            return Vec::new();
        };
        let query = query.text();
        if !*palette {
            // The places picked lately in this repository come first, as
            // many as Settings ask.
            let entries = goto::recent_first(
                goto::entries(&self.graph, self.worktree_names),
                &self.goto_recent_here(),
                preferences::goto_recent(),
            );
            return goto::filter(&entries, query).into_iter().cloned().collect();
        }
        let path = self.command_path();
        if window.modifiers().alt && !query.trim().is_empty() {
            return path
                .map(|path| goto::shell_entry(query, &path))
                .into_iter()
                .collect();
        }
        // The last few run come first, the app's commands and the shell's
        // alike, as many as Settings ask; then the app's commands, then the
        // shell's run before, for a search to find.
        let app = palette::entries(window);
        let mut top: Vec<goto::Entry> = Vec::new();
        for run in self
            .palette_recent
            .iter()
            .take(preferences::palette_recent())
        {
            match run.split_once('\t') {
                Some(("app", name)) => {
                    top.extend(app.iter().find(|entry| entry.label == name).cloned())
                }
                Some(("sh", command)) => {
                    top.extend(path.as_ref().map(|path| goto::shell_entry(command, path)))
                }
                _ => {}
            }
        }
        let shown = |entry: &goto::Entry| top.iter().any(|run| run.label == entry.label);
        let rest_app: Vec<goto::Entry> = app.iter().filter(|e| !shown(e)).cloned().collect();
        let rest_shell: Vec<goto::Entry> = path
            .iter()
            .flat_map(|path| {
                self.shell_commands
                    .iter()
                    .map(move |command| goto::shell_entry(command, path))
            })
            .filter(|entry| !shown(entry))
            .collect();
        let entries: Vec<goto::Entry> = top.into_iter().chain(rest_app).chain(rest_shell).collect();
        goto::filter(&entries, query).into_iter().cloned().collect()
    }

    pub(super) fn open_goto(&mut self, palette: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.goto = Some(Goto {
            query: Default::default(),
            highlighted: 0,
            palette,
        });
        self.overlays.goto_focus.focus(window);
        cx.notify();
    }

    fn close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.goto = None;
        self.focus.focus(window);
        cx.notify();
    }

    /// Jumps to a picked place: a worktree's or branch's node, or a commit.
    fn pick_goto(&mut self, entry: goto::Entry, window: &mut Window, cx: &mut Context<Self>) {
        self.close_goto(window, cx);
        if entry.kind == goto::Kind::Command {
            if let Some((name, action)) = palette::commands().into_iter().nth(entry.node) {
                self.remember_palette_run("app", name);
                window.dispatch_action(action, cx);
            }
            return;
        }
        if let Some((command, path)) = &entry.run {
            // Run in the terminal without opening the dock over the review.
            let line = popups::run_in(command, path);
            self.terminal
                .update(cx, |terminal, cx| terminal.run(&line, cx));
            popups::remember(&mut self.shell_commands, command);
            recent::save_list("commands", &self.shell_commands);
            self.remember_palette_run("sh", command);
            return;
        }
        self.remember_goto(&entry);
        if entry.kind == goto::Kind::Hidden {
            return self.show_hidden_branch(&entry.label, cx);
        }
        match entry.commit {
            Some(commit) => self.select_commit(entry.node, commit, cx),
            None => self.select_and_reveal(entry.node, cx),
        }
    }

    fn goto_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.goto_found(window);
        let path = self.command_path();
        let completions = std::mem::take(&mut self.completions);
        let Some(Goto {
            query,
            highlighted,
            palette,
        }) = &mut self.overlays.goto
        else {
            return;
        };
        let keystroke = &event.keystroke;
        let found = entries.len();
        match keystroke.key.as_str() {
            "escape" => return self.close_goto(window, cx),
            // In the palette, Tab completes a file name in the worktree.
            "tab" if *palette && !query.text().trim().is_empty() => {
                let Some(path) = path else { return };
                let (completed, matches) = goto::complete(query.text(), |folder| {
                    std::fs::read_dir(Path::new(&path).join(folder))
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|entry| {
                            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
                            (entry.file_name().to_string_lossy().into_owned(), folder)
                        })
                        .collect()
                });
                // A second Tab with nothing more to add keeps the choices shown.
                self.completions = match matches.is_empty() && completed == query.text() {
                    true => completions,
                    false => matches,
                };
                if completed != query.text() {
                    *highlighted = 0;
                    query.edit.set_text(completed);
                }
            }
            "enter" => {
                // Holding ⌥ can shorten the list under the highlight.
                let picked = entries
                    .get((*highlighted).min(found.saturating_sub(1)))
                    .cloned();
                // ⌘↩ on a worktree opens it with a command instead.
                let open_with = keystroke.modifiers.platform;
                match picked {
                    Some(entry) if open_with && entry.kind == goto::Kind::Worktree => {
                        self.close_goto(window, cx);
                        self.open_worktree_with(Some(entry.node), window, cx);
                    }
                    Some(entry) => self.pick_goto(entry, window, cx),
                    None => {}
                }
                return;
            }
            // Only the rows shown can be highlighted.
            "down" => *highlighted = (*highlighted + 1).min(found.min(GOTO_ROWS).saturating_sub(1)),
            "up" => {
                let last = found.min(GOTO_ROWS).saturating_sub(1);
                *highlighted = (*highlighted).min(last).saturating_sub(1);
            }
            // A changed query lists from its best match again.
            _ => {
                let before = query.text().to_string();
                if !query.key(keystroke, cx) {
                    return;
                }
                if query.text() != before {
                    *highlighted = 0;
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The Go To picker: a query above the worktrees, branches and commits
    /// it matches.
    pub(super) fn goto_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Goto {
            query,
            highlighted,
            palette: commands,
        } = self.overlays.goto.as_ref()?;
        let found = self.goto_found(window);
        let highlighted = &(*highlighted).min(found.len().saturating_sub(1));
        let running = *commands && window.modifiers().alt && !query.text().trim().is_empty();
        let now = now_seconds();
        let input = query.render(
            "goto-text",
            if *commands {
                "Run a command"
            } else {
                "Go to a worktree, branch or commit"
            },
            true,
            true,
            Vec::new(),
            &self.overlays.goto_focus,
            theme,
            |this: &mut Self| this.overlays.goto.as_mut().map(|goto| &mut goto.query),
            cx,
        );
        let rows = found.iter().take(GOTO_ROWS).enumerate().map(|(k, entry)| {
            let (icon, kind) = match entry.kind {
                goto::Kind::Worktree => ("▣", "worktree · ⌘↩ open with"),
                goto::Kind::Shell => ("$", "run in terminal"),
                goto::Kind::Branch => ("⎇", "branch"),
                goto::Kind::Hidden => ("⎇", "hidden branch · shows it"),
                goto::Kind::Commit => ("●", "commit"),
                goto::Kind::Command => ("›", ""),
            };
            let picked = entry.clone();
            div()
                .id(("goto", k))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .px(px(10.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(k == *highlighted, |row| row.bg(theme.selection))
                .hover(|row| row.bg(theme.selection.opacity(0.5)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick_goto(picked.clone(), window, cx)
                }))
                .child(div().w(px(14.)).text_color(theme.secondary).child(icon))
                .child(div().min_w_0().truncate().child(entry.label.clone()))
                .child(match entry.kind {
                    // A command's folder keeps its end in view: one too long
                    // is cut from the start, against the right edge.
                    goto::Kind::Shell => div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .justify_end()
                        .overflow_hidden()
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(
                            div()
                                .flex_none()
                                .whitespace_nowrap()
                                .child(entry.detail.clone()),
                        ),
                    _ => div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(entry.detail.clone()),
                })
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(match entry.time {
                            0 => kind.to_string(),
                            time => format!("{kind} · {}", short_age(time, now)),
                        }),
                )
        });
        let panel = div()
            .id("goto-panel")
            .occlude()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .map(|panel| dialog_chrome(panel, GOTO_WIDTH, theme, window))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_goto(window, cx)))
            .child(
                div()
                    .id("goto-input")
                    .track_focus(&self.overlays.goto_focus)
                    .on_key_down(cx.listener(Self::goto_key))
                    // Holding ⌥ turns the query into a command to run.
                    .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.accent)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(input),
            )
            .children(rows)
            .when(found.is_empty(), |panel| {
                panel.child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .text_color(theme.secondary)
                        .child("Nothing matches"),
                )
            })
            .when(*commands, |panel| {
                let path = self.command_path().unwrap_or_default();
                let worktree = path
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default();
                let hint = match (running, query.text().trim()) {
                    _ if !self.completions.is_empty() => self.completions.join("   "),
                    (true, _) => format!(
                        "↩ runs it in {} · ⇥ completes file names",
                        popups::tilde(&path)
                    ),
                    (false, "") => {
                        format!("Type a shell command and hold ⌥ to run it in {worktree}")
                    }
                    (false, query) => {
                        format!("Hold ⌥ to run “{query}” in {worktree} · ⇥ completes file names")
                    }
                };
                panel.child(
                    div()
                        .mt(px(2.))
                        .pt(px(6.))
                        .px(px(10.))
                        .border_t_1()
                        .border_color(theme.separator)
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(hint),
                )
            });
        Some(dialog_overlay(panel, GOTO_WIDTH, 60., window))
    }

    pub(super) fn show_prompt(&mut self, kind: PromptKind, input: String, window: &mut Window) {
        self.overlays.prompt = Some(Prompt {
            kind,
            field: crate::text_field::Field::new(crate::line_edit::LineEdit::new(input)),
        });
        self.overlays.prompt_focus.focus(window);
        self.overlays.caret_on = true;
        self.overlays.blink_task = None;
    }

    /// Blinks the prompt's caret, as text fields' carets do, while the
    /// prompt is open; typing shows it again at once.
    pub(super) fn blink(&mut self, cx: &mut Context<Self>) {
        if self.overlays.blink_task.is_some() {
            return;
        }
        self.overlays.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CARET_BLINK).await;
                let open = this.update(cx, |this, cx| {
                    this.overlays.caret_on = !this.overlays.caret_on;
                    cx.notify();
                    this.overlays.prompt.is_some() || this.plan_editing()
                });
                if !open.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    fn close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.prompt = None;
        self.overlays.blink_task = None;
        self.focus.focus(window);
        cx.notify();
    }

    fn prompt_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &mut self.overlays.prompt else {
            return;
        };
        let keystroke = &event.keystroke;
        match keystroke.key.as_str() {
            "enter" => self.submit_prompt(window, cx),
            "escape" => self.close_prompt(window, cx),
            _ if prompt.field.key(keystroke, cx) => {
                // The caret stays lit while typing, and blinks from there.
                self.overlays.caret_on = true;
                self.overlays.blink_task = None;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.overlays.prompt.take() else {
            return;
        };
        self.focus.focus(window);
        self.overlays.blink_task = None;
        let input = prompt.field.text().trim().to_string();
        if input.is_empty() {
            return;
        }
        let repo = self.repo_path.clone().unwrap_or_default();
        match prompt.kind {
            PromptKind::Rename(old) if old != input => {
                self.run_in_terminal(popups::rename_branch(&repo, &old, &input), window, cx);
                // Pins and hides follow the branch to its new name.
                self.change_attention(
                    |attention| {
                        for name in attention.pinned.iter_mut().chain(&mut attention.hidden) {
                            if *name == old {
                                *name = input.clone();
                            }
                        }
                    },
                    cx,
                );
            }
            PromptKind::Rename(_) => {}
            PromptKind::OpenWith(path) => {
                self.run_in_terminal(popups::open_with(&input, &path), window, cx);
                self.remember_open_with(&input);
            }
            PromptKind::StashWorktree { stash, base } => {
                let path = popups::worktree_path(&repo, &input);
                let line = popups::stash_worktree(&repo, &path, &input, &base, &stash);
                self.run_in_terminal(line, window, cx);
            }
            PromptKind::WorktreeFor(branch) => {
                self.run_in_terminal(popups::add_worktree(&repo, &input, &branch), window, cx);
            }
            PromptKind::NewBranch {
                commit,
                worktree: false,
            } => self.run_in_terminal(popups::new_branch(&repo, &input, &commit), window, cx),
            PromptKind::NewBranch {
                commit,
                worktree: true,
            } => {
                let path = popups::worktree_path(&repo, &input);
                let line = popups::add_worktree_at(&repo, &path, &input, &commit);
                self.run_in_terminal(line, window, cx);
            }
        }
    }

    /// The menu for a changed file: its path in the repository and where it
    /// is in the worktree the diff is of, or the tab's own.
    pub(super) fn file_target(&self, index: usize) -> Option<Target> {
        self.path_target(self.files.get(index)?.path())
    }

    /// Opens a changed file from its worktree, as its menu's Open does, when
    /// it is there.
    pub(super) fn open_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Target::File {
            name,
            path,
            exists: true,
            ..
        }) = self.file_target(index)
        {
            self.file_command(&name, &path, Command::Open, cx);
        }
    }

    /// The menu for a file or folder by its path in the repository, as
    /// `file_target`'s: it opens in the worktree reviewed, or for a commit
    /// the one with its branch checked out.
    pub(super) fn path_target(&self, name: &str) -> Option<Target> {
        let name = name.trim_end_matches('/').to_string();
        let root = match &self.range {
            Some((_, Revision::Worktree(path))) => Some(path.clone()),
            Some((_, Revision::Commit(id))) => self.worktree_of_commit(id),
            None => self
                .current_worktree_path()
                .map(str::to_string)
                .or_else(|| self.repo_path.clone()),
        };
        let path = root.as_ref().map(|root| Path::new(root).join(&name));
        Some(Target::File {
            worktree: root.as_deref().map(workspace::folder_name),
            exists: path.as_ref().is_some_and(|path| path.exists()),
            path: path.map_or_else(String::new, |path| path.to_string_lossy().into_owned()),
            name,
        })
    }

    /// The worktree with the branch of commit `id` checked out, where its
    /// files are on disk, as that worktree has them now: one whose branch
    /// ends at the commit's node, else one growing straight from it.
    fn worktree_of_commit(&self, id: &str) -> Option<String> {
        let nodes = &self.graph.nodes;
        let at = nodes
            .iter()
            .position(|node| node.commits.iter().any(|commit| commit.id == id))?;
        let worktrees = || {
            nodes.iter().filter_map(|node| match &node.tip {
                Revision::Worktree(path) if node.kind == wtf_core::NodeKind::Uncommitted => {
                    Some((node, path))
                }
                _ => None,
            })
        };
        let named = worktrees().find(|(node, _)| {
            node.branch
                .as_ref()
                .is_some_and(|branch| nodes[at].refs.contains(branch))
        });
        named
            .or_else(|| worktrees().find(|(node, _)| node.parents.contains(&at)))
            .map(|(_, path)| path.clone())
    }

    fn file_command(&mut self, name: &str, path: &str, command: Command, cx: &mut Context<Self>) {
        let copy = |text: String, cx: &mut Context<Self>| {
            cx.write_to_clipboard(ClipboardItem::new_string(text))
        };
        let open = |args: &[&str]| std::process::Command::new("open").args(args).spawn();
        let opened = match command {
            Command::CopyName => return copy(file_name(name), cx),
            Command::CopyRelativePath => return copy(name.to_string(), cx),
            Command::CopyPath => return copy(path.to_string(), cx),
            Command::ShowFullFile => return self.open_in_tree(name.to_string(), cx),
            Command::Open if path.is_empty() => return,
            Command::Open => open(&[path]),
            Command::RevealInFinder => open(&["-R", path]),
            _ => return,
        };
        if let Err(error) = opened {
            self.error_message = Some(format!("Cannot open {name}: {error}"));
            cx.notify();
        }
    }

    /// The name a branch would be a channel by: a local branch's, or a remote
    /// one's without its remote. Never the main branch, always one.
    fn channel_name(&self, target: &Target) -> Option<String> {
        let name = match target {
            Target::Branch { name, .. } => name,
            Target::Remote { branch, .. } => branch,
            _ => return None,
        };
        (*name != self.graph.main).then(|| name.clone())
    }

    /// The remote branch a branch or worktree's branch tracks, and whether
    /// the graph shows it.
    fn upstream_shown(&self, target: &Target) -> Option<(String, bool)> {
        let (Target::Branch { upstream, .. } | Target::Worktree { upstream, .. }) = target else {
            return None;
        };
        let (name, _) = upstream.clone()?;
        let remote = self
            .graph
            .branches
            .iter()
            .find(|branch| branch.name == name && branch.remote)?;
        Some((name, remote.shown))
    }

    /// The menu's channel item for a branch, if it offers one.
    fn channel_label(&self, target: &Target) -> Option<&'static str> {
        let name = self.channel_name(target)?;
        let patterns = &self.graph.channels;
        if patterns.contains(&name) {
            Some("Stop Treating as Channel")
        } else if patterns
            .iter()
            .any(|pattern| wtf_core::glob(pattern, &name))
        {
            None
        } else {
            Some("Treat as Channel")
        }
    }

    /// Checks `target` out in the worktree at `path`: a commit detached, a
    /// branch by its name.
    fn check_out(&mut self, target: &Target, path: &str, cx: &mut Context<Self>) {
        let (to, detach) = match target {
            Target::Commit { commit, .. } => (commit.clone(), true),
            // By its name alone, git makes a local branch tracking it.
            Target::Remote { branch, .. } => (branch.clone(), false),
            Target::Branch { name, .. } => (name.clone(), false),
            _ => return,
        };
        let path = path.to_string();
        let run = cx
            .background_executor()
            .spawn(async move { wtf_core::switch(&path, &to, detach) });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                // Refused, changes in the way most often: the terminal opens,
                // where what git said shows in full.
                if result.is_err() {
                    this.terminal.update(cx, |terminal, _| terminal.open = true);
                }
                this.after_change(result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Checks `target` out in the current worktree, as a double click on a
    /// label or a commit does; nothing when it is already there.
    pub fn check_out_here(&mut self, target: &Target, cx: &mut Context<Self>) {
        let Some(here) = self.command_path() else {
            return;
        };
        let here = here.trim_end_matches('/');
        let found = self
            .checkout_worktrees(target)
            .into_iter()
            // Not one with the branch already.
            .find(|(path, place)| path.trim_end_matches('/') == here && !place.has);
        if let Some((path, _)) = found {
            self.check_out(target, &path, cx);
        }
    }

    /// The worktrees a menu sends commands to, the current one first, each
    /// by its folder; for a branch, marked where it is checked out already,
    /// for a commit, where it is HEAD.
    fn checkout_worktrees(&self, target: &Target) -> Vec<(String, popups::Place)> {
        let name = match target {
            Target::Branch { name, .. } => Some(name),
            Target::Worktree {
                branch: Some(name), ..
            } => Some(name),
            Target::Stash { .. }
            | Target::Commit { .. }
            | Target::Commits { .. }
            | Target::Remote { .. } => None,
            _ => return Vec::new(),
        };
        let current = self
            .current_worktree_path()
            .or(self.repo_path.as_deref())
            .map(|path| path.trim_end_matches('/').to_string());
        let mut places: Vec<(String, popups::Place)> = self
            .graph
            .nodes
            .iter()
            .filter(|node| node.kind == wtf_core::NodeKind::Uncommitted)
            .filter_map(|node| match &node.tip {
                Revision::Worktree(path) => {
                    let is_current = current.as_deref() == Some(path.trim_end_matches('/'));
                    let has = match (name, target) {
                        (Some(_), _) => node.branch.as_ref() == name,
                        (None, Target::Commit { commit, .. }) => node.base.as_ref() == Some(commit),
                        (None, _) => false,
                    };
                    let mut place =
                        popups::Place::new(&crate::workspace::folder_name(path), is_current, has);
                    place.branch = node.branch.clone();
                    place.main = self.graph.main_worktree.as_deref() == Some(path.as_str());
                    Some((path.clone(), place))
                }
                Revision::Commit(_) => None,
            })
            .collect();
        places.sort_by_key(|(_, place)| !place.current);
        places
    }

    /// The colors of the branches `label` names, as the graph draws them:
    /// none for a release line or one not drawn.
    fn branch_colors(&self, label: &popups::Label, theme: &Theme) -> Vec<Option<gpui::Hsla>> {
        label
            .branches
            .iter()
            .map(|name| {
                let node =
                    self.graph.nodes.iter().find(|node| {
                        node.branch.as_ref() == Some(name) || node.refs.contains(name)
                    })?;
                match node.kind == wtf_core::NodeKind::History || node.channel {
                    true => None,
                    false => Some(theme.lanes[node.lane % theme.lanes.len()]),
                }
            })
            .collect()
    }

    pub(super) fn context_menu_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (target, position) = self.overlays.context_menu.as_ref()?;
        let main = self.graph.main.as_str();
        // A menu taller than the window scrolls.
        let tallest = window.viewport_size().height - px(16.);
        let panel = |id: &'static str| {
            div()
                .id(id)
                // A click on an item stays in the menu, off what is under it.
                .occlude()
                .flex()
                .flex_col()
                .min_w(px(220.))
                .max_h(tallest)
                .overflow_y_scroll()
                // As Zed's: items sit inside the edge, separators run to it.
                .p(px(4.))
                .rounded(px(8.))
                .map(|panel| floating(panel, theme))
                .text_sm()
        };
        let mut menu = panel("context-menu");
        let name = popups::attention_name(target);
        let shown = self
            .graph
            .branches
            .iter()
            .find(|branch| branch.name == name)
            .is_none_or(|branch| branch.shown);
        let worktrees: Vec<popups::Place> = self
            .checkout_worktrees(target)
            .into_iter()
            .map(|(_, place)| place)
            .collect();
        let overridden =
            self.attention.pinned.contains(&name) || self.attention.hidden.contains(&name);
        let mut items = popups::commands(
            target,
            main,
            self.graph.main_worktree.as_deref(),
            &self.open_with,
            shown,
            overridden,
            &worktrees,
            &match target {
                Target::PickBranches { .. } => &self.pick_branches,
                _ => &self.pick_places,
            }
            .iter()
            .map(|pick| pick.place.clone())
            .collect::<Vec<_>>(),
        );
        // A branch becomes a channel by its name, next to what attention
        // makes of it; one a wider pattern names already offers nothing.
        if let Some(label) = self.channel_label(target) {
            let at = items
                .iter()
                .position(|item| {
                    matches!(
                        item,
                        Some((Command::Hide | Command::Pin | Command::FollowFilters, _))
                    )
                })
                .map_or(items.len(), |at| at + 1);
            let label = popups::Label {
                text: label.to_string(),
                place: None,
                danger: false,
                disabled: false,
                branches: Vec::new(),
            };
            items.insert(at, Some((Command::ToggleChannel, label)));
        }
        // The remote branch it tracks shows in the graph or hides, after
        // Pull when there is one.
        if let Some((name, shown)) = self.upstream_shown(target) {
            let at = items
                .iter()
                .position(|item| matches!(item, Some((Command::PullBranch, _))))
                .map_or(0, |at| at + 1);
            let label = popups::Label {
                text: match shown {
                    true => format!("Hide {name}"),
                    false => format!("Show {name}"),
                },
                place: None,
                danger: false,
                disabled: false,
                branches: Vec::new(),
            };
            items.insert(at, Some((Command::ToggleUpstream, label)));
        }
        // Long runs into each worktree open beside the menu.
        let (items, runs) = popups::fold_worktrees(items, popups::MENU_WORKTREES);
        for (k, item) in items.into_iter().enumerate() {
            menu = match item {
                None => menu.child(div().h(px(1.)).my(px(4.)).mx(px(-4.)).bg(theme.separator)),
                // The first line names what the menu acts on, quietly.
                Some((Command::Title, label)) => menu.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_xs()
                        .text_color(theme.secondary)
                        .truncate()
                        .child(label.text),
                ),
                Some((command, label)) => {
                    menu.child(self.context_item(k, command, &label, target, theme, cx))
                }
            };
        }
        let submenu = self
            .overlays
            .context_submenu
            .and_then(|open| Some((open, runs.get(open)?)))
            .map(|(open, run)| {
                let mut sub = panel("context-submenu");
                for (k, (command, label)) in run.iter().enumerate() {
                    let k = 1000 * (open + 1) + k;
                    sub = sub.child(self.context_item(k, *command, label, target, theme, cx));
                }
                sub
            });
        // Both columns are the menu: a click outside them closes it.
        let menu = div()
            .flex()
            .items_start()
            .gap(px(2.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.overlays.context_menu = None;
                this.overlays.context_submenu = None;
                cx.notify();
            }))
            .child(menu)
            .children(submenu);
        Some(
            deferred(anchored().position(*position).snap_to_window().child(menu))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// One of the context menu's items, the `k`-th: greyed when it cannot
    /// be done; one that folds a run opens it beside the menu.
    fn context_item(
        &self,
        k: usize,
        command: Command,
        label: &popups::Label,
        target: &Target,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = div()
            .id(("context-item", k))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.));
        // Greyed, it says why it cannot be done, and does nothing.
        if label.disabled {
            return item
                .opacity(0.45)
                .child(menu_label(
                    label,
                    None,
                    &self.branch_colors(label, theme),
                    theme,
                ))
                .into_any_element();
        }
        // What a cherry-pick would do there, once worked out.
        let pick_hint = |pick: Option<&PickPlace>| {
            pick.map(|pick| pick.hint.clone().unwrap_or_else(|| "…".to_string()))
        };
        let hint = match command {
            Command::CherryPick(k) => pick_hint(self.pick_places.get(k)),
            Command::CherryPickOnto(k) => pick_hint(self.pick_branches.get(k)),
            Command::Submenu(_) => Some("›".to_string()),
            _ => copy_hint(target, command),
        };
        let open = match command {
            Command::Submenu(run) => Some(run),
            _ => None,
        };
        let opened = open.is_some() && self.overlays.context_submenu == open;
        item.hover(|item| item.bg(theme.selection))
            .when(opened, |item| item.bg(theme.selection))
            .cursor_pointer()
            // In the menu itself, the pointer opens a run or leaves it.
            .when(k < 1000, |item| {
                item.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.overlays.context_submenu != open {
                        this.overlays.context_submenu = open;
                        cx.notify();
                    }
                }))
            })
            .on_click(cx.listener(move |this, _, window, cx| match open {
                Some(_) => {
                    this.overlays.context_submenu = open;
                    cx.notify();
                }
                None => {
                    this.overlays.context_submenu = None;
                    this.run_command(command, window, cx)
                }
            }))
            .child(menu_label(
                label,
                hint,
                &self.branch_colors(label, theme),
                theme,
            ))
            .into_any_element()
    }

    pub(super) fn prompt_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.overlays.prompt.as_ref()?;
        let title = match &prompt.kind {
            PromptKind::Rename(name) => format!("Rename branch {name}"),
            PromptKind::OpenWith(_) => {
                "Open worktree with a command; its path is appended".to_string()
            }
            PromptKind::WorktreeFor(branch) => format!("New worktree for {branch} at"),
            PromptKind::StashWorktree { stash, .. } => {
                format!("New worktree with {stash}, on a new branch named")
            }
            PromptKind::NewBranch {
                commit,
                worktree: false,
            } => format!("New branch at {}", &commit[..commit.len().min(7)]),
            PromptKind::NewBranch {
                commit,
                worktree: true,
            } => format!(
                "New worktree at {} on a new branch named",
                popups::short_hash(commit)
            ),
        };
        let hint = "Enter to run in the terminal · Esc to cancel";
        let panel = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .map(|panel| dialog_chrome(panel, PROMPT_WIDTH, theme, window))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .id("prompt-input")
                    .track_focus(&self.overlays.prompt_focus)
                    .on_key_down(cx.listener(Self::prompt_key))
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme.accent)
                    .font_family(preferences::code_font())
                    .font_weight(preferences::code_weight())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(prompt.field.render(
                        "prompt-text",
                        "",
                        true,
                        self.overlays.caret_on,
                        Vec::new(),
                        &self.overlays.prompt_focus,
                        theme,
                        |this: &mut Self| {
                            this.overlays
                                .prompt
                                .as_mut()
                                .map(|prompt| &mut prompt.field)
                        },
                        cx,
                    )),
            )
            .child(div().text_xs().text_color(theme.secondary).child(hint))
            // A click anywhere else closes it, as Esc does.
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_prompt(window, cx)));
        Some(dialog_overlay(panel, PROMPT_WIDTH, 80., window))
    }

    pub(super) fn open_stash_picker(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlays.stash_picker = Some((path, 0));
        self.overlays.stash_focus.focus(window);
        cx.notify();
    }

    fn close_stash_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlays.stash_picker = None;
        self.focus.focus(window);
        cx.notify();
    }

    /// A row of the Stash picker taken: the first runs the stash with the
    /// flags on, the others turn their flag on or off.
    fn pick_stash_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _)) = self.overlays.stash_picker.clone() else {
            return;
        };
        if row == 0 {
            let flags: Vec<&str> = popups::STASH_FLAGS
                .iter()
                .zip(self.overlays.stash_flags)
                .filter(|(_, on)| *on)
                .map(|((flag, _), _)| *flag)
                .collect();
            self.close_stash_picker(window, cx);
            self.expect_stash();
            self.run_in_terminal(popups::stash_with(&path, &flags), window, cx);
            return;
        }
        if let Some(flag) = self.overlays.stash_flags.get_mut(row - 1) {
            *flag = !*flag;
        }
        if let Some((_, highlighted)) = &mut self.overlays.stash_picker {
            *highlighted = row;
        }
        cx.notify();
    }

    fn stash_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, highlighted)) = &mut self.overlays.stash_picker else {
            return;
        };
        let rows = popups::STASH_FLAGS.len() + 1;
        match event.keystroke.key.as_str() {
            "escape" => return self.close_stash_picker(window, cx),
            "enter" => {
                let row = *highlighted;
                return self.pick_stash_row(row, window, cx);
            }
            "down" => *highlighted = (*highlighted + 1).min(rows - 1),
            "up" => *highlighted = highlighted.saturating_sub(1),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The Stash picker, as Sublime Merge's: `stash` to run, then its flags
    /// to turn on or off, each with what it does.
    pub(super) fn stash_picker_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (path, highlighted) = self.overlays.stash_picker.as_ref()?;
        let highlighted = *highlighted;
        let folder = crate::workspace::folder_name(path);
        let row = |k: usize, cx: &mut Context<Self>| {
            div()
                .id(("stash-row", k))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .px(px(10.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(k == highlighted, |row| row.bg(theme.selection))
                .hover(|row| row.bg(theme.selection.opacity(0.5)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.pick_stash_row(k, window, cx)),
                )
        };
        let mut rows = vec![
            row(0, cx)
                .child(div().w(px(14.)))
                .child(div().italic().child("stash"))
                .child(div().flex_1())
                .child(
                    div()
                        .text_xs()
                        .italic()
                        .text_color(theme.secondary)
                        .child(format!("Select to run in {folder}")),
                ),
        ];
        for (k, (flag, about)) in popups::STASH_FLAGS.iter().enumerate() {
            rows.push(
                row(k + 1, cx)
                    .child(div().w(px(14.)).text_color(theme.accent).child(
                        if self.overlays.stash_flags[k] {
                            "✓"
                        } else {
                            ""
                        },
                    ))
                    .child(
                        div()
                            .font_family(preferences::code_font())
                            .font_weight(preferences::code_weight())
                            .child(*flag),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .italic()
                            .text_color(theme.secondary)
                            .child(*about),
                    ),
            );
        }
        let panel = div()
            .id("stash-picker")
            .track_focus(&self.overlays.stash_focus)
            .on_key_down(cx.listener(Self::stash_key))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.))
            .map(|panel| dialog_chrome(panel, GOTO_WIDTH, theme, window))
            .on_mouse_down_out(
                cx.listener(|this, _, window, cx| this.close_stash_picker(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .pb(px(6.))
                    .mb(px(2.))
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .px(px(6.))
                            .rounded(px(4.))
                            .bg(theme.selection)
                            .child("Stash"),
                    )
                    .child(div().text_color(theme.secondary).child("Choose flags")),
            )
            .children(rows);
        Some(dialog_overlay(panel, GOTO_WIDTH, 60., window))
    }
}

/// The text a Copy command of the context menu puts on the clipboard.
fn copy_text(
    command: Command,
    target: &Target,
    name: Option<String>,
    path: Option<String>,
    commit: String,
    picks: &[String],
) -> Option<String> {
    match command {
        Command::CopyName => Some(name.unwrap_or_default()),
        Command::CopyHash => Some(commit),
        Command::CopyShortHash => Some(popups::short_hash(&commit)),
        Command::CopyMessage => match target {
            Target::Commit { message, .. } => Some(message.clone()),
            _ => None,
        },
        Command::CopyPath => Some(path.unwrap_or_default()),
        Command::CopyHashes => Some(picks.join("\n")),
        Command::CopyMessages => match target {
            Target::Commits { commits, .. } => {
                let firsts: Vec<&str> = commits
                    .iter()
                    .map(|(_, message)| message.lines().next().unwrap_or_default())
                    .collect();
                Some(firsts.join("\n"))
            }
            _ => None,
        },
        _ => None,
    }
}

/// A dialog's chrome: a rounded, shadowed column `width` wide, or as wide
/// as the window allows.
fn dialog_chrome<E: Styled>(panel: E, width: f32, theme: &Theme, window: &Window) -> E {
    panel
        .w(px(dialog_width(width, window)))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.separator)
        .bg(theme.background)
        .shadow_lg()
        .text_sm()
}

/// Shows a dialog centred `top` below the window's top, over everything.
/// A dialog over the window, on a backdrop that takes every click outside
/// it: nothing behind answers, no menu opens there, and the dialog's own
/// click-outside handler closes it.
fn dialog_overlay(panel: impl IntoElement, width: f32, top: f32, window: &Window) -> AnyElement {
    moved_dialog_overlay(
        panel,
        width,
        top,
        Point::default(),
        |backdrop| backdrop,
        window,
    )
}

/// A dialog as `dialog_overlay` shows it, `moved` from there but kept in
/// the window; `backdrop` adds to the backdrop, as what follows a drag.
fn moved_dialog_overlay(
    panel: impl IntoElement,
    width: f32,
    top: f32,
    moved: Point<Pixels>,
    backdrop: impl FnOnce(Stateful<gpui::Div>) -> Stateful<gpui::Div>,
    window: &Window,
) -> AnyElement {
    let viewport = window.viewport_size();
    let (room, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let width = dialog_width(width, window);
    let centred = ((room - width) / 2.).max(0.);
    let left = (centred + f32::from(moved.x)).clamp(0., (room - width).max(0.));
    // Its top stays in the window, to drag it back by.
    let top = (top + f32::from(moved.y)).clamp(0., (height - 40.).max(0.));
    deferred(
        anchored().position(Point::new(px(0.), px(0.))).child(
            div()
                .id("dialog-backdrop")
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .map(backdrop)
                .child(div().absolute().left(px(left)).top(px(top)).child(panel)),
        ),
    )
    .with_priority(2)
    .into_any_element()
}

/// How long the prompt's caret stays lit, and dark.
const CARET_BLINK: std::time::Duration = std::time::Duration::from_millis(530);

fn dialog_width(width: f32, window: &Window) -> f32 {
    width.min(f32::from(window.viewport_size().width) - 32.)
}

/// A menu item's label: its name, red when it deletes, and the worktree it
/// acts in on the right, in bold when it is the current one.
/// What a copy command of the menu copies, as its right side shows it: the
/// name, the hash, the message's first line or the path, cut short.
fn copy_hint(target: &Target, command: Command) -> Option<String> {
    let (name, path, commit, message) = match target {
        Target::Branch { name, commit, .. } => (Some(name.clone()), None, commit.clone(), None),
        Target::Commit { commit, message } => (None, None, commit.clone(), Some(message.clone())),
        Target::Remote {
            remote,
            branch,
            commit,
        } => (
            Some(format!("{remote}/{branch}")),
            None,
            commit.clone(),
            None,
        ),
        Target::Tag { name, commit } => (Some(name.clone()), None, commit.clone(), None),
        Target::Stash { name, id } => (Some(name.clone()), None, id.clone(), None),
        Target::Worktree {
            path,
            branch,
            commit,
            ..
        } => (branch.clone(), Some(path.clone()), commit.clone(), None),
        Target::File { name, path, .. } => {
            let text = match command {
                Command::CopyName => file_name(name),
                Command::CopyRelativePath => name.clone(),
                Command::CopyPath => popups::tilde(path),
                _ => return None,
            };
            return Some(cut_short(text));
        }
        Target::Facts { facts } => {
            let text = match command {
                Command::CopyFact(k) => facts.get(k)?.1.lines().next()?.to_string(),
                _ => return None,
            };
            return Some(cut_short(text));
        }
        Target::Group { .. } | Target::PickBranches { .. } => return None,
        Target::Commits { commits, .. } => {
            let lines = |n: usize| format!("{n} line{}", if n == 1 { "" } else { "s" });
            return match command {
                Command::CopyHashes | Command::CopyMessages => Some(lines(commits.len())),
                _ => None,
            };
        }
    };
    let text = match command {
        Command::CopyName => name?,
        // The full hash runs long: its start, and that it goes on.
        Command::CopyHash => format!("{}…", popups::short_hash(&commit)),
        Command::CopyShortHash => popups::short_hash(&commit),
        Command::CopyMessage => message?.lines().next().unwrap_or_default().to_string(),
        Command::CopyPath => popups::tilde(&path?),
        _ => return None,
    };
    Some(cut_short(text))
}

/// A copy hint cut to fit the menu.
fn cut_short(text: String) -> String {
    let cut = 36;
    match text.chars().count() > cut {
        true => format!("{}…", text.chars().take(cut - 1).collect::<String>()),
        false => text,
    }
}

/// The last part of a path in the repository.
fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

/// A menu item's label, the branches it names in `colors`, theirs in the
/// graph.
fn menu_label(
    label: &popups::Label,
    hint: Option<String>,
    colors: &[Option<gpui::Hsla>],
    theme: &Theme,
) -> AnyElement {
    let color = if label.danger {
        theme.error
    } else {
        theme.foreground
    };
    let mut highlights = Vec::new();
    let mut from = 0;
    for (name, color) in label.branches.iter().zip(colors) {
        let Some(at) = label.text[from..].find(name.as_str()).map(|at| from + at) else {
            continue;
        };
        from = at + name.len();
        if let Some(color) = color {
            let style = gpui::HighlightStyle {
                color: Some(*color),
                ..Default::default()
            };
            highlights.push((at..from, style));
        }
    }
    // In a submenu of worktrees an item is its worktree's name alone.
    if label.text.is_empty()
        && let Some(place) = &label.place
    {
        return div()
            .flex()
            .items_center()
            .gap(px(8.))
            .whitespace_nowrap()
            .child(
                div()
                    .text_color(color)
                    .when(place.current, |name| {
                        name.font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .child(place.name.clone()),
            )
            .when(place.main, |row| {
                row.child(div().text_color(theme.secondary).child("main"))
            })
            .into_any_element();
    }
    let text = gpui::StyledText::new(label.text.clone()).with_highlights(highlights);
    let row = div()
        .flex()
        .items_center()
        .when(!label.text.is_empty(), |row| row.justify_between())
        .gap(px(24.))
        .whitespace_nowrap()
        .child(div().text_color(color).child(text));
    // What a copy takes, or how a cherry-pick would go, on the right:
    // conflicts in red, a clean one in green.
    let mut right = div().flex().items_center().gap(px(10.));
    if let Some(hint) = hint {
        let color = match hint.as_str() {
            "clean" => super::header::ADDED,
            hint if hint.ends_with("conflict") || hint.ends_with("conflicts") => theme.error,
            _ => theme.secondary,
        };
        right = right.child(div().text_color(color).child(hint));
    }
    // A worktree, as the graph's list shows one: its folder on a chip,
    // filled for the current one.
    if let Some(place) = &label.place {
        let chip = div()
            .px(px(6.))
            .rounded(px(4.))
            .text_xs()
            .child(match place.main {
                true => format!("⌂ {} · main", place.name),
                false => format!("⌂ {}", place.name),
            });
        right = right.child(match place.current {
            true => chip
                .bg(theme.accent)
                .text_color(gpui::white())
                .font_weight(gpui::FontWeight::SEMIBOLD),
            false => chip.bg(theme.tag_background).text_color(theme.foreground),
        });
    }
    row.child(right).into_any_element()
}

/// A section of the prune dialog that folds: a status, or a kind in it.
pub(super) type PruneFold = (PruneStatus, Option<PruneKind>);

/// What a stash says, as git words it less its lead: "WIP on main: 1a2b3c
/// Fix it" reads "Fix it", "On main: try this" reads "try this".
fn stash_words(message: &str) -> String {
    let rest = message
        .strip_prefix("WIP on ")
        .or_else(|| message.strip_prefix("On "))
        .and_then(|rest| rest.split_once(": ").map(|(_, rest)| rest));
    let Some(rest) = rest else {
        return message.to_string();
    };
    // A WIP stash names the commit it was made on first.
    let words = match message.starts_with("WIP on ") {
        true => rest.split_once(' ').map_or(rest, |(_, subject)| subject),
        false => rest,
    };
    match message.starts_with("WIP on ") {
        true => format!("Work on: {words}"),
        false => words.to_string(),
    }
}

/// What a prune dialog row deletes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PruneKind {
    /// A worktree, and then its branch.
    Worktree,
    Branch,
    Stash,
}

/// Why a prune dialog row looks stale, in the order the rows go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PruneStatus {
    /// A channel has its work: safe to go.
    Merged,
    /// Its remote branch is no more.
    Gone,
    /// Left alone long.
    Idle,
    /// A stash made lately.
    Recent,
}

/// A row of the prune dialog: what, by its name, why, and whether it is
/// ticked.
#[derive(Debug, Clone)]
pub(super) struct PruneItem {
    pub kind: PruneKind,
    pub name: String,
    pub status: PruneStatus,
    pub on: bool,
    /// When it was last worked on: its newest commit, or the stash made.
    pub time: i64,
}

/// The prune dialog.
pub(super) struct Prune {
    /// Its list, when open: stale branches by name, and whether each is
    /// ticked to go.
    pub list: Option<Vec<PruneItem>>,
    /// Its sections folded.
    pub folds: HashSet<PruneFold>,
    pub focus: FocusHandle,
    /// How far it was dragged from its place, to see the graph under it.
    pub moved: Point<Pixels>,
    /// A drag of it under way: where the mouse and the dialog were as it
    /// started.
    pub drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Worktree folders' sizes on disk, by path.
    pub sizes: HashMap<String, u64>,
}

impl Prune {
    pub fn new(cx: &mut gpui::App) -> Self {
        Self {
            list: None,
            folds: HashSet::new(),
            focus: cx.focus_handle(),
            moved: Point::default(),
            drag: None,
            sizes: HashMap::new(),
        }
    }
}

/// How long a prune is watched for its folders to go.
/// How long a notice stays.
const NOTICE_TIME: Duration = Duration::from_secs(10);

/// A folder's size on disk, as `du` counts it, in bytes.
fn folder_size(path: &str) -> Option<u64> {
    let out = std::process::Command::new("du")
        .args(["-sk", path])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kilobytes: u64 = text.split_whitespace().next()?.parse().ok()?;
    Some(kilobytes * 1024)
}

/// A size as people read it: `840 KB`, `312 MB`, `1.2 GB`.
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut size = bytes as f64 / 1024.;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    match size < 10. && unit > 0 {
        true => format!("{size:.1} {}", UNITS[unit]),
        false => format!("{size:.0} {}", UNITS[unit]),
    }
}

/// A stash's place in the list, from its name: 2 for `stash@{2}`.
fn stash_index(name: &str) -> usize {
    name.trim_start_matches("stash@{")
        .trim_end_matches('}')
        .parse()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{Command, Target, copy_text, human_size, stash_words};

    #[test]
    fn copying_messages_takes_each_commit_s_first_line() {
        let target = Target::Commits {
            commits: vec![
                ("a1".into(), "Fix the graph\n\nWhy it broke.".into()),
                ("b2".into(), "Add a test".into()),
            ],
            title: String::new(),
            section: false,
        };
        let copy = |command| copy_text(command, &target, None, None, String::new(), &[]);
        assert_eq!(
            copy(Command::CopyMessages).as_deref(),
            Some("Fix the graph\nAdd a test")
        );
        // Not a single commit: no one message to copy.
        assert_eq!(copy(Command::CopyMessage), None);
        assert_eq!(copy(Command::CopyName).as_deref(), Some(""));
    }

    #[test]
    fn sizes_read_as_people_say_them() {
        assert_eq!(human_size(840 * 1024), "840 KB");
        assert_eq!(human_size(312 * 1024 * 1024), "312 MB");
        assert_eq!(human_size(1_288_490_189), "1.2 GB");
    }

    #[test]
    fn stashes_read_without_git_s_lead() {
        assert_eq!(
            stash_words("WIP on main: 1a2b3c4 Fix the parser"),
            "Work on: Fix the parser"
        );
        assert_eq!(stash_words("On feature/x: try this"), "try this");
        assert_eq!(stash_words("something else"), "something else");
    }
}
