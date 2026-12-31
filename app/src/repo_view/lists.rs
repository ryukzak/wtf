//! The commit list and file list beside the diff.

use super::*;

/// The commit list beside the diff: its focus, how it was last drawn, and
/// the bars folded or summarized in it.
pub(super) struct CommitList {
    /// For ↑ and ↓ through the list and its ⌘A.
    pub focus: FocusHandle,
    /// Whether the list had the keys when the tab was left.
    pub had_keys: bool,
    pub state: gpui::ListState,
    /// The rows the list was last drawn with.
    pub rows: RefCell<Vec<LineRow>>,
    /// Which of those rows other branches share, by row.
    pub tints: RefCell<Vec<Option<Tint>>>,
    /// The selection the list last scrolled to.
    pub selection: RefCell<Vec<usize>>,
    /// The line the list last showed, by its top node's key: on another,
    /// the list starts at its top again.
    pub line: RefCell<Option<String>>,
    /// A listed commit to scroll to once the list is drawn.
    pub scroll_to: Cell<Option<usize>>,
    /// The key of the node the list's line starts at.
    pub thread: Option<String>,
    /// Bars folded or opened by hand, by node key.
    pub folds: HashMap<String, bool>,
    /// The bars whose summaries are wanted, top down, and whether one is
    /// being made: they are made one at a time.
    pub summary_wanted: RefCell<Vec<usize>>,
    pub summary_running: bool,
}

impl CommitList {
    pub fn new(cx: &mut Context<RepoView>) -> Self {
        Self {
            focus: cx.focus_handle(),
            had_keys: false,
            state: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.)),
            rows: RefCell::new(Vec::new()),
            tints: RefCell::new(Vec::new()),
            selection: RefCell::new(Vec::new()),
            line: RefCell::new(None),
            scroll_to: Cell::new(None),
            thread: None,
            folds: HashMap::new(),
            summary_wanted: RefCell::new(Vec::new()),
            summary_running: false,
        }
    }
}

impl RepoView {
    /// One line of history, newest first, straight from the graph: a
    /// worktree's changes, empty or not, then every commit down the line.
    /// A bar on the left marks what the diff covers; a click inside it
    /// picks, a click outside selects the commit, and the line stays as it
    /// is to go forward again.
    pub(super) fn commit_list_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.line_rows();
        let changed = *self.commit_list.rows.borrow() != rows;
        if changed {
            // Only the rows that changed are measured again, and the view
            // stays where it was: a splice over the top row would scroll
            // the list back to the splice's start.
            let old = self.commit_list.rows.borrow();
            let same_start = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
            let same_end = old[same_start..]
                .iter()
                .rev()
                .zip(rows[same_start..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let old_len = old.len();
            drop(old);
            let top = self.commit_list.state.logical_scroll_top();
            self.commit_list.state.splice(
                same_start..old_len - same_end,
                rows.len() - same_start - same_end,
            );
            if (same_start..old_len - same_end).contains(&top.item_ix) {
                self.commit_list.state.scroll_to(gpui::ListOffset {
                    item_ix: top.item_ix.min(rows.len().saturating_sub(1)),
                    offset_in_item: top.offset_in_item,
                });
            }
            *self.commit_list.rows.borrow_mut() = rows;
        }
        *self.commit_list.tints.borrow_mut() = self.row_tints();
        // Another worktree or branch starts at the top, at its changes.
        let line = self
            .thread_chain()
            .first()
            .map(|&top| self.graph.nodes[top].key.clone());
        if *self.commit_list.line.borrow() != line {
            *self.commit_list.line.borrow_mut() = line;
            *self.commit_list.selection.borrow_mut() = self.selected_nodes.clone();
            self.commit_list.state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
        // A new selection starts at the top of the panel, with the heading
        // over it.
        if self.commit_list.selection.borrow().as_slice() != self.selected_nodes.as_slice() {
            *self.commit_list.selection.borrow_mut() = self.selected_nodes.clone();
            let first = self
                .commit_list
                .rows
                .borrow()
                .iter()
                .position(|row| match row {
                    LineRow::Uncommitted { covered, .. }
                    | LineRow::Bar { covered, .. }
                    | LineRow::Commit { covered, .. }
                    | LineRow::MergedIn { covered, .. } => *covered,
                    LineRow::Loose(_) => true,
                    LineRow::Detached(_) | LineRow::Heading(..) | LineRow::Unpushed { .. } => false,
                });
            if let Some(first) = first {
                let rows = self.commit_list.rows.borrow();
                let heading = matches!(
                    rows.get(first.wrapping_sub(1)),
                    Some(LineRow::Heading(..) | LineRow::Unpushed { .. })
                );
                self.commit_list.state.scroll_to(gpui::ListOffset {
                    item_ix: first - usize::from(heading),
                    offset_in_item: px(0.),
                });
            }
        }
        if let Some(index) = self.commit_list.scroll_to.take() {
            let id = self.commits.get(index).map(|commit| commit.id.as_str());
            let row = self
                .commit_list
                .rows
                .borrow()
                .iter()
                .position(|row| match row {
                    LineRow::Commit { node, at, .. } => {
                        Some(self.graph.nodes[*node].commits[*at].id.as_str()) == id
                    }
                    LineRow::Loose(loose) => *loose == index,
                    LineRow::MergedIn { node, at, k, .. } => {
                        self.merged_in(*node, *at, *k).map(|c| c.id.as_str()) == id
                    }
                    _ => false,
                });
            if let Some(row) = row {
                self.commit_list.state.scroll_to_reveal_item(row);
            }
        }
        // Bars from the top of the view down, and a few past its bottom,
        // have their summaries made in that order.
        let top = self.commit_list.state.logical_scroll_top().item_ix;
        *self.commit_list.summary_wanted.borrow_mut() = self
            .commit_list
            .rows
            .borrow()
            .iter()
            .enumerate()
            .skip(top)
            .filter_map(|(at, row)| match row {
                LineRow::Bar { node, .. } => Some((at, *node)),
                _ => None,
            })
            .scan(0, |past, (at, node)| {
                *past += usize::from(at > top + VIEW_ROWS);
                (*past <= SUMMARY_AHEAD).then_some(node)
            })
            .collect();
        let list = gpui::list(
            self.commit_list.state.clone(),
            cx.processor(|this, row: usize, window, cx| {
                let theme = Theme::for_appearance(window.appearance());
                this.next_bar_summary(cx);
                let tint = this.commit_list.tints.borrow().get(row).copied().flatten();
                let item = this.line_row(row, &theme, window, cx);
                match tint {
                    Some(tint) => tinted(item, tint, &theme),
                    None => item,
                }
            }),
        );
        // The wheel, taken before the list sees it: GPUI's list adds up the
        // events of a frame and moves by the sum at each, so a wheel's quick
        // run of them, a trackball's, overshoots. Here each moves once.
        let state = self.commit_list.state.clone();
        let view = cx.entity().downgrade();
        let wheel = gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Capture || !bounds.contains(&event.position) {
                        return;
                    }
                    let delta = event.delta.pixel_delta(px(20.)).y;
                    let max = state.max_offset_for_scrollbar().height;
                    let now = -state.scroll_px_offset_for_scrollbar().y;
                    let next = (now - delta).clamp(px(0.), max);
                    state.scroll_by(next - now);
                    cx.stop_propagation();
                    view.update(cx, |_, cx| cx.notify()).ok();
                });
            },
        )
        .absolute()
        .size_full();
        // A press anywhere in it gives the list the keys: ↑ and ↓ go through
        // its commits.
        div()
            .id("commit-history")
            .relative()
            .size_full()
            .track_focus(&self.commit_list.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| this.commit_list.focus.focus(window)),
            )
            .child(list.size_full())
            .child(wheel)
    }

    /// ↑ and ↓ in the list: the commit above or below the one picked, or
    /// from the selection's first row, picked as a click would; headers
    /// are passed over.
    pub(super) fn step_list(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.commit_list.rows.borrow().clone();
        let picked = self
            .pending_commit
            .clone()
            .or_else(|| match self.narrowed[..] {
                [i] => self.commits.get(i).map(|commit| commit.id.clone()),
                _ => None,
            });
        let id_of = |row: &LineRow| match row {
            LineRow::Commit { node, at, .. } => {
                Some(self.graph.nodes[*node].commits[*at].id.clone())
            }
            LineRow::Loose(index) => self.commits.get(*index).map(|c| c.id.clone()),
            LineRow::MergedIn { node, at, k, .. } => {
                self.merged_in(*node, *at, *k).map(|c| c.id.clone())
            }
            _ => None,
        };
        let steppable = |row: &LineRow| {
            matches!(
                row,
                LineRow::Commit { .. }
                    | LineRow::Loose(_)
                    | LineRow::Uncommitted { .. }
                    | LineRow::MergedIn { .. }
            )
        };
        let current = match &picked {
            Some(id) => rows.iter().position(|row| id_of(row).as_ref() == Some(id)),
            // A selected worktree's changes are where it starts.
            None => rows.iter().position(|row| match row {
                LineRow::Uncommitted { covered, .. } => *covered,
                _ => false,
            }),
        };
        let next = match current {
            Some(at) if down => (at + 1..rows.len()).find(|&k| steppable(&rows[k])),
            Some(at) => (0..at).rev().find(|&k| steppable(&rows[k])),
            // Nothing picked: the selection's first commit.
            None => rows.iter().position(|row| match row {
                LineRow::Commit { covered, .. } => *covered,
                LineRow::Loose(_) => true,
                _ => false,
            }),
        };
        let Some(next) = next else {
            return;
        };
        match rows[next].clone() {
            LineRow::Uncommitted { node, .. } => self.select_and_reveal(node, cx),
            LineRow::Loose(index) => self.click_commit(index, Modifiers::default(), cx),
            LineRow::MergedIn {
                node,
                at,
                k,
                covered,
            } => {
                let Some(id) = self.merged_in(node, at, k).map(|c| c.id.clone()) else {
                    return;
                };
                match covered
                    .then(|| self.commits.iter().position(|c| c.id == id))
                    .flatten()
                {
                    Some(index) => self.click_commit(index, Modifiers::default(), cx),
                    None => self.select_commit(node, id, cx),
                }
            }
            LineRow::Commit {
                node, at, covered, ..
            } => {
                let id = self.graph.nodes[node].commits[at].id.clone();
                match covered
                    .then(|| self.commits.iter().position(|c| c.id == id))
                    .flatten()
                {
                    Some(index) => self.click_commit(index, Modifiers::default(), cx),
                    None => self.select_commit(node, id, cx),
                }
            }
            _ => return,
        }
        self.keep_list_scroll();
        self.commit_list.state.scroll_to_reveal_item(next);
        cx.notify();
    }

    /// The `k`-th commit the `at`-th commit of `node`, a merge into a
    /// release line, brought in.
    fn merged_in(&self, node: usize, at: usize, k: usize) -> Option<&Commit> {
        let merge = self.graph.nodes.get(node)?.commits.get(at)?;
        self.graph.merged_in.get(&merge.id)?.get(k)
    }

    /// The local branch the line's top is on, and where it stands with its
    /// upstream: which of the line's commits are not pushed.
    fn line_sync(&self, chain: &[usize]) -> Option<LineSync> {
        let nodes = &self.graph.nodes;
        let &top = chain.first()?;
        let local = |name: &String| {
            self.graph
                .branches
                .iter()
                .find(|b| b.name == *name && !b.remote)
        };
        let branch = match &nodes[top].branch {
            Some(name) => local(name),
            None => nodes[top].refs.iter().find_map(local),
        }?;
        let tip = branch.upstream.as_ref().and_then(|upstream| {
            self.graph
                .branches
                .iter()
                .find(|b| b.name == *upstream && b.remote)
                .map(|b| b.commit.as_str())
        });
        let shared = |index: usize| {
            self.graph.on_main.get(index).copied().unwrap_or(false) || nodes[index].channel
        };
        let on_main = branch.name == self.graph.main || branch.channel;
        // The line's commits, newest first, down to the upstream's tip.
        let commits = chain.iter().flat_map(|&index| {
            nodes[index]
                .commits
                .iter()
                .rev()
                .map(move |commit| (index, commit.id.as_str()))
        });
        let order: Vec<String> = match tip {
            Some(tip) if commits.clone().any(|(_, id)| id == tip) => commits
                .take_while(|&(_, id)| id != tip)
                .map(|(_, id)| id.to_string())
                .collect(),
            // The upstream's tip off the line: as many as git counts.
            Some(_) => commits
                .take(branch.ahead as usize)
                .map(|(_, id)| id.to_string())
                .collect(),
            // Never pushed: all its own, when there is a remote to push to.
            None if on_main || self.graph.remotes.is_empty() => Vec::new(),
            None => commits
                .take_while(|&(index, _)| !shared(index))
                .map(|(_, id)| id.to_string())
                .collect(),
        };
        let count = match branch.ahead {
            0 => order.len(),
            ahead => ahead as usize,
        };
        Some(LineSync {
            branch: branch.name.clone(),
            upstream: branch.upstream.clone(),
            ahead: branch.ahead,
            behind: branch.behind,
            unpushed: order.iter().cloned().collect(),
            order,
            count,
        })
    }

    /// Under the line's changes: its worktree, its branch, and how far it
    /// is from its upstream.
    fn line_info(&self, chain: &[usize], sync: Option<&LineSync>) -> String {
        let Some(node) = chain.first().map(|&top| &self.graph.nodes[top]) else {
            return String::new();
        };
        let worktree = (node.kind == wtf_core::NodeKind::Uncommitted)
            .then(|| graph_view::worktree_label(node, self.worktree_names))
            .filter(|label| !label.is_empty());
        let branch = match sync {
            Some(sync) => sync.branch.clone(),
            None => node
                .branch
                .clone()
                .or_else(|| node.refs.first().cloned())
                .unwrap_or_default(),
        };
        let note = match sync {
            None => String::new(),
            Some(LineSync { upstream: None, .. }) if self.graph.remotes.is_empty() => String::new(),
            Some(LineSync { upstream: None, .. }) => "not on a remote".into(),
            Some(LineSync {
                upstream: Some(upstream),
                ahead,
                behind,
                ..
            }) => {
                let remote = upstream.split('/').next().unwrap_or(upstream);
                match (ahead, behind) {
                    (0, 0) => format!("in step with {remote}"),
                    (ahead, 0) => format!("{remote} ↑{ahead}"),
                    (0, behind) => format!("{remote} ↓{behind}"),
                    (ahead, behind) => format!("{remote} ↑{ahead} ↓{behind}"),
                }
            }
        };
        // A worktree's label may name its branch already.
        let branch = (!branch.is_empty()
            && !worktree
                .as_ref()
                .is_some_and(|label| label.contains(&branch)))
        .then_some(branch);
        worktree
            .map(|label| format!("⌂ {label}"))
            .into_iter()
            .chain(branch)
            .chain((!note.is_empty()).then_some(note))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The upstream of local branch `name`, else the name itself.
    fn upstream_or(&self, name: &str) -> String {
        self.graph
            .branches
            .iter()
            .find(|b| b.name == name && !b.remote)
            .and_then(|b| b.upstream.clone())
            .unwrap_or_else(|| name.to_string())
    }

    /// The rows of the list's line.
    fn line_rows(&self) -> Vec<LineRow> {
        let nodes = &self.graph.nodes;
        let chain = self.thread_chain();
        let sides = self.sides(&chain);
        let position = |node: Option<usize>| node.and_then(|n| chain.iter().position(|&c| c == n));
        let span = position(self.selected_nodes.iter().max().copied())
            .zip(position(self.selected_nodes.iter().min().copied()));
        // A selection on a branch merged into the line shows under its merge.
        let on_side = !self.selected_nodes.is_empty()
            && self
                .selected_nodes
                .iter()
                .all(|node| sides.values().any(|side| side.contains(node)));
        let mut rows = Vec::new();
        let Some((from, to)) = span.or(on_side.then_some((usize::MAX, usize::MAX))) else {
            // Off any line, such as a branch the graph cannot draw.
            if !self.commits.is_empty() {
                rows.push(LineRow::Heading("Commits".to_string(), String::new()));
                rows.extend((0..self.commits.len()).map(LineRow::Loose));
            }
            return rows;
        };
        let shared = |index: usize| {
            self.graph.on_main.get(index).copied().unwrap_or(false) || nodes[index].channel
        };
        let now = now_seconds();
        let sync = self.line_sync(&chain);
        let info = self.line_info(&chain, sync.as_ref());
        // A line no worktree is on says so where the changes would be.
        if chain
            .first()
            .is_some_and(|&top| nodes[top].kind != wtf_core::NodeKind::Uncommitted)
        {
            rows.push(LineRow::Detached(info.clone()));
        }
        let unpushed = |id: &str| sync.as_ref().is_some_and(|s| s.unpushed.contains(id));
        let line_branch = sync.as_ref().map(|s| s.branch.clone());
        // The sections met so far, in order: not pushed, the branch's own
        // on its upstream, and what it shares with the line it grew from.
        let (mut unpushed_seen, mut own_seen, mut shared_seen) = (false, false, false);
        for (at, &index) in chain.iter().enumerate() {
            let node = &nodes[index];
            let covered = (from..=to).contains(&at);
            if node.kind == wtf_core::NodeKind::Uncommitted {
                rows.push(LineRow::Uncommitted {
                    node: index,
                    covered,
                    info: info.clone(),
                    synced: sync
                        .as_ref()
                        .is_some_and(|s| s.upstream.is_some() && s.unpushed.is_empty()),
                });
                continue;
            }
            let is_shared = shared(index);
            // Its newest commits not on the upstream lead the list, each on
            // its own; the rest stay a bar.
            let cut = (0..node.commits.len())
                .rev()
                .take_while(|&at| unpushed(&node.commits[at].id))
                .last()
                .unwrap_or(node.commits.len());
            if cut < node.commits.len() && !unpushed_seen {
                unpushed_seen = true;
                let sync = sync.as_ref();
                let count = sync.map_or(0, |s| s.count);
                // One commit says what it is itself: no summary for it.
                rows.push(LineRow::Unpushed {
                    count,
                    key: sync
                        .filter(|_| count > 1)
                        .map(|s| s.order.join(","))
                        .unwrap_or_default(),
                });
            }
            let side = sides.get(&index);
            let side_folded = self
                .commit_list
                .folds
                .get(&side_key(node))
                .copied()
                .unwrap_or(false);
            let commit_rows = |rows: &mut Vec<LineRow>, at: usize| {
                // A merge into a release line folds what it brought too,
                // though the graph leaves that out.
                let id = &node.commits[at].id;
                let brought = self.graph.merged_in.get(id).map(Vec::len);
                let brought_folded = self
                    .commit_list
                    .folds
                    .get(&merged_key(id))
                    .copied()
                    .unwrap_or(false);
                rows.push(LineRow::Commit {
                    node: index,
                    at,
                    covered,
                    shared: is_shared,
                    unpushed: at >= cut,
                    side: false,
                    merged: match (at == 0 && side.is_some(), brought) {
                        (true, _) => Some(side_folded),
                        (false, Some(_)) => Some(brought_folded),
                        (false, None) => None,
                    },
                });
                if let Some(count) = brought.filter(|_| !brought_folded) {
                    rows.extend((0..count).map(|k| LineRow::MergedIn {
                        node: index,
                        at,
                        k,
                        covered,
                    }));
                }
            };
            for at in (cut..node.commits.len()).rev() {
                commit_rows(&mut rows, at);
            }
            if cut > 0 {
                if is_shared && !shared_seen {
                    shared_seen = true;
                    let name = match self.graph.on_main.get(index) {
                        Some(true) => self.graph.main.clone(),
                        _ => node
                            .refs
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "Earlier".into()),
                    };
                    // The line's own branch is on its upstream; another's
                    // is where it forked.
                    let (title, note) = match (&line_branch, own_seen, node.commits.last()) {
                        (Some(branch), _, _) if *branch == name => {
                            (format!("On {}", self.upstream_or(&name)), String::new())
                        }
                        (_, true, Some(fork)) => (
                            format!("Forked from {name}"),
                            format!("forked {}", ago(fork.time, now)),
                        ),
                        _ => (name, String::new()),
                    };
                    rows.push(LineRow::Heading(title, note));
                } else if !is_shared && !own_seen {
                    own_seen = true;
                    let name = chain
                        .first()
                        .and_then(|&top| nodes[top].branch.clone())
                        .or_else(|| node.refs.first().cloned())
                        .unwrap_or_else(|| "Commits".into());
                    let title = match sync.as_ref().and_then(|s| s.upstream.clone()) {
                        Some(upstream) => format!("On {upstream}"),
                        None => name,
                    };
                    rows.push(LineRow::Heading(title, String::new()));
                }
                // A bar of several commits has a caption: a click selects
                // them all, and folded, its summary stands for them.
                if cut >= 2 {
                    let folded = self
                        .commit_list
                        .folds
                        .get(&node.key)
                        .copied()
                        .unwrap_or(false);
                    rows.push(LineRow::Bar {
                        node: index,
                        count: cut,
                        covered,
                        folded,
                    });
                    if folded {
                        continue;
                    }
                }
                for at in (0..cut).rev() {
                    commit_rows(&mut rows, at);
                }
            }
            if let Some(side) = side.filter(|_| !side_folded) {
                // A selected merge's diff holds what it merged.
                for &branch in side {
                    let covered = covered || self.selected_nodes.contains(&branch);
                    rows.extend(
                        (0..nodes[branch].commits.len())
                            .rev()
                            .map(|at| LineRow::Commit {
                                node: branch,
                                at,
                                covered,
                                shared: is_shared,
                                unpushed: false,
                                side: true,
                                merged: None,
                            }),
                    );
                }
            }
        }
        rows
    }

    fn line_row(
        &self,
        row: usize,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(line_row) = self.commit_list.rows.borrow().get(row).cloned() else {
            return div().into_any_element();
        };
        let now = now_seconds();
        match line_row {
            LineRow::Heading(text, note) => heading_with(text, note, theme).into_any_element(),
            LineRow::Unpushed { count, key } => {
                // What the model makes of them, under the title.
                let size = (preferences::ui_size() * 0.7).round();
                let (title, waiting) = match self.messages.summaries.get(&key) {
                    Some(Some(Ok(summary))) if preferences::summaries() => {
                        (summary.header.clone(), false)
                    }
                    Some(None) => (
                        self.messages
                            .replaced
                            .get(&key)
                            .filter(|_| preferences::summaries())
                            .map(|old| old.header.clone())
                            .unwrap_or_default(),
                        true,
                    ),
                    _ => (String::new(), false),
                };
                let mark = match waiting {
                    true => working_mark("summarizing-unpushed", size, theme, window),
                    false => ai_mark(size, None, theme).into_any_element(),
                };
                // Waiting on the first one, a shimmer says what is coming.
                let text = match title.is_empty() {
                    true => shimmer(
                        "summarizing-unpushed-text",
                        format!("Summarizing {count} commits…"),
                        theme.secondary,
                        theme.foreground,
                    )
                    .into_any_element(),
                    false => div().truncate().child(title.clone()).into_any_element(),
                };
                let summary = (waiting || !title.is_empty()).then(|| {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .pl(px(LIST_PADDING))
                        .pr(px(10.))
                        .pb(px(6.))
                        .text_sm()
                        .text_color(theme.secondary)
                        .child(div().flex_1().min_w_0().overflow_hidden().child(text))
                        .child(mark)
                });
                div()
                    .flex()
                    .flex_col()
                    .child(
                        heading_with(format!("Not pushed · {count}"), String::new(), theme)
                            .text_color(theme.lanes[3]),
                    )
                    .children(summary)
                    .into_any_element()
            }
            LineRow::Uncommitted {
                node: index,
                covered,
                info,
                synced,
            } => {
                let node = &self.graph.nodes[index];
                let (added, removed) = (node.added, node.removed);
                let clean = added == 0 && removed == 0;
                let orange = theme.lanes[3];
                let green = theme.lanes[4];
                let line = div().flex().items_center().gap(px(8.));
                let card = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .text_sm();
                let card = match (clean, covered) {
                    (_, true) => card.border_color(theme.accent).bg(theme.selection),
                    (true, false) => card
                        .border_dashed()
                        .border_color(theme.secondary.opacity(0.6))
                        .text_color(theme.secondary),
                    (false, false) => card
                        .border_color(orange.opacity(0.45))
                        .bg(orange.opacity(0.08)),
                };
                let check = || div().flex_none().text_color(green).child("✓");
                let line = match clean {
                    true => line
                        .child(check())
                        .child(div().flex_1().truncate().child("No uncommitted changes"))
                        .when(synced, |card| {
                            card.child(check())
                                .child(div().flex_none().child("Nothing to push"))
                        }),
                    false => line
                        .child(div().flex_none().text_xs().text_color(orange).child("◆"))
                        .child(div().flex_1().truncate().child("Uncommitted changes"))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.lanes[4])
                                .child(format!("+{added}")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.error)
                                .child(format!("−{removed}")),
                        ),
                };
                let card = card.child(line).when(!info.is_empty(), |card| {
                    card.child(
                        div()
                            .truncate()
                            .pl(px(20.))
                            .text_xs()
                            .text_color(theme.secondary)
                            .child(info),
                    )
                });
                let item = div()
                    .id(("uncommitted", index))
                    .px(px(LIST_PADDING))
                    .pt(px(8.))
                    .pb(px(4.))
                    .cursor_pointer();
                let item = match covered {
                    true => item.on_click(cx.listener(|this, _, _, cx| this.show_all_commits(cx))),
                    false => item.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_and_reveal(index, cx);
                        this.keep_list_scroll();
                    })),
                };
                item.child(card).into_any_element()
            }
            LineRow::Bar {
                node: index,
                count,
                covered,
                folded,
            } => self.bar_header(index, count, covered, folded, theme, window, cx),
            LineRow::Detached(info) => {
                let current = self.current_worktree_node();
                let label = current
                    .map(|node| {
                        graph_view::worktree_label(&self.graph.nodes[node], self.worktree_names)
                    })
                    .map(|label| format!("{label} is elsewhere · click to go back"))
                    .unwrap_or_default();
                div()
                    .id("detached")
                    .px(px(LIST_PADDING))
                    .pt(px(8.))
                    .pb(px(4.))
                    .when_some(current, |item, node| {
                        item.cursor_pointer().on_click(
                            cx.listener(move |this, _, _, cx| this.select_and_reveal(node, cx)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .border_1()
                            .border_dashed()
                            .border_color(theme.secondary.opacity(0.6))
                            .text_sm()
                            .text_color(theme.secondary)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().flex_none().child("Detached from worktree"))
                                    .child(div().flex_1().truncate().text_xs().child(label)),
                            )
                            .when(!info.is_empty(), |card| {
                                card.child(div().truncate().text_xs().child(info))
                            }),
                    )
                    .into_any_element()
            }
            LineRow::Commit {
                node,
                at,
                covered,
                shared,
                unpushed,
                side,
                merged,
            } => {
                let commit = &self.graph.nodes[node].commits[at];
                // Where the diff's commits, once loaded, hold it.
                let loaded = covered
                    .then(|| self.commits.iter().position(|c| c.id == commit.id))
                    .flatten();
                // A commit stepped to is the one picked while it loads.
                let picked = covered
                    && match &self.pending_commit {
                        Some(id) => *id == commit.id,
                        None => {
                            self.narrowed.is_empty()
                                || loaded.is_some_and(|i| self.narrowed.contains(&i))
                        }
                    };
                let item = list_item(("line", row), picked, theme);
                let item = match (covered, shared) {
                    (true, _) => bar(item, theme),
                    (false, true) => dim_list_item(("line", row), theme),
                    (false, false) => hoverable(item, theme),
                };
                let id = commit.id.clone();
                let item = match (covered, loaded) {
                    (true, Some(index)) => {
                        item.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            // Focus moves to the list, for its ⌘A.
                            this.commit_list.focus.focus(window);
                            this.click_commit(index, event.modifiers(), cx)
                        }))
                    }
                    _ => item.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_commit(node, id.clone(), cx);
                        this.keep_list_scroll();
                    })),
                };
                // Under a bar's caption, set in under its chevron; not
                // pushed, marked down the left.
                let item = match (side, unpushed) {
                    (true, _) => item.pl(px(LIST_INDENT + SIDE_INDENT - edge(covered))),
                    (false, true) => unpushed_edge(indented(item, covered), theme),
                    (false, false) => indented(item, covered),
                };
                let brought = self.graph.merged_in.get(&commit.id);
                let fold = merged.map(|folded| {
                    if let Some(brought) = brought {
                        return (merged_key(&commit.id), folded, brought.len());
                    }
                    let merge = &self.graph.nodes[node];
                    let chain = self.thread_chain();
                    let count: usize = self
                        .sides(&chain)
                        .get(&node)
                        .map(|side| {
                            side.iter()
                                .map(|&n| self.graph.nodes[n].commits.len())
                                .sum()
                        })
                        .unwrap_or_default();
                    (side_key(merge), folded, count)
                });
                self.commit_row(item, commit, now, fold, theme, cx)
            }
            LineRow::MergedIn {
                node,
                at,
                k,
                covered,
            } => {
                let Some(commit) = self.merged_in(node, at, k) else {
                    return div().into_any_element();
                };
                let loaded = covered
                    .then(|| self.commits.iter().position(|c| c.id == commit.id))
                    .flatten();
                let picked = covered
                    && match &self.pending_commit {
                        Some(id) => *id == commit.id,
                        None => {
                            self.narrowed.is_empty()
                                || loaded.is_some_and(|i| self.narrowed.contains(&i))
                        }
                    };
                let item = list_item(("line", row), picked, theme);
                let item = match covered {
                    true => bar(item, theme),
                    false => dim_list_item(("line", row), theme),
                };
                let id = commit.id.clone();
                let item = match loaded {
                    Some(index) => {
                        item.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.commit_list.focus.focus(window);
                            this.click_commit(index, event.modifiers(), cx)
                        }))
                    }
                    // The merge's node selected, its diff narrows to this.
                    None => item.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_commit(node, id.clone(), cx);
                        this.keep_list_scroll();
                    })),
                };
                let item = item.pl(px(LIST_INDENT + SIDE_INDENT - edge(covered)));
                self.commit_row(item, commit, now, None, theme, cx)
            }
            LineRow::Loose(index) => {
                let commit = &self.commits[index];
                let picked = self.narrowed.is_empty() || self.narrowed.contains(&index);
                let item = indented(bar(list_item(("loose", index), picked, theme), theme), true)
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.commit_list.focus.focus(window);
                        this.click_commit(index, event.modifiers(), cx)
                    }));
                self.commit_row(item, commit, now, None, theme, cx)
            }
        }
    }

    /// A bar's caption, on one line: a chevron that folds it, its summary
    /// or what stands for one, then its count and age.
    #[allow(clippy::too_many_arguments)]
    fn bar_header(
        &self,
        index: usize,
        count: usize,
        covered: bool,
        folded: bool,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = &self.graph.nodes[index];
        let key = node.key.clone();
        let time = node.commits[..count]
            .last()
            .map_or(node.last_time, |commit| commit.time);
        let age = short_age(time, now_seconds());
        let (title, waiting) = match self.messages.summaries.get(&bar_summary_key(node)) {
            Some(Some(Ok(summary))) if preferences::summaries() => (summary.header.clone(), false),
            // Asked for again: the old one until the new one comes.
            Some(None) => (
                self.messages
                    .replaced
                    .get(&bar_summary_key(node))
                    .filter(|_| preferences::summaries())
                    .map(|old| old.header.clone())
                    .unwrap_or_default(),
                true,
            ),
            _ => (String::new(), false),
        };
        let title = match title.is_empty() {
            false => title,
            true => node
                .refs
                .first()
                .cloned()
                .unwrap_or_else(|| format!("{count} commits")),
        };
        let detail = format!("{count} · {age}");
        let summarized = !waiting
            && self
                .messages
                .summaries
                .get(&bar_summary_key(node))
                .is_some_and(|summary| matches!(summary, Some(Ok(_))) && preferences::summaries());
        let whole = self.narrowed.is_empty() && self.pending_commit.is_none();
        let item = list_item(("bar", index), covered && whole, theme)
            .h(px(BAR_CAPTION_HEIGHT))
            .flex_row()
            .justify_start()
            .items_center()
            .gap(px(6.))
            .text_xs()
            .text_color(theme.secondary);
        let item = indented(
            match covered {
                true => bar(item, theme),
                false => hoverable(item, theme),
            },
            covered,
        );
        // The chevron hangs in the row's padding, so the title lines up
        // with the commits' summaries.
        let size = (preferences::ui_size() * 0.7).round();
        let mark = match (waiting, summarized) {
            (true, _) => Some(working_mark(("summarizing", index), size, theme, window)),
            (false, true) => Some(ai_mark(size, None, theme).into_any_element()),
            _ => None,
        };
        // Its menu acts on all its commits; what takes one, such as a
        // checkout, takes its newest.
        let menu = match &node.commits[..count] {
            [] => None,
            [only] => Some(Target::Commit {
                commit: only.id.clone(),
                message: full_message(only),
            }),
            commits => Some(Target::Commits {
                // Named as the history's heading names it: its branch, a
                // ref at its tip, or the main branch it is on.
                title: match node
                    .branch
                    .clone()
                    .or_else(|| node.refs.first().cloned())
                    .or_else(|| {
                        self.graph
                            .on_main
                            .get(index)
                            .copied()
                            .unwrap_or(false)
                            .then(|| self.graph.main.clone())
                    }) {
                    Some(branch) => format!("{} commits · {branch}", commits.len()),
                    None => format!("{} commits", commits.len()),
                },
                commits: commits
                    .iter()
                    .map(|c| (c.id.clone(), full_message(c)))
                    .collect(),
                section: true,
            }),
        };
        let item = match menu {
            Some(target) => item.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_context_menu(target.clone(), event.position, cx);
                    cx.stop_propagation();
                }),
            ),
            None => item,
        };
        item.on_click(cx.listener(move |this, _, _, cx| {
            match this.selected_nodes == [index] {
                true => this.show_all_commits(cx),
                false => this.select_and_reveal(index, cx),
            }
            this.keep_list_scroll();
        }))
        // The chevron hangs in the padding, so the title lines up with
        // the commits' summaries.
        .child(
            div()
                .id(("fold", index))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(12.))
                .ml(px(-HANG))
                .mr(px(HANG - 12. - 6.))
                .cursor_pointer()
                .child(chevron(!folded, theme.secondary, 10.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.commit_list.folds.insert(key.clone(), !folded);
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(mark)
        .child(
            div()
                .id(("bar-detail", index))
                .flex_none()
                .child(detail)
                .tooltip(time_tip(time)),
        )
        .into_any_element()
    }

    /// Leaves the commit list where it is for a selection made in it.
    fn keep_list_scroll(&self) {
        *self.commit_list.selection.borrow_mut() = self.selected_nodes.clone();
    }

    /// Asks the model to sum up a bar's commits, as the commit panel does a
    /// selection's, when summaries are on and none is made or on its way.
    /// Starts the next summary wanted, top down, when none is being made.
    fn next_bar_summary(&mut self, cx: &mut Context<Self>) {
        if self.commit_list.summary_running || !preferences::summaries() {
            return;
        }
        // What is not pushed first, when the list has it.
        let unpushed = self
            .commit_list
            .rows
            .borrow()
            .iter()
            .find_map(|row| match row {
                LineRow::Unpushed { key, .. } if !key.is_empty() => Some(key.clone()),
                _ => None,
            });
        if let Some(key) = unpushed.filter(|key| !self.messages.summaries.contains_key(key)) {
            self.request_unpushed_summary(key, cx);
            return;
        }
        let next = self
            .commit_list
            .summary_wanted
            .borrow()
            .iter()
            .copied()
            .find(|&node| {
                self.graph.nodes.get(node).is_some_and(|node| {
                    !self.messages.summaries.contains_key(&bar_summary_key(node))
                })
            });
        if let Some(node) = next {
            self.request_bar_summary(node, cx);
        }
    }

    pub(super) fn request_bar_summary(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(node) = self.graph.nodes.get(index) else {
            return;
        };
        let key = bar_summary_key(node);
        let commits: Vec<Commit> = node.commits.iter().rev().cloned().collect();
        let (base, tip) = (node.base.clone(), node.tip.clone());
        self.summarize_list_commits(key, commits, base, tip, cx);
    }

    /// Sums up the commits not pushed, keyed as a selection of them is:
    /// their ids, newest first.
    fn request_unpushed_summary(&mut self, key: String, cx: &mut Context<Self>) {
        let by_id: HashMap<&str, &Commit> = self
            .graph
            .nodes
            .iter()
            .flat_map(|node| &node.commits)
            .map(|commit| (commit.id.as_str(), commit))
            .collect();
        let Some(commits) = key
            .split(',')
            .map(|id| by_id.get(id).map(|&commit| commit.clone()))
            .collect::<Option<Vec<Commit>>>()
        else {
            return;
        };
        let (Some(newest), Some(oldest)) = (commits.first(), commits.last()) else {
            return;
        };
        let (base, tip) = (oldest.parent.clone(), Revision::Commit(newest.id.clone()));
        self.summarize_list_commits(key, commits, base, tip, cx);
    }

    /// Asks the model to sum up `commits`, newest first, and keeps what it
    /// says by `key`.
    fn summarize_list_commits(
        &mut self,
        key: String,
        commits: Vec<Commit>,
        base: Option<String>,
        tip: Revision,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.repo_path.clone() else {
            return;
        };
        if !preferences::summaries() || self.messages.summaries.contains_key(&key) {
            return;
        }
        self.messages.summaries.insert(key.clone(), None);
        self.commit_list.summary_running = true;
        let prompt = preferences::summary_template(&repo);
        let run = cx.background_executor().spawn(async move {
            wtf_core::summarize_commits(&repo, &commits, base.as_deref(), &tip, &prompt)
                .map_err(message)
        });
        cx.spawn(async move |this, cx| {
            let summary = run.await;
            this.update(cx, |this, cx| {
                this.messages.summaries.insert(key, Some(summary));
                this.commit_list.summary_running = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A commit's summary over its detail, with its menu.
    fn commit_row(
        &self,
        item: Stateful<gpui::Div>,
        commit: &Commit,
        now: i64,
        fold: Option<(String, bool, usize)>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let merge = fold.is_some();
        let mark = self.plan_mark(&commit.id, theme);
        let dropped = mark.is_some_and(|(_, _, dropped)| dropped);
        let detail = match &fold {
            Some((_, _, count)) => format!("{} · +{count} merged", commit_detail(commit, now)),
            None => commit_detail(commit, now),
        };
        // A merge's chevron hangs in the padding, on the summary's line.
        let chevron_mark = fold.map(|(key, folded, _)| {
            div()
                .id(SharedString::from(key.clone()))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(12.))
                .ml(px(-HANG))
                .mr(px(HANG - 12.))
                .cursor_pointer()
                .child(chevron(!folded, theme.secondary, 10.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.commit_list.folds.insert(key.clone(), !folded);
                    cx.stop_propagation();
                    cx.notify();
                }))
        });
        let target = Target::Commit {
            commit: commit.id.clone(),
            message: full_message(commit),
        };
        item
            // The menu leaves the selection as it is.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_context_menu(target.clone(), event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .children(chevron_mark)
                    .when(merge, |line| {
                        line.child(
                            div()
                                .flex_none()
                                .mr(px(4.))
                                .text_color(theme.secondary)
                                .child("⑂"),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(dropped, |text| {
                                text.line_through().text_color(theme.secondary)
                            })
                            .child(commit.summary.clone()),
                    )
                    // What the open rewrite does with it.
                    .children(mark.map(|(label, color, _)| {
                        div()
                            .flex_none()
                            .ml(px(6.))
                            .px(px(4.))
                            .rounded(px(3.))
                            .bg(color.opacity(0.14))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(label)
                    })),
            )
            .child(
                div()
                    .id(SharedString::from(format!("detail-{}", commit.id)))
                    .truncate()
                    .text_xs()
                    .text_color(theme.secondary)
                    .child(detail)
                    .tooltip(time_tip(commit.time)),
            )
            .into_any_element()
    }

    /// The line the list shows, newest node first, down first parents.
    fn thread_chain(&self) -> Vec<usize> {
        let top = self
            .commit_list
            .thread
            .as_deref()
            .and_then(|key| self.graph.nodes.iter().position(|node| node.key == key))
            .or_else(|| self.selected_nodes.iter().max().copied());
        self.chain_from(top)
    }

    fn chain_from(&self, top: Option<usize>) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut at = top.filter(|&top| top < self.graph.nodes.len());
        while let Some(index) = at {
            chain.push(index);
            at = self.graph.nodes[index].parents.first().copied();
        }
        chain
    }

    /// What each merge on the line brought in: the nodes of the branch it
    /// merged, newest first, back to where that branch left the line.
    fn sides(&self, chain: &[usize]) -> HashMap<usize, Vec<usize>> {
        let nodes = &self.graph.nodes;
        let on_line: HashSet<usize> = chain.iter().copied().collect();
        let mut sides = HashMap::new();
        for &merge in chain {
            let mut side = Vec::new();
            for &parent in nodes[merge].parents.iter().skip(1) {
                let mut at = Some(parent);
                while let Some(index) = at.filter(|index| {
                    !on_line.contains(index) && !side.contains(index) && side.len() < MAX_SIDE
                }) {
                    side.push(index);
                    at = nodes[index].parents.first().copied();
                }
            }
            if !side.is_empty() {
                sides.insert(merge, side);
            }
        }
        sides
    }

    /// The tint of each row of the list, as last drawn: a node's rows, what
    /// it merged and the heading over them take the node's.
    fn row_tints(&self) -> Vec<Option<Tint>> {
        let chain = self.thread_chain();
        let sides: HashSet<usize> = self.sides(&chain).into_values().flatten().collect();
        let own = self.line_sync(&chain).map(|sync| sync.branch);
        let forks = shared_below_forks(&self.graph, &chain, &sides, own.as_deref());
        let rows = self.commit_list.rows.borrow();
        let node_of = |row: &LineRow| match row {
            LineRow::Commit { node, .. }
            | LineRow::MergedIn { node, .. }
            | LineRow::Bar { node, .. }
            | LineRow::Uncommitted { node, .. } => Some(*node).filter(|n| chain.contains(n)),
            _ => None,
        };
        let mut last = None;
        rows.iter()
            .enumerate()
            .map(|(at, row)| {
                let node = match row {
                    LineRow::Heading(..) | LineRow::Unpushed { .. } => {
                        rows.get(at + 1).and_then(node_of)
                    }
                    // A merged branch's rows go with their merge.
                    _ => node_of(row).or(last),
                };
                let first = node != last;
                last = node;
                let &(lane, starts) = forks.get(&node?)?;
                Some(Tint {
                    lane,
                    fork: starts && first,
                })
            })
            .collect()
    }

    /// The current worktree's node: the one last selected, or the tab's own.
    fn current_worktree_node(&self) -> Option<usize> {
        let current = self
            .current_worktree_path()
            .map(str::to_string)
            .or_else(|| self.repo_path.clone())?;
        let current = current.trim_end_matches('/');
        self.graph.nodes.iter().position(|node| {
            matches!(&node.tip, Revision::Worktree(path) if path.trim_end_matches('/') == current)
        })
    }

    /// Whether the line starting at `top` holds `node`, on it or merged in.
    fn line_holds(&self, top: usize, node: usize) -> bool {
        let chain = self.chain_from(Some(top));
        chain.contains(&node) || self.sides(&chain).values().any(|side| side.contains(&node))
    }

    /// Keeps the list's line while the selection stays on it; else takes the
    /// line of a worktree holding the selection, the current one first, or
    /// starts at the selection.
    pub(super) fn follow_thread(&mut self) {
        let Some(&top) = self.selected_nodes.iter().max() else {
            return;
        };
        // The current worktree's line first, when it holds the selection;
        // then the line shown, to go back and forth along it; else the
        // selection's own, detached from any worktree.
        if let Some(worktree) = self
            .current_worktree_node()
            .filter(|&worktree| self.line_holds(worktree, top))
        {
            self.commit_list.thread = Some(self.graph.nodes[worktree].key.clone());
            return;
        }
        let line = self
            .commit_list
            .thread
            .as_deref()
            .and_then(|key| self.graph.nodes.iter().position(|node| node.key == key));
        if line.is_some_and(|line| self.line_holds(line, top)) {
            return;
        }
        self.commit_list.thread = Some(self.graph.nodes[top].key.clone());
    }

    /// The selected node when it is the only one.
    pub(super) fn single_node(&self) -> Option<(usize, &wtf_core::GraphNode)> {
        let [selected] = self.selected_nodes[..] else {
            return None;
        };
        Some((selected, self.graph.nodes.get(selected)?))
    }

    /// Files in the order the file tree lists them, folded folders included.
    pub(super) fn file_order(&self) -> Vec<usize> {
        file_tree(&self.files, self.worktree_split, &HashSet::new())
            .into_iter()
            .filter_map(|row| match row {
                TreeRow::File { index, .. } => Some(index),
                _ => None,
            })
            .collect()
    }

    /// The changed files as a tree of folders, under the unstaged and staged
    /// sections for a worktree.
    pub(super) fn file_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Made once a frame, for the count and the rows drawn alike.
        let rows = Rc::new(file_tree(
            &self.files,
            self.worktree_split,
            &self.collapsed_dirs,
        ));
        uniform_list(
            "files",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let theme = Theme::for_appearance(window.appearance());
                range
                    .filter_map(|k| rows.get(k).map(|row| (k, row)))
                    .map(|(k, row)| {
                        let item = div()
                            .id(("file-row", k))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w_full()
                            .h(px(FILE_ROW_HEIGHT))
                            .pr(px(8.))
                            .whitespace_nowrap()
                            .overflow_hidden();
                        let indent = |depth: usize| px(8. + depth as f32 * 14.);
                        match row {
                            TreeRow::Section(staged, count) => {
                                let title = if *staged { "Staged" } else { "Unstaged" };
                                item.pl(indent(0))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.secondary)
                                    .child(format!("{title} ({count})"))
                            }
                            TreeRow::Dir { key, label, depth } => {
                                let collapsed = this.collapsed_dirs.contains(key);
                                let path = match this.worktree_split {
                                    Some(_) => key
                                        .strip_prefix("staged:")
                                        .or_else(|| key.strip_prefix("unstaged:"))
                                        .unwrap_or(key),
                                    None => key,
                                };
                                let menu = super::this_path_menu(path.to_string(), cx);
                                let key = key.clone();
                                item.pl(indent(*depth))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Right, menu)
                                    .hover(|item| item.bg(theme.selection.opacity(0.5)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.collapsed_dirs.remove(&key) {
                                            this.collapsed_dirs.insert(key.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(panel_chevron(!collapsed, &theme))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme.secondary)
                                            .child(label.clone()),
                                    )
                            }
                            TreeRow::File { index, name, depth } => {
                                let index = *index;
                                let file = &this.files[index];
                                item.pl(indent(*depth))
                                    .cursor_pointer()
                                    .when(this.selected_file == Some(index), |item| {
                                        item.bg(theme.selection)
                                    })
                                    // Clicked again, a file scrolls the changes
                                    // back to it; double-clicked, it opens.
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, _, cx| {
                                            if event.click_count() == 2 {
                                                this.open_file(index, cx);
                                            } else if this.selected_file != Some(index)
                                                || this.is_stacked()
                                            {
                                                this.select_file(Some(index), cx);
                                            }
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        super::this_file_menu(index, cx),
                                    )
                                    .child(
                                        div()
                                            .w(px(10.))
                                            .font_family(preferences::code_font())
                                            .font_weight(preferences::code_weight())
                                            .text_xs()
                                            .text_color(theme.secondary)
                                            .child(match file.submodule {
                                                true => "⊞".to_string(),
                                                false => file.status.clone(),
                                            }),
                                    )
                                    .child(div().truncate().child(name.clone()))
                                    .children(old_name(file).map(|old| {
                                        div()
                                            .truncate()
                                            .text_color(theme.secondary)
                                            .child(format!("← {old}"))
                                    }))
                                    // A submodule not at the commit recorded:
                                    // Update checks that out.
                                    .when(
                                        file.submodule
                                            && this.stash_view.is_none()
                                            && this.submodule_behind(file.path()),
                                        |item| {
                                            let path = file.path().to_string();
                                            let running = this.updating_submodule(&path);
                                            item.child(div().flex_1()).child(
                                                div()
                                                    .id(("tree-update-sub", index))
                                                    .flex_none()
                                                    .mr(px(6.))
                                                    .px(px(5.))
                                                    .rounded(px(3.))
                                                    .text_xs()
                                                    .text_color(match running {
                                                        true => theme.secondary,
                                                        false => theme.accent,
                                                    })
                                                    .cursor_pointer()
                                                    .hover(|button| button.bg(theme.selection))
                                                    .child(match running {
                                                        true => "Updating…",
                                                        false => "Update",
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.update_submodule(
                                                                Some(path.clone()),
                                                                cx,
                                                            )
                                                        },
                                                    )),
                                            )
                                        },
                                    )
                                    // Its viewed mark, as on its header.
                                    .child(
                                        this.viewed_box(
                                            ("tree-viewed", index),
                                            index,
                                            11.,
                                            false,
                                            &theme,
                                            cx,
                                        )
                                        .ml_auto(),
                                    )
                            }
                        }
                    })
                    .collect()
            }),
        )
        .size_full()
        .py(px(4.))
    }
}

/// How many bars past the view have their summaries made ahead of being
/// seen, and about how many rows the view shows.
const SUMMARY_AHEAD: usize = 3;
const VIEW_ROWS: usize = 30;

/// A row of the commit list.
#[derive(Clone, PartialEq)]
pub(super) enum LineRow {
    /// A section title and a note on its right.
    Heading(String, String),
    /// The section of commits not on the upstream: how many, and the key
    /// their summary is kept by, empty for one commit, which needs none.
    Unpushed { count: usize, key: String },
    /// A worktree's changes, with its worktree, branch and upstream under
    /// them; `covered` when the diff shows them, `synced` when nothing
    /// waits to be pushed either.
    Uncommitted {
        node: usize,
        covered: bool,
        info: String,
        synced: bool,
    },
    /// A graph node's commit, by its place in the node.
    Commit {
        node: usize,
        at: usize,
        covered: bool,
        shared: bool,
        /// Not on the branch's upstream yet.
        unpushed: bool,
        /// On a branch merged into the line, under its merge.
        side: bool,
        /// On a merge that brought commits in: whether they are folded.
        merged: Option<bool>,
    },
    /// In place of a worktree's changes on a line no worktree is on, with
    /// the line's branch and upstream.
    Detached(String),
    /// The header of a bar of several commits.
    Bar {
        node: usize,
        /// How many of its commits, oldest first, it heads: those past
        /// them are in the section not pushed.
        count: usize,
        covered: bool,
        folded: bool,
    },
    /// One of the diff's commits, for a selection off the graph's lines.
    Loose(usize),
    /// The `k`-th commit a merge into a release line brought, which the
    /// graph leaves out: under the merge, the node's `at`-th commit.
    MergedIn {
        node: usize,
        at: usize,
        k: usize,
        covered: bool,
    },
}

/// How a row shared with another branch is tinted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tint {
    /// The graph lane whose color it takes: the other branch's.
    lane: usize,
    /// The first row under the fork, with a line over it.
    fork: bool,
}

/// Which nodes of the line `chain`, newest first, other branches share: from
/// each fork down, the lane of the branch parting there, and whether it parts
/// at that node. The main line's and release lines' commits are left out, as
/// they have a section of their own. `sides` are the nodes merged into the
/// line, and `own` is its branch.
fn shared_below_forks(
    graph: &WorkflowGraph,
    chain: &[usize],
    sides: &HashSet<usize>,
    own: Option<&str>,
) -> HashMap<usize, (usize, bool)> {
    let nodes = &graph.nodes;
    let is_commits = |index: usize| nodes[index].kind != wtf_core::NodeKind::Uncommitted;
    let mut shared = HashMap::new();
    let mut lane = None;
    for (at, &index) in chain.iter().enumerate() {
        let node = &nodes[index];
        if !is_commits(index) {
            continue;
        }
        if graph.on_main.get(index).copied().unwrap_or(false) || node.channel {
            break;
        }
        // Another branch's commits grow from here; the newest, of several.
        let grown = (0..nodes.len())
            .filter(|&i| is_commits(i) && nodes[i].parents.first() == Some(&index))
            .filter(|i| !chain.contains(i) && !sides.contains(i))
            .max_by_key(|&i| nodes[i].last_time)
            .map(|i| nodes[i].lane);
        // Or another branch ends here, and the line goes on past it.
        let ends = || {
            let past = chain[..at].iter().any(|&i| is_commits(i));
            let other = node.refs.iter().any(|name| {
                Some(name.as_str()) != own
                    && graph.branches.iter().any(|b| b.name == *name && !b.remote)
            });
            (past && other).then_some(node.lane)
        };
        let fork = grown.or_else(ends);
        lane = fork.or(lane);
        if let Some(lane) = lane {
            shared.insert(index, (lane, fork.is_some()));
        }
    }
    shared
}

/// A row in the tint of the branch sharing it. The line over a fork's first
/// row is laid over it, so the row keeps its height.
fn tinted(item: AnyElement, tint: Tint, theme: &Theme) -> AnyElement {
    let color = theme.lanes[tint.lane % theme.lanes.len()];
    div()
        .relative()
        .w_full()
        .bg(color.opacity(0.1))
        .child(item)
        .when(tint.fork, |row| {
            row.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(EDGE))
                    .bg(color),
            )
        })
        .into_any_element()
}

/// Where the list's line stands with its upstream.
struct LineSync {
    branch: String,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    /// The line's commits not on the upstream, by id.
    unpushed: HashSet<String>,
    /// The same, newest first.
    order: Vec<String>,
    /// How many commits the upstream lacks, as git counts them.
    count: usize,
}

/// A short id, the author's name and an age.
fn commit_detail(commit: &Commit, now: i64) -> String {
    format!(
        "{} · {} · {}",
        commit.short_id,
        commit.author,
        short_age(commit.time, now)
    )
}

/// A row the diff covers: a bar along its left edge.
fn bar(item: Stateful<gpui::Div>, theme: &Theme) -> Stateful<gpui::Div> {
    item.border_l(px(EDGE))
        .border_color(theme.accent)
        .pl(px(LIST_PADDING - EDGE))
}

/// How much of a row's padding the diff's edge takes.
fn edge(covered: bool) -> f32 {
    if covered { EDGE } else { 0. }
}

/// The width of the edge down the rows the diff covers.
const EDGE: f32 = 2.;

/// A bar's commit, set in under its chevron.
fn indented(item: Stateful<gpui::Div>, covered: bool) -> Stateful<gpui::Div> {
    item.pl(px(LIST_INDENT - edge(covered)))
}

/// A commit not pushed: an orange edge under the section's title.
fn unpushed_edge(item: Stateful<gpui::Div>, theme: &Theme) -> Stateful<gpui::Div> {
    item.relative().child(
        div()
            .absolute()
            .left(px(LIST_PADDING))
            .top(px(5.))
            .bottom(px(5.))
            .w(px(EDGE))
            .bg(theme.lanes[3]),
    )
}

/// A section title with a note on the right.
fn heading_with(text: String, note: String, theme: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .pl(px(LIST_PADDING))
        .pr(px(10.))
        .pt(px(14.))
        .pb(px(4.))
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.secondary)
        .flex()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(text.to_uppercase()),
        )
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::NORMAL)
                .child(note),
        )
}

/// A row outside the diff on the branch's own line: a click selects it.
fn hoverable(item: Stateful<gpui::Div>, theme: &Theme) -> Stateful<gpui::Div> {
    item.cursor_pointer()
        .hover(|item| item.bg(theme.selection.opacity(0.5)))
}

/// The key a bar's summary is kept by: its commits, newest first, as the
/// commit panel keys a selection's.
pub(super) fn bar_summary_key(node: &wtf_core::GraphNode) -> String {
    node.commits
        .iter()
        .rev()
        .map(|commit| commit.id.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// The key a merge's side branch is folded by.
fn side_key(merge: &wtf_core::GraphNode) -> String {
    format!("side:{}", merge.key)
}

/// Where a merge into a release line keeps whether what it brought is
/// folded.
fn merged_key(merge: &str) -> String {
    format!("merged:{merge}")
}

/// How far a chevron hangs out to the left of what it folds: back to the
/// list's edge, in line with the section titles.
const HANG: f32 = LIST_INDENT - LIST_PADDING;

/// A bar's caption, a line shorter than a commit's two.
const BAR_CAPTION_HEIGHT: f32 = 26.;

/// How much further in a merge's commits sit than the merge.
const SIDE_INDENT: f32 = 12.;

/// The most nodes a merge's side branch lists.
const MAX_SIDE: usize = 200;

#[cfg(test)]
mod tests {
    use wtf_core::{GraphNode, NodeKind};

    use super::*;

    fn node(kind: NodeKind, lane: usize, parent: Option<usize>, refs: &[&str]) -> GraphNode {
        GraphNode {
            key: String::new(),
            kind,
            lane,
            commits: Vec::new(),
            parents: parent.into_iter().collect(),
            first_time: 0,
            last_time: 0,
            refs: refs.iter().map(|name| name.to_string()).collect(),
            branch: None,
            tags: Vec::new(),
            stashes: Vec::new(),
            added: 0,
            removed: 0,
            base: None,
            tip: Revision::Commit(String::new()),
            channel: false,
        }
    }

    fn graph(nodes: Vec<GraphNode>, branches: &[&str]) -> WorkflowGraph {
        let mut graph = WorkflowGraph {
            nodes,
            main_node: Some(0),
            branches: branches
                .iter()
                .map(|name| wtf_core::Branch {
                    name: name.to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        graph.on_main = graph.main_history();
        graph
    }

    #[test]
    fn commits_below_a_fork_take_the_other_branchs_color() {
        // main 0, shared 1, then wip 2 and fix 3 from it, a worktree on each.
        let graph = graph(
            vec![
                node(NodeKind::Commits, 0, None, &["main"]),
                node(NodeKind::Commits, 1, Some(0), &[]),
                node(NodeKind::Commits, 1, Some(1), &["wip"]),
                node(NodeKind::Commits, 2, Some(1), &["fix"]),
                node(NodeKind::Uncommitted, 1, Some(2), &["wip"]),
                node(NodeKind::Uncommitted, 2, Some(3), &["fix"]),
            ],
            &["main", "wip", "fix"],
        );
        let none = HashSet::new();
        // Each sees the other's color, and main's commits have none.
        let fix = shared_below_forks(&graph, &[5, 3, 1, 0], &none, Some("fix"));
        assert_eq!(fix, HashMap::from([(1, (1, true))]));
        let wip = shared_below_forks(&graph, &[4, 2, 1, 0], &none, Some("wip"));
        assert_eq!(wip, HashMap::from([(1, (2, true))]));
        // A branch merged into the line did not part from it.
        let merged = shared_below_forks(&graph, &[4, 2, 1, 0], &HashSet::from([3]), Some("wip"));
        assert!(merged.is_empty());
    }

    #[test]
    fn a_branch_stacked_on_anothers_tip_shares_that_ones_commits() {
        // main 0, wip 1, and fix 2 from its tip.
        let graph = graph(
            vec![
                node(NodeKind::Commits, 0, None, &["main"]),
                node(NodeKind::Commits, 1, Some(0), &["wip"]),
                node(NodeKind::Commits, 2, Some(1), &["fix"]),
            ],
            &["main", "wip", "fix"],
        );
        let none = HashSet::new();
        let fix = shared_below_forks(&graph, &[2, 1, 0], &none, Some("fix"));
        assert_eq!(fix, HashMap::from([(1, (1, true))]));
        let wip = shared_below_forks(&graph, &[1, 0], &none, Some("wip"));
        assert_eq!(wip, HashMap::from([(1, (2, true))]));
        // The line's own branch ending below, as after a detached commit,
        // is no other one.
        let own = shared_below_forks(&graph, &[2, 1, 0], &none, Some("wip"));
        assert!(own.is_empty());
    }
}
