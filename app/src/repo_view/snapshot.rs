//! Snapshot mode: the repository as it is at the selection, every file
//! in a tree, the one open, and the commits that changed it.

use super::*;

/// What a file's history was read for.
#[derive(Clone, PartialEq)]
pub(super) struct HistoryKey {
    /// The folder git runs in: the repository, or the worktree shown.
    pub(super) dir: String,
    /// The newest commit of the line the history is read along.
    pub(super) tip: String,
    /// The state shown.
    pub(super) at: String,
    pub(super) file: String,
}

/// The repository as it is after the selection, shown in Snapshot mode:
/// every file, and the one open.
#[derive(Default)]
pub(super) struct Snapshot {
    /// Snapshot mode: the review shows whole files as they are after the
    /// selection, the Files panel the whole tree.
    pub(super) mode: bool,
    /// Its reads under way.
    pub(super) tasks: SnapshotTasks,
    pub(super) scroll: UniformListScrollHandle,
    /// The open file's rows as drawn: each a line's bytes, many to a line
    /// that wraps.
    pub(super) rows: RefCell<Rc<Vec<SnapshotRow>>>,
    /// How far the open file's code is scrolled sideways, and how far it
    /// can go, while its lines run on.
    pub(super) x: Cell<f32>,
    pub(super) max_x: Cell<f32>,
    /// A line to scroll the open file to once its rows are laid out: to
    /// the top, so far into it, or to the middle.
    pub(super) goto: Cell<Option<(usize, Option<f32>)>>,
    /// Text selected in the open file: which file, from where to where;
    /// and the press a drag is selecting it from.
    pub(super) selection: Option<(String, text_select::TextAt, text_select::TextAt)>,
    pub(super) selecting: Option<text_select::Press>,
    /// The state listed, its files, sorted, and a state being listed.
    pub(super) revision: Option<Revision>,
    pub(super) files: Vec<String>,
    /// Which of them are submodules.
    pub(super) submodules: HashSet<String>,
    pub(super) loading: Option<Revision>,
    /// The file open, and its text as last read: at which state, and
    /// whether it is there.
    pub(super) path: Option<String>,
    pub(super) text: Option<(Revision, String, Result<String, String>)>,
    pub(super) text_loading: Option<(Revision, String)>,
    /// A worktree's files changed on disk: read them again.
    pub(super) stale: bool,
    /// What the search field holds; the lines of text it found, for which
    /// query and state, and the query and state searched now.
    pub(super) search: crate::text_field::Field,
    pub(super) found: Option<(String, Revision, Vec<wtf_core::Found>)>,
    pub(super) searching: Option<(String, Revision)>,
    /// A line found and opened: shown marked, scrolled to once read.
    pub(super) found_line: Option<(String, u32)>,
    pub(super) only_changed: bool,
    /// Folders open in the tree: by a click, or on the way to a file opened.
    /// Only a click closes one.
    pub(super) open_folders: HashSet<String>,
    /// The commits that changed the open file along the selected line, newest
    /// first, for what they were read (folder, line tip, state, file), and
    /// which of them the shown state stands at.
    pub(super) history: Option<(HistoryKey, Vec<String>, Option<usize>)>,
    pub(super) history_loading: Option<HistoryKey>,
    /// A commit stepped to that the graph does not reach yet.
    pub(super) pending: Option<String>,
    /// The commits the header last showed, kept while the next ones load.
    pub(super) header: RefCell<Vec<Commit>>,
    /// The change marks and tints last shown, kept while the next ones load.
    pub(super) marks: RefCell<HashMap<String, String>>,
    pub(super) tints: RefCell<Option<(String, Rc<HashSet<u32>>)>>,
    /// Code colors of the open text, for the appearance they were made for.
    pub(super) colors: RefCell<Option<(bool, Rc<syntax::Colors>)>>,
    /// The open text's lines as drawn, those too long cut: made once a
    /// text is read, not every frame.
    pub(super) lines: RefCell<Option<Rc<Vec<String>>>>,
}

/// The Snapshot's reads under way.
#[derive(Default)]
pub(super) struct SnapshotTasks {
    /// Its files.
    pub(super) files: Option<Task<()>>,
    /// The open file's text.
    pub(super) text: Option<Task<()>>,
    /// The commits that changed the open file.
    pub(super) history: Option<Task<()>>,
    /// The lines of text a search finds.
    pub(super) search: Option<Task<()>>,
}

/// a file in each changed, the folders closed, and its rows.
#[derive(Default)]
pub(super) struct SnapshotTree {
    pub(super) entries: Vec<ChangedFile>,
    pub(super) folders: HashMap<String, bool>,
    pub(super) closed: HashSet<String>,
    pub(super) rows: Vec<TreeRow>,
}

/// The folders of a snapshot's files, each with whether a file in it changed.
pub(super) fn snapshot_folders(entries: &[ChangedFile]) -> HashMap<String, bool> {
    let mut folders: HashMap<String, bool> = HashMap::new();
    for entry in entries {
        let path = entry.path();
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash + 1;
            let changed = folders.entry(path[..at].to_string()).or_default();
            *changed |= !entry.status.is_empty();
        }
    }
    folders
}

impl RepoView {
    /// Switches between the changes and the snapshot; a snapshot opens on
    /// the file in view, or the first changed one.
    pub(super) fn set_snapshot_mode(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A snapshot shows one file at a time, picked in the files panel.
        if on && self.side_panel != Some(SidePanel::Files) {
            self.side_panel = Some(SidePanel::Files);
            self.update_menus(cx);
        }
        self.snapshot.mode = on;
        if on && self.snapshot.path.is_none() {
            let first = self
                .selected_file
                .and_then(|i| self.files.get(i))
                .or_else(|| self.files.first())
                .map(|file| file.path().to_string());
            if let Some(path) = first {
                self.open_snapshot_file(path);
            }
        }
        if !on {
            self.focus.focus(window);
        }
        self.update_menus(cx);
        cx.notify();
    }

    /// The state a snapshot shows: after the commits picked in the list,
    /// else after the selection, or a worktree's files on disk.
    pub(super) fn snapshot_revision(&self) -> Option<Revision> {
        // A commit stepped to is shown at once, before the list narrows.
        if let Some(id) = &self.pending_commit {
            return Some(Revision::Commit(id.clone()));
        }
        commit_range(&self.commits, &self.narrowed)
            .or_else(|| self.range.clone())
            .map(|(_, tip)| tip)
    }

    /// Lists the snapshot's files and reads the open one, when the state
    /// or the file changed, or a worktree's files did. What was read last
    /// stays in view meanwhile.
    pub(super) fn sync_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot.mode {
            return;
        }
        let (Some(repo), Some(revision)) = (self.repo_path.clone(), self.snapshot_revision())
        else {
            return;
        };
        let stale = std::mem::take(&mut self.snapshot.stale);
        self.sync_search(cx);
        let listed = self.snapshot.revision.as_ref() == Some(&revision) && !stale;
        if !listed && self.snapshot.loading.as_ref() != Some(&revision) {
            self.snapshot.loading = Some(revision.clone());
            let (repo, wanted, listing) = (repo.clone(), revision.clone(), revision.clone());
            let load = cx.background_executor().spawn(async move {
                let files = wtf_core::snapshot_files(&repo, &wanted);
                (files, wtf_core::snapshot_submodules(&repo, &wanted))
            });
            self.snapshot.tasks.files = Some(cx.spawn(async move |this, cx| {
                let (files, submodules) = load.await;
                this.update(cx, |this, cx| {
                    if this.snapshot.loading.as_ref() == Some(&listing) {
                        this.snapshot.loading = None;
                        this.snapshot.files = files.unwrap_or_default();
                        this.snapshot.submodules = submodules.into_iter().collect();
                        this.snapshot.revision = Some(listing);
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        // A commit stepped to beyond the graph is selected once it is in.
        if let Some(id) = self.snapshot.pending.clone()
            && let Some(node) = self.node_of_commit(&id)
        {
            self.snapshot.pending = None;
            self.select_commit(node, id, cx);
        }
        self.sync_history(&repo, &revision, &path, cx);
        let wanted = (revision.clone(), path.clone());
        let read = self
            .snapshot
            .text
            .as_ref()
            .is_some_and(|(r, p, _)| (r, p) == (&wanted.0, &wanted.1))
            && !stale;
        if read || self.snapshot.text_loading.as_ref() == Some(&wanted) {
            return;
        }
        self.snapshot.text_loading = Some(wanted.clone());
        let load = cx
            .background_executor()
            .spawn(async move { wtf_core::snapshot_file(&repo, &revision, &path) });
        self.snapshot.tasks.text = Some(cx.spawn(async move |this, cx| {
            let text = load.await.map_err(message);
            this.update(cx, |this, cx| {
                if this.snapshot.text_loading.as_ref() == Some(&wanted) {
                    this.snapshot.text_loading = None;
                    let (revision, path) = wanted;
                    this.keep_reading_position(&path, &text);
                    let found = this
                        .snapshot
                        .found_line
                        .as_ref()
                        .is_some_and(|(p, _)| *p == path);
                    this.snapshot.text = Some((revision, path, text));
                    this.snapshot.lines.replace(None);
                    if found {
                        this.scroll_to_found();
                    }
                    this.snapshot.colors.replace(None);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Whether the snapshot's text of `path` is of the state now selected.
    pub(super) fn snapshot_text_is_current(&self, path: &str) -> bool {
        let revision = self.snapshot_revision();
        self.snapshot
            .text
            .as_ref()
            .is_some_and(|(r, p, _)| p == path && Some(r) == revision.as_ref())
    }

    /// The lines of `path`, as it is after the selection, that the selection
    /// added or changed: from the diff the review loaded for it.
    fn changed_lines(&self, path: &str) -> HashSet<u32> {
        let index = self.files.iter().position(|file| file.path() == path);
        let diff = match index {
            Some(i) if self.selected_file == Some(i) && self.diff_pane.diff.is_some() => {
                self.diff_pane.diff.as_ref()
            }
            Some(i) => self.stack.diffs.get(i).and_then(|diff| diff.as_ref().ok()),
            None => None,
        };
        diff.into_iter()
            .flat_map(|diff| &diff.rows)
            .filter(|row| diff_view::is_change(row))
            .filter_map(|row| row.right.as_ref().map(|side| side.line_number))
            .collect()
    }

    /// Reads which commits changed the open file along the selected line,
    /// when the file, the line or the state changed.
    fn sync_history(
        &mut self,
        repo: &str,
        revision: &Revision,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let (dir, at) = match revision {
            Revision::Commit(id) => (repo.to_string(), id.clone()),
            Revision::Worktree(worktree) => (worktree.clone(), "HEAD".to_string()),
        };
        // Stepping through the file's own history keeps the line it was read
        // along, so its count holds; selecting elsewhere reads it anew.
        let kept_tip = self
            .snapshot
            .history
            .as_ref()
            .filter(|(key, history, _)| key.dir == dir && key.file == path && history.contains(&at))
            .map(|(key, _, _)| key.tip.clone());
        let tip = kept_tip
            .or_else(|| self.line_tip())
            .unwrap_or_else(|| at.clone());
        let key = HistoryKey {
            dir,
            tip,
            at,
            file: path.to_string(),
        };
        let read = self
            .snapshot
            .history
            .as_ref()
            .is_some_and(|(k, _, _)| *k == key);
        if read || self.snapshot.history_loading.as_ref() == Some(&key) {
            return;
        }
        self.snapshot.history_loading = Some(key.clone());
        let wanted = key.clone();
        let load = cx.background_executor().spawn(async move {
            wtf_core::file_history(&wanted.dir, &wanted.tip, &wanted.at, &wanted.file)
        });
        self.snapshot.tasks.history = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                if this.snapshot.history_loading.as_ref() == Some(&key) {
                    this.snapshot.history_loading = None;
                    let (history, at) = result.unwrap_or_default();
                    this.snapshot.history = Some((key, history, at));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The newest commit of the selected node's line: its lane followed to
    /// its end, so later changes to the file can be stepped to.
    fn line_tip(&self) -> Option<String> {
        let (mut at, node) = self.single_node()?;
        if node.kind == wtf_core::NodeKind::Uncommitted {
            return None;
        }
        while let Some(next) = self.graph.nodes.iter().position(|child| {
            child.kind != wtf_core::NodeKind::Uncommitted
                && child.lane == node.lane
                && child.parents.first() == Some(&at)
        }) {
            at = next;
        }
        Some(self.graph.nodes[at].commits.last()?.id.clone())
    }

    /// The graph node holding a commit.
    pub(super) fn node_of_commit(&self, id: &str) -> Option<usize> {
        self.graph.nodes.iter().position(|node| {
            node.kind != wtf_core::NodeKind::Uncommitted
                && node.commits.iter().any(|commit| commit.id == id)
        })
    }

    /// The commits the open file changed in before and after the shown
    /// state, and which change of how many it stands at.
    fn file_steps(&self) -> Option<(Option<String>, Option<String>, usize, usize)> {
        let (_, history, at) = self.snapshot.history.as_ref()?;
        // Before the file's first change: the way on is to where it is added.
        let Some(at) = *at else {
            return Some((None, history.last().cloned(), 0, history.len()));
        };
        let current = match self.snapshot_revision()? {
            Revision::Commit(id) => Some(id),
            Revision::Worktree(_) => None,
        };
        let on_change = current.as_deref() == history.get(at).map(String::as_str);
        let older = match on_change {
            true => history.get(at + 1),
            false => history.get(at),
        };
        let newer = match current {
            Some(_) => at.checked_sub(1).and_then(|newer| history.get(newer)),
            None => None,
        };
        Some((
            older.cloned(),
            newer.cloned(),
            history.len() - at,
            history.len(),
        ))
    }

    /// Steps to the commit the open file changed in before or after this
    /// state: selects it, so the graph and the commit list follow.
    fn step_file(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some((before, after, _, _)) = self.file_steps() else {
            return;
        };
        let Some(id) = (if older { before } else { after }) else {
            return;
        };
        match self.node_of_commit(&id) {
            Some(node) => self.select_commit(node, id, cx),
            // Not in the graph, as on an old merged branch it leaves out:
            // shown on its own, as the graph cannot select it.
            None => self.show_commit_off_graph(id, cx),
        }
        cx.notify();
    }

    /// Shows a commit the graph has no node for: its changes from its first
    /// parent, its own commit listed alone.
    pub(super) fn show_commit_off_graph(&mut self, id: String, cx: &mut Context<Self>) {
        self.set_selection(Vec::new(), cx);
        self.range = Some((Some(format!("{id}^")), Revision::Commit(id)));
        self.outside_graph = true;
        self.load_commits(cx);
        self.load_files(None, cx);
        cx.notify();
    }

    /// The bar over a snapshot's file: its path, and buttons to the commits
    /// it changed in before and after.
    pub(super) fn file_steps_bar(
        &self,
        path: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let steps = self.file_steps();
        let (older, newer) = steps
            .as_ref()
            .map_or((false, false), |(o, n, _, _)| (o.is_some(), n.is_some()));
        let menu = this_path_menu(path.to_string(), cx);
        let switch = previews::previewable(path)
            .then(|| self.preview_switch("snapshot-preview", path, theme, cx));
        let button = |id: &'static str, label: &'static str, on: bool, older: bool| {
            crate::button::button(id, crate::button::Kind::Normal, theme)
                .px(px(8.))
                .when(!on, |button| {
                    button
                        .text_color(theme.secondary)
                        .opacity(0.5)
                        .cursor_default()
                })
                .when(on, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| this.step_file(older, cx)))
                })
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme.separator)
            .text_sm()
            .child(
                div()
                    .id("file-steps-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .on_mouse_down(MouseButton::Right, menu)
                    .child(path.to_string()),
            )
            .children(switch)
            .children(steps.as_ref().map(|(_, _, at, of)| {
                div().text_xs().text_color(theme.secondary).child(match at {
                    0 => "not added yet".to_string(),
                    at => format!("change {at} of {of}"),
                })
            }))
            .child(button("file-older", "◀ Older change", older, true))
            .child(button("file-newer", "Newer change ▶", newer, false))
            .into_any_element()
    }

    /// Before another version of the open file replaces the one shown, moves
    /// the view so the line at its top stays there: carried through what
    /// changed between them, so the reader keeps their place.
    fn keep_reading_position(&self, path: &str, text: &Result<String, String>) {
        let (Some((_, shown, Ok(old))), Ok(new)) = (&self.snapshot.text, text) else {
            return;
        };
        if shown != path || old == new {
            return;
        }
        let offset = self.snapshot.scroll.0.borrow().base_handle.offset();
        let row = diff_view::row_height();
        let scrolled = f32::from(-offset.y).max(0.);
        let top = (scrolled / row) as usize;
        let within = scrolled - top as f32 * row;
        // Rows are lines, or parts of them where lines wrap.
        let line = self
            .snapshot
            .rows
            .borrow()
            .get(top)
            .map_or(top, |row| row.line);
        let carried = wtf_core::carry_line(old, new, line);
        self.snapshot.goto.set(Some((carried, Some(within))));
    }

    /// Opens a file in the snapshot, with the folders on the way to it.
    pub(super) fn open_snapshot_file(&mut self, path: String) {
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash + 1;
            self.snapshot.open_folders.insert(path[..at].to_string());
        }
        self.snapshot.path = Some(path);
    }

    /// The selection's changes by path: how each file changed.
    pub(super) fn changed_paths(&self) -> HashMap<String, String> {
        if self.files_task.is_some() {
            return self.snapshot.marks.borrow().clone();
        }
        let marks: HashMap<String, String> = self
            .files
            .iter()
            .map(|file| (file.path().to_string(), file.status.clone()))
            .collect();
        self.snapshot.marks.replace(marks.clone());
        marks
    }

    /// The snapshot's files as the tree lists them, with how the
    /// selection changed them; files it deleted are listed too.
    fn snapshot_entries(&self) -> Vec<ChangedFile> {
        let changed = self.changed_paths();
        let deleted = changed
            .iter()
            .filter(|(_, status)| status.as_str() == "D")
            .map(|(path, _)| path.clone());
        // The open file stays listed, there or not, so it is never lost.
        let open = self.snapshot.path.clone();
        let mut paths: Vec<String> = self
            .snapshot
            .files
            .iter()
            .cloned()
            .chain(deleted)
            .chain(open)
            .collect();
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .filter(|path| {
                let open = self.snapshot.path.as_ref() == Some(path);
                open || !self.snapshot.only_changed || changed.contains_key(path)
            })
            .map(|path| ChangedFile {
                status: changed.get(&path).cloned().unwrap_or_default(),
                old_path: None,
                new_path: Some(path),
                old_id: String::new(),
                new_id: String::new(),
                worktree: None,
                submodule: false,
            })
            .collect()
    }

    /// Folders of the snapshot tree that are closed: those without changes,
    /// unless opened, and those with changes the user closed.
    /// `folders` are the tree's, from [`snapshot_folders`]: worked out once
    /// per drawing, as they take a walk over every file.
    fn snapshot_closed(&self, folders: &HashMap<String, bool>) -> HashSet<String> {
        // Folders open and close by hand only, so stepping through versions
        // leaves the tree as it is: closed at first, but for the way to the
        // open file. A click turns one from how it starts.
        folders
            .keys()
            .filter(|folder| !self.snapshot.open_folders.contains(*folder))
            .cloned()
            .collect()
    }

    /// The Snapshot's tree as it is drawn now: it takes a walk over every
    /// file of the repository, so it is made once a frame.
    fn snapshot_tree(&self) -> SnapshotTree {
        let entries = self.snapshot_entries();
        let folders = snapshot_folders(&entries);
        let closed = self.snapshot_closed(&folders);
        let rows = file_tree(&entries, None, &closed);
        SnapshotTree {
            entries,
            folders,
            closed,
            rows,
        }
    }

    /// Whether the snapshot lists `path`; its files are sorted.
    fn snapshot_has(&self, path: &str) -> bool {
        self.snapshot
            .files
            .binary_search_by(|file| file.as_str().cmp(path))
            .is_ok()
    }

    /// The Files panel in Snapshot mode: a search, and the whole tree with
    /// the selection's changes marked, or what the search found.
    pub(super) fn snapshot_list(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.snapshot_search_focus.is_focused(window);
        let only = self.snapshot.only_changed;
        // While a search lists what it found, the tree is not drawn.
        let searching = !self.snapshot.search.text().trim().is_empty();
        let tree = Rc::new(match searching {
            true => SnapshotTree::default(),
            false => self.snapshot_tree(),
        });
        let list = uniform_list(
            "snapshot-files",
            tree.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let theme = Theme::for_appearance(window.appearance());
                let SnapshotTree {
                    entries,
                    folders,
                    closed,
                    rows,
                } = &*tree;
                range
                    .filter_map(|k| rows.get(k).map(|row| (k, row)))
                    .map(|(k, row)| {
                        let item = div()
                            .id(("snapshot-row", k))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w_full()
                            .h(px(FILE_ROW_HEIGHT))
                            .pr(px(8.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_pointer()
                            .hover(|item| item.bg(theme.selection.opacity(0.5)));
                        let indent = |depth: usize| px(8. + depth as f32 * 14.);
                        match row {
                            TreeRow::Dir { key, label, depth } => {
                                let closed = closed.contains(key);
                                // Something changed inside: a mark, the
                                // folder stays as it is.
                                let changed = folders.get(key).copied().unwrap_or(false);
                                let key = key.clone();
                                item.pl(indent(*depth))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        this_path_menu(key.clone(), cx),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.snapshot.open_folders.remove(&key) {
                                            this.snapshot.open_folders.insert(key.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(panel_chevron(!closed, &theme))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme.secondary)
                                            .child(label.clone()),
                                    )
                                    .when(changed, |item| {
                                        item.child(
                                            div()
                                                .flex_none()
                                                .size(px(6.))
                                                .rounded(px(3.))
                                                .bg(theme.accent),
                                        )
                                    })
                            }
                            TreeRow::File { index, name, depth } => {
                                let file = &entries[*index];
                                let path = file.path().to_string();
                                let open = this.snapshot.path.as_deref() == Some(path.as_str());
                                let deleted = file.status == "D";
                                let missing = this.snapshot.revision.is_some()
                                    && !deleted
                                    && !this.snapshot_has(&path);
                                let submodule = this.snapshot.submodules.contains(&path);
                                let open_path = path.clone();
                                item.pl(indent(*depth))
                                    .when(open, |item| item.bg(theme.selection))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        this_path_menu(path.clone(), cx),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_snapshot_file(path.clone());
                                        this.snapshot.scroll.scroll_to_item(0, ScrollStrategy::Top);
                                        // Its changes load too, for its tints.
                                        let index =
                                            this.files.iter().position(|file| file.path() == path);
                                        if index.is_some() && this.selected_file != index {
                                            this.select_file(index, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .w(px(10.))
                                            .font_family(preferences::code_font())
                                            .font_weight(preferences::code_weight())
                                            .text_xs()
                                            .text_color(theme.accent)
                                            .child(match submodule {
                                                true => "⊞".to_string(),
                                                false => file.status.clone(),
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .when(file.status.is_empty(), |name| {
                                                name.text_color(theme.secondary)
                                            })
                                            .when(deleted, |name| name.line_through())
                                            .when(missing, |name| {
                                                name.italic().text_color(theme.secondary)
                                            })
                                            .child(name.clone()),
                                    )
                                    // A submodule opens as a tab of its own.
                                    .when(submodule, |item| {
                                        item.child(div().flex_1()).child(
                                            div()
                                                .id(("snapshot-open-sub", k))
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.accent)
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.open_submodule(&open_path, cx)
                                                }))
                                                .child("Open"),
                                        )
                                    })
                            }
                            TreeRow::Section(..) => item,
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .py(px(4.));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .p(px(6.))
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .id("snapshot-search")
                            .track_focus(&self.snapshot_search_focus)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                let keystroke = &event.keystroke;
                                match keystroke.key.as_str() {
                                    "escape" if this.snapshot.search.text().is_empty() => {
                                        this.focus.focus(window);
                                    }
                                    "escape" => this.snapshot.search.edit.set_text(""),
                                    "enter" => {}
                                    _ if this.snapshot.search.key(keystroke, cx) => {}
                                    _ => return,
                                }
                                this.snapshot.found_line = None;
                                this.sync_search(cx);
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.snapshot_search_focus.focus(window);
                                cx.notify();
                            }))
                            .flex_1()
                            .min_w_0()
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .px(px(6.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if focused {
                                theme.accent
                            } else {
                                theme.separator
                            })
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(self.snapshot.search.render(
                                "snapshot-search-text",
                                "Search",
                                focused,
                                true,
                                Vec::new(),
                                &self.snapshot_search_focus,
                                theme,
                                |this: &mut Self| Some(&mut this.snapshot.search),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .id("snapshot-only-changed")
                            .flex_none()
                            .px(px(6.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.separator)
                            .text_xs()
                            .cursor_pointer()
                            .when(only, |toggle| toggle.bg(theme.selection))
                            .hover(|toggle| toggle.bg(theme.selection))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.snapshot.only_changed = !this.snapshot.only_changed;
                                cx.notify();
                            }))
                            .child("Changed"),
                    ),
            )
            .child(match searching {
                false => list.into_any_element(),
                true => self.search_list(cx),
            })
            .into_any_element()
    }

    /// The open file, whole, as it is in the snapshot; while another state
    /// is read, the last one read stays.
    pub(super) fn snapshot_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(revision) = self.snapshot_revision() else {
            return placeholder("Nothing selected", None, theme);
        };
        let Some(path) = self.snapshot.path.clone() else {
            let hint = "Pick a file in the Files panel (⌘R).";
            return placeholder("No file open", Some(hint.into()), theme);
        };
        let text = match &self.snapshot.text {
            Some((_, shown, text)) if *shown == path => text,
            _ => return placeholder("Loading…", None, theme),
        };
        let listed = self.snapshot.revision.as_ref() == Some(&revision);
        let missing = listed && !self.snapshot_has(&path);
        let text = match (text, missing) {
            // The file stays open where it is missing: it is added later, or
            // was deleted by here.
            (_, true) => {
                let not_yet = self
                    .snapshot
                    .history
                    .as_ref()
                    .is_some_and(|(_, history, at)| at.is_none() && !history.is_empty());
                let (title, hint) = match not_yet {
                    true => (
                        "Doesn't exist yet",
                        format!("{path} is added in a later commit: Newer change ▶ goes there."),
                    ),
                    false => (
                        "Deleted",
                        format!("{path} was deleted before this version."),
                    ),
                };
                return placeholder(title, Some(hint), theme);
            }
            (Err(error), _) => return placeholder(&path, Some(error.clone()), theme),
            (Ok(text), _) => text,
        };
        // A line too long to draw, as a minified file's, is cut.
        let lines = self
            .snapshot
            .lines
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(
                    text.lines()
                        .map(|line| wtf_core::cap_line(line).into_owned())
                        .collect(),
                )
            })
            .clone();
        let dark = theme.background.l < 0.5;
        let colors = {
            let cached = self.snapshot.colors.borrow().clone();
            match cached {
                Some((made_dark, colors)) if made_dark == dark => colors,
                _ => {
                    let diff = FileDiff::new(
                        String::new(),
                        lines
                            .iter()
                            .enumerate()
                            .map(|(i, line)| wtf_core::DiffRow {
                                left: None,
                                right: Some(wtf_core::DiffSide {
                                    line_number: i as u32 + 1,
                                    text: line.clone(),
                                    changes: Vec::new(),
                                }),
                            })
                            .collect(),
                    );
                    let colors = Rc::new(syntax::colors(&path, &diff, dark));
                    self.snapshot.colors.replace(Some((dark, colors.clone())));
                    colors
                }
            }
        };
        let foreground = theme.foreground;
        let secondary = theme.secondary;
        let inserted = theme.inserted;
        // A line a search found and opened shows marked.
        let marked = self
            .snapshot
            .found_line
            .as_ref()
            .filter(|(found, _)| *found == path)
            .map(|(_, line)| *line);
        let selection = theme.selection;
        // Lines the selection added or changed, from its diff of the file,
        // when the state shown is the selection's own.
        let fresh = self.snapshot_text_is_current(&path)
            && self.files_task.is_none()
            && !self.stack.loading
            && !self.diff_pane.loading;
        let kept = self.snapshot.tints.borrow().clone();
        let changed: Rc<HashSet<u32>> = match (fresh, kept) {
            (true, _) => {
                let lines = Rc::new(self.changed_lines(&path));
                self.snapshot
                    .tints
                    .replace(Some((path.clone(), lines.clone())));
                lines
            }
            (false, Some((shown, lines))) if shown == path => lines,
            (false, _) => Rc::new(HashSet::new()),
        };
        let selected = self
            .snapshot
            .selection
            .as_ref()
            .filter(|(shown, _, _)| *shown == path)
            .map(|&(_, anchor, head)| (anchor.min(head), anchor.max(head)));
        // Long lines wrap at the view's edge, or run on and scroll sideways.
        let wraps = match self.diff_pane.wrap {
            WrapMode::Wrap => true,
            WrapMode::NoWrap => false,
            WrapMode::Auto => self.wrap_rule.takes(&path, 0),
        };
        let width = f32::from(
            self.snapshot
                .scroll
                .0
                .borrow()
                .base_handle
                .bounds()
                .size
                .width,
        );
        let char_width = stack::code_char_width(window).max(1.);
        let room = (width - diff_view::gutter_width()).max(0.);
        // JSON, previewed: a tree to fold.
        if self.shows_preview(&path) && crate::json_view::is_json(&path) {
            let root = crate::json_view::file_tree(text);
            let tree = format!("snapshot:{path}");
            return div()
                .id("snapshot-json")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .child(
                    div()
                        .px(px(16.))
                        .py(px(8.))
                        .child(self.json_page(&tree, &root, false, theme, cx)),
                )
                .into_any_element();
        }
        // Markdown, previewed: as it reads, the blocks changed marked.
        if self.shows_preview(&path) && crate::markdown::is_markdown(&path) {
            let blocks = crate::markdown::file_doc(text, &|n| changed.contains(&n));
            return div()
                .id("snapshot-preview")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .child(
                    div()
                        .max_w(px(PREVIEW_WIDTH))
                        .px(px(32.))
                        .py(px(24.))
                        .child(crate::markdown::render(&blocks, theme)),
                )
                .into_any_element();
        }
        let cols = (wraps && room > 0.).then(|| ((room / char_width).floor() as usize).max(1));
        let rows: Rc<Vec<SnapshotRow>> = Rc::new(snapshot_rows(&lines, cols));
        self.snapshot.rows.replace(rows.clone());
        let widest = match cols {
            Some(_) => 0,
            None => lines
                .iter()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0),
        };
        let max_x = (widest as f32 * char_width - room + 8.).max(0.);
        self.snapshot.max_x.set(max_x);
        if let Some(hit) = self.find_reveal() {
            self.snapshot.goto.set(Some((hit.row, None)));
            if let (None, Some(text)) = (cols, lines.get(hit.row)) {
                let x = self.snapshot.x.get();
                let x = Self::reveal_sideways(text, &hit.range, x, room, char_width, max_x);
                self.snapshot.x.set(x);
            }
        }
        let hits = self.find_hits();
        let current = self.find.current();
        let (found, found_current) = (theme.found, theme.found_current);
        let x = self.snapshot.x.get().min(max_x);
        self.snapshot.x.set(x);
        if let Some((line, within)) = self.snapshot.goto.take() {
            let at = rows.partition_point(|row| row.line < line);
            match within {
                Some(within) => {
                    let handle = &self.snapshot.scroll.0.borrow().base_handle;
                    let offset = handle.offset();
                    let y = at as f32 * diff_view::row_height() + within;
                    handle.set_offset(point(offset.x, px(-y)));
                }
                None => self
                    .snapshot
                    .scroll
                    .scroll_to_item(at, ScrollStrategy::Center),
            }
        }
        uniform_list(
            "snapshot-text",
            rows.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|k| {
                        let SnapshotRow {
                            line: i,
                            start,
                            end,
                        } = rows[k];
                        let whole = &lines[i];
                        let line = &whole[start..end];
                        let spans = colors.right.get(&(i as u32 + 1));
                        let highlights: Vec<_> = spans
                            .into_iter()
                            .flatten()
                            .filter(|(range, _)| {
                                range.end <= whole.len()
                                    && whole.is_char_boundary(range.start)
                                    && whole.is_char_boundary(range.end)
                                    && range.end > start
                                    && range.start < end
                            })
                            .map(|(range, color)| {
                                (
                                    range.start.max(start) - start..range.end.min(end) - start,
                                    HighlightStyle {
                                        color: Some(*color),
                                        ..Default::default()
                                    },
                                )
                            })
                            .collect();
                        let picked = selected.and_then(|(from, to)| {
                            (from.row..=to.row).contains(&i).then(|| {
                                let a = if i == from.row { from.byte } else { 0 };
                                let b = if i == to.row { to.byte } else { whole.len() };
                                a.clamp(start, end) - start..b.clamp(start, end) - start
                            })
                        });
                        let from = hits.partition_point(|hit| hit.row < i);
                        let marks: Vec<_> = hits[from..]
                            .iter()
                            .enumerate()
                            .take_while(|(_, hit)| hit.row == i)
                            .filter_map(|(k, hit)| {
                                let a = hit.range.start.clamp(start, end);
                                let b = hit.range.end.clamp(start, end);
                                let color = match from + k == current {
                                    true => found_current,
                                    false => found,
                                };
                                (a < b).then(|| (a - start..b - start, color))
                            })
                            .collect();
                        let highlights = diff_view::with_selection(
                            diff_view::with_marks(
                                diff_view::covering(highlights, line.len()),
                                marks,
                            ),
                            picked,
                            selection,
                        );
                        div()
                            .id(("snapshot-line", k))
                            .flex()
                            .w_full()
                            .h(px(diff_view::row_height()))
                            .cursor(gpui::CursorStyle::IBeam)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    this.press_snapshot(k, event, window, cx)
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, event: &gpui::MouseMoveEvent, window, cx| {
                                    this.drag_snapshot(k, event, window, cx)
                                },
                            ))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .when(changed.contains(&(i as u32 + 1)), |row| row.bg(inserted))
                            .when(marked == Some(i as u32 + 1), |row| row.bg(selection))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(diff_view::gutter_width()))
                                    .pr(px(8.))
                                    .text_right()
                                    .text_color(secondary)
                                    .when(start == 0, |gutter| gutter.child((i + 1).to_string())),
                            )
                            .child(div().flex_1().min_w_0().overflow_hidden().child(
                                div().ml(px(-x)).text_color(foreground).child(
                                    StyledText::new(line.to_string()).with_highlights(highlights),
                                ),
                            ))
                    })
                    .collect()
            }),
        )
        .track_scroll(self.snapshot.scroll.clone())
        .size_full()
        .on_scroll_wheel(cx.listener(Self::scroll_snapshot_sideways))
        .font_family(preferences::code_font())
        .font_weight(preferences::code_weight())
        .text_size(px(preferences::code_size()))
        .line_height(px(diff_view::row_height()))
        .into_any_element()
    }
}

/// A row of the Snapshot file: line `line`'s bytes `start..end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SnapshotRow {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

/// The rows `lines` show in: one a line, or wrapped at `cols` characters,
/// as many as each needs.
pub(super) fn snapshot_rows(lines: &[String], cols: Option<usize>) -> Vec<SnapshotRow> {
    let mut rows = Vec::with_capacity(lines.len());
    for (line, text) in lines.iter().enumerate() {
        let Some(cols) = cols.filter(|&cols| text.len() > cols) else {
            rows.push(SnapshotRow {
                line,
                start: 0,
                end: text.len(),
            });
            continue;
        };
        let bytes: Vec<usize> = text
            .char_indices()
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        let starts = diff_view::wrap_starts(text, cols);
        for (k, &from) in starts.iter().enumerate() {
            let to = starts.get(k + 1).map_or(text.len(), |&to| bytes[to]);
            rows.push(SnapshotRow {
                line,
                start: bytes[from],
                end: to,
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_lines_wrap_at_spaces_into_rows_of_their_bytes() {
        let lines = vec!["short".to_string(), "один два три".to_string()];
        let rows = |cols| -> Vec<(usize, usize, usize)> {
            snapshot_rows(&lines, cols)
                .into_iter()
                .map(|row| (row.line, row.start, row.end))
                .collect()
        };
        assert_eq!(rows(None), [(0, 0, 5), (1, 0, lines[1].len())]);
        // "один " is 9 bytes; "два три", 7 characters, fits in the rest.
        assert_eq!(rows(Some(8)), [(0, 0, 5), (1, 0, 9), (1, 9, 22)]);
        assert_eq!(
            rows(Some(5)),
            [(0, 0, 5), (1, 0, 9), (1, 9, 16), (1, 16, 22)]
        );
    }
}
