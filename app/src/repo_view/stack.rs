//! The all-files view: every file's diff in one list, with sections and hunks.

use super::*;

/// The all-files view: its rows, and the diffs they are made from.
#[derive(Default)]
pub(super) struct Stack {
    pub items: Vec<StackItem>,
    /// The longest line among the rows it shows, in characters: as far as
    /// its code scrolls sideways.
    pub widest: usize,
    pub diffs: Vec<Result<FileDiff, String>>,
    /// The files `diffs` were made from: until a refresh brings new diffs,
    /// the view's `files` may hold others at the same places.
    pub files: Vec<ChangedFile>,
    pub loading: bool,
    pub scroll: UniformListScrollHandle,
    pub task: Option<Task<()>>,
}

impl RepoView {
    /// Loads every file's diff for the all-files view.
    pub(super) fn load_stacked(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(repo_path) = self.repo_path.clone() else {
            return;
        };
        if !refresh {
            self.stack.items.clear();
            self.stack.diffs.clear();
            self.stack.files.clear();
            self.stack.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.stack.loading = true;
        }
        let (files, mode) = (self.files.clone(), self.diff_pane.mode);
        // With too many files to open at once, folded ones wait to be opened
        // before their diffs are worked out.
        let skip: Vec<bool> = files
            .iter()
            .map(|file| self.many_files() && self.is_folded(file.path()))
            .collect();
        let text_diff = preferences::text_diff_rule(&repo_path);
        let load = cx.background_executor().spawn(async move {
            let diffs = files
                .iter()
                .zip(skip)
                .map(|(file, skip)| match skip {
                    true => Err(NOT_LOADED.to_string()),
                    false => {
                        wtf_core::file_diff(&repo_path, file, mode, &text_diff).map_err(message)
                    }
                })
                .collect::<Vec<_>>();
            (files, diffs)
        });
        self.stack.task = Some(cx.spawn(async move |this, cx| {
            let (files, diffs) = load.await;
            this.update(cx, |this, cx| {
                this.stack.loading = false;
                // Picked lines only stay picked while their file's diff holds.
                if let Some((file, _)) = &this.line_selection
                    && (this.stack.diffs.get(*file) != diffs.get(*file)
                        || this.stack.files.get(*file) != files.get(*file))
                {
                    this.line_selection = None;
                }
                if let Some(selection) = &this.text_selection
                    && (this.stack.diffs.get(selection.file) != diffs.get(selection.file)
                        || this.stack.files.get(selection.file) != files.get(selection.file))
                {
                    this.text_selection = None;
                }
                this.stack.diffs = diffs;
                this.stack.files = files;
                this.syntax.borrow_mut().clear();
                this.syntax_generation.set(this.syntax_generation.get() + 1);
                this.restack();
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Notes which of the files Settings always wrap.
    pub(super) fn note_wrapped_files(&mut self) {
        let rule = self
            .repo_path
            .as_deref()
            .map(preferences::wrap_rule)
            .unwrap_or_default();
        self.wrapped_files = self
            .files
            .iter()
            .map(|file| rule.takes(file.path(), 0))
            .collect();
        self.wrap_rule = rule;
    }

    pub(super) fn restack(&mut self) {
        self.note_wrapped_files();
        let folded: Vec<bool> = self
            .files
            .iter()
            .map(|file| self.is_folded(file.path()))
            .collect();
        self.stack.items = stack_items(
            &self.stack.diffs,
            &folded,
            self.worktree_split,
            self.folded_sections,
            self.many_files(),
            &|file| self.file_cols(file),
            &|file| {
                self.files
                    .get(file)
                    .and_then(|file| self.revealed_rows.get(file.path()))
                    .cloned()
                    .unwrap_or_default()
            },
            self.diff_pane.one_column.get(),
        );
        self.preview_stack();
        // Only changed rows shown count: folded files, the lines between
        // hunks and the unchanged ones around changes do not.
        self.stack.widest = self
            .stack
            .items
            .iter()
            .filter_map(|item| match *item {
                // Wrapped, a file's lines never scroll sideways.
                StackItem::Row { file, .. } if self.wraps_file(file) => None,
                StackItem::Row { file, row, part: 0 } => match self.stack.diffs.get(file) {
                    Some(Ok(diff)) => self.shown_rows(diff).get(row),
                    _ => None,
                },
                _ => None,
            })
            .map(|row| diff_view::widest_changed(std::slice::from_ref(row)))
            .max()
            .unwrap_or(0);
    }

    /// Markdown files open in the all-files view show as they read: their
    /// page in place of their rows, hunks and gaps, over as many rows as it
    /// is tall.
    fn preview_stack(&mut self) {
        self.previews.clear();
        for (file, diff) in self.stack.diffs.iter().enumerate() {
            let Some(path) = self
                .files
                .get(file)
                .filter(|file| !file.submodule && self.shows_preview(file.path()))
                .map(|file| file.path().to_string())
            else {
                continue;
            };
            if let Ok(diff) = diff
                && diff.binary.is_none()
                && let Some(preview) =
                    Preview::of_diff(&path, diff, self.diff_pane.one_column.get())
            {
                self.previews.insert(file, Rc::new(preview));
            }
        }
        if self.previews.is_empty() {
            return;
        }
        let mut items = Vec::with_capacity(self.stack.items.len());
        let mut after_header = None;
        for item in std::mem::take(&mut self.stack.items) {
            let previewed = |file: usize| self.previews.contains_key(&file);
            match item {
                // A hunk's header goes with the pad row above it.
                StackItem::Hunk { file, .. } if previewed(file) => {
                    if matches!(items.last(), Some(StackItem::HeaderPad)) {
                        items.pop();
                    }
                }
                StackItem::Row { file, .. } | StackItem::Gap { file, .. } if previewed(file) => {}
                // "No visible changes" under a previewed file: it shows.
                StackItem::Note(_) if after_header.is_some() => {}
                StackItem::Header(file) if previewed(file) => {
                    items.push(StackItem::Header(file));
                    // Folded, the header alone shows, as for any file.
                    let folded = self
                        .files
                        .get(file)
                        .is_some_and(|file| self.is_folded(file.path()));
                    let count = match folded {
                        true => 0,
                        false => self.preview_row_count(file),
                    };
                    items.extend((0..count).map(|line| StackItem::Preview(file, line)));
                    after_header = Some(file);
                    continue;
                }
                item => items.push(item),
            }
            after_header = None;
        }
        self.stack.items = items;
    }

    /// How many rows file `file`'s preview takes: as it drew last, or as
    /// it is guessed to before it has.
    pub(super) fn preview_row_count(&self, file: usize) -> usize {
        let (Some(preview), Some(path)) = (
            self.previews.get(&file),
            self.files.get(file).map(|file| file.path()),
        ) else {
            return 0;
        };
        // A tree's rows are its lines.
        let page = match &**preview {
            Preview::Json(root) => return self.json_rows(path, root, true) + 1,
            Preview::Markdown(page) => page,
        };
        let estimate = || page.estimate(&page.shown(self.revealed_blocks(path)));
        let measured = self
            .files
            .get(file)
            .and_then(|file| self.preview_heights.borrow().get(file.path()).copied());
        let height = measured.unwrap_or_else(estimate) + 2. * PREVIEW_PAD;
        (height / diff_view::row_height()).ceil().max(1.) as usize
    }

    /// File `file`'s preview, drawn from its row `line`, the first shown,
    /// over the rows after it; its height noted as it lays out.
    pub(super) fn preview_rows(
        &self,
        file: usize,
        line: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let height = diff_view::row_height();
        let (Some(preview), Some(path)) = (
            self.previews.get(&file).cloned(),
            self.files.get(file).map(|file| file.path().to_string()),
        ) else {
            return div().w_full().h(px(height)).into_any_element();
        };
        let page = match &*preview {
            Preview::Json(root) => self
                .json_page(&path, root, true, theme, cx)
                .max_w(px(super::PREVIEW_WIDTH)),
            Preview::Markdown(page) => {
                let shown = page.shown(self.revealed_blocks(&path));
                let gap = |range: std::ops::Range<usize>| {
                    let bar = GapBar {
                        file,
                        lines: page.lines(range.clone()),
                        headings: page.headings(range.clone()),
                        rows: page.rows.len(),
                        range,
                        blocks: true,
                    };
                    // Out over the gutter, as wide as a diff's.
                    div()
                        .ml(px(-diff_view::gutter_width()))
                        .mr(px(-24.))
                        .child(self.gap_bar(bar, theme, cx))
                        .into_any_element()
                };
                // Two pages have a page's room each.
                let width = match page.split {
                    true => 2. * super::PREVIEW_WIDTH,
                    false => super::PREVIEW_WIDTH,
                };
                page.render(&shown, &gap, width, theme)
            }
        };
        let heights = self.preview_heights.clone();
        let rows = self.preview_row_count(file);
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let drawn = f32::from(bounds.size.height);
                let mut heights = heights.borrow_mut();
                let was = heights.insert(path.clone(), drawn);
                // A new height lays the list out again, for its rows.
                if was.is_none_or(|was| (was - drawn).abs() > 1.) {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .relative()
            .w_full()
            .h(px(height))
            .child(
                div()
                    .absolute()
                    .top(px(-(line as f32) * height))
                    .left(px(diff_view::gutter_width()))
                    .right(px(24.))
                    .h(px(rows as f32 * height))
                    .child(div().relative().child(page).child(measure)),
            )
            .into_any_element()
    }

    /// Whether file `path` shows as it reads: as switched, else as the
    /// project sets.
    pub(super) fn shows_preview(&self, path: &str) -> bool {
        previews::previewable(path)
            && self.previewed.get(path).copied().unwrap_or_else(|| {
                self.repo_path
                    .as_deref()
                    .is_some_and(preferences::preview_files)
            })
    }

    /// Shows file `path` as it reads, or as written; a folded file opens,
    /// to show it so.
    pub(super) fn set_preview(&mut self, path: &str, on: bool, cx: &mut Context<Self>) {
        self.previewed.insert(path.to_string(), on);
        let listed = self.files.iter().any(|file| file.path() == path);
        if listed && self.is_folded(path) {
            self.set_folded(path.to_string(), false);
            return self.after_fold(cx);
        }
        self.restack();
        cx.notify();
    }

    /// The Raw | Preview switch of a file that has a preview, as the
    /// strip's switches look, laid level.
    pub(super) fn preview_switch(
        &self,
        id: &str,
        path: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let on = self.shows_preview(path);
        let option = |label: &'static str, selected: bool, preview: bool| {
            let path = path.to_string();
            div()
                .id(SharedString::from(format!("{id}-{label}")))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|option| option.bg(theme.selection.opacity(0.5)))
                .when(selected, |option| option.bg(theme.selection))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_preview(&path, preview, cx)
                }))
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .font_family(crate::preferences::ui_font())
            .font_weight(gpui::FontWeight::NORMAL)
            .text_size(px(crate::preferences::code_size() * 0.95))
            .line_height(px(crate::preferences::code_size() * 1.5))
            .child(option("Raw", !on, false))
            .child(option("Preview", on, true))
    }

    /// A diff's rows as they show now: split or in one column.
    pub(super) fn shown_rows<'a>(&self, diff: &'a FileDiff) -> &'a [wtf_core::DiffRow] {
        diff_view::shown(diff, self.diff_pane.one_column.get())
    }

    /// Shows diffs in one column, or split, until the room changes enough
    /// to call for the other.
    pub(super) fn set_unified(
        &mut self,
        unified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_pane.unified = Some(unified);
        self.diff_pane.x.set(0.);
        self.sync_wrap(window, cx);
        cx.notify();
    }

    /// Whether a list `width` wide calls for one column: when a side of a
    /// split diff would hold fewer characters than Settings ask.
    fn one_column_for(&self, width: f32, stacked: bool, window: &Window) -> bool {
        let below = preferences::one_column_below();
        if below == 0 || width <= 0. {
            return false;
        }
        let split = self.split_code_width(width, stacked) / code_char_width(window);
        split < below as f32
    }

    /// Where file `file`'s lines wrap, if they do: everywhere with Wrap
    /// chosen, with Auto in the files Settings always wrap, nowhere with
    /// No Wrap.
    pub(super) fn file_cols(&self, file: usize) -> Option<usize> {
        self.diff_pane.wrap_cols.filter(|_| self.wraps_file(file))
    }

    pub(super) fn wraps_file(&self, file: usize) -> bool {
        match self.diff_pane.wrap {
            WrapMode::Wrap => true,
            WrapMode::NoWrap => false,
            WrapMode::Auto => self.wrapped_files.get(file).copied().unwrap_or(false),
        }
    }

    /// Wraps long diff lines, lets them run on to scroll sideways, or, on
    /// Auto, wraps those of the files Settings name.
    pub(super) fn set_wrap(&mut self, wrap: WrapMode, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_pane.wrap = wrap;
        self.diff_pane.x.set(0.);
        self.snapshot.x.set(0.);
        self.sync_wrap(window, cx);
        cx.notify();
    }

    /// Follows the diff's width as it was last drawn: the wrapped all-files
    /// view is laid out again for a new one, and a frame more is drawn while
    /// the width settles, as the first frame has none yet.
    pub(super) fn sync_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = |scroll: &UniformListScrollHandle| {
            f32::from(scroll.0.borrow().base_handle.bounds().size.width)
        };
        let widths = (width(&self.stack.scroll), width(&self.diff_pane.scroll));
        if widths != self.diff_pane.width.get() {
            self.diff_pane.width.set(widths);
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        // One column or two, by choice or by the room there is; picked
        // lines are rows of the other layout, so they go.
        let width = match self.stack.items.is_empty() {
            true => widths.1,
            false => widths.0,
        };
        // The room decides when it changes enough to; a choice made by hand
        // stands until then.
        let fits = self.one_column_for(width, !self.stack.items.is_empty(), window);
        if self
            .diff_pane
            .one_column_by_room
            .replace(Some(fits))
            .is_some_and(|was| was != fits)
        {
            self.diff_pane.unified = None;
        }
        let one = self.diff_pane.unified.unwrap_or(fits);
        if one != self.diff_pane.one_column.get() {
            self.diff_pane.one_column.set(one);
            self.line_selection = None;
            // Rows count differently in one column than in two.
            self.revealed_rows.clear();
            self.revealed_blocks.clear();
            self.restack();
            cx.notify();
        }
        let cols = self.wrap_cols_for(widths.0, true, window);
        // A preview drawn to another height takes other rows. Counted in one
        // pass, as this runs every frame.
        let mut shown: HashMap<usize, usize> = HashMap::new();
        if !self.previews.is_empty() {
            for item in &self.stack.items {
                if let StackItem::Preview(file, _) = item {
                    *shown.entry(*file).or_default() += 1;
                }
            }
        }
        let previews_moved = shown
            .iter()
            .any(|(&file, &rows)| rows != self.preview_row_count(file));
        // The project's setting changed in Settings.
        let preview_default = self
            .repo_path
            .as_deref()
            .is_some_and(preferences::preview_files);
        let default_changed = preview_default != self.preview_default;
        self.preview_default = preview_default;
        if cols != self.diff_pane.wrap_cols || previews_moved || default_changed {
            self.diff_pane.wrap_cols = cols;
            self.restack();
        }
    }

    /// The characters a side of the diff holds, in a list `width` wide, for
    /// lines that wrap.
    pub(super) fn wrap_cols_for(
        &self,
        width: f32,
        stacked: bool,
        window: &Window,
    ) -> Option<usize> {
        if width <= 0. {
            return None;
        }
        let cols = self.code_width(width, stacked) / code_char_width(window);
        Some((cols.floor() as usize).max(1))
    }

    /// The room a side of the diff has for code in a list `width` wide: half
    /// of it, less the line numbers and, where lines are picked for staging,
    /// the bar marking them.
    fn code_width(&self, width: f32, stacked: bool) -> f32 {
        match self.diff_pane.one_column.get() {
            true => (width - self.line_bar(stacked) - 2. * diff_view::gutter_width()).max(0.),
            false => self.split_code_width(width, stacked),
        }
    }

    /// The room a side of a split diff has for code.
    fn split_code_width(&self, width: f32, stacked: bool) -> f32 {
        ((width - self.line_bar(stacked) - 1.) / 2. - diff_view::gutter_width()).max(0.)
    }

    /// How wide the bar marking picked lines is, where lines are picked.
    fn line_bar(&self, stacked: bool) -> f32 {
        match stacked && self.worktree_split.is_some() && self.stash_view.is_none() {
            true => 3.,
            false => 0.,
        }
    }

    /// Notes how far the code can scroll sideways: until the end of its
    /// longest line, `widest` characters, shows.
    pub(super) fn track_widest(&self, widest: usize, width: f32, stacked: bool, window: &Window) {
        let room = self.code_width(width, stacked);
        let max = match width > 0. {
            true => (widest as f32 * code_char_width(window) - room + 8.).max(0.),
            false => 0.,
        };
        self.diff_pane.max_x.set(max);
        self.diff_pane
            .scroll_room
            .set((room, code_char_width(window)));
        self.diff_pane.x.set(self.diff_pane.x.get().min(max));
    }

    /// How a row's code fits: wrapped at `cols`, as its line `part`, or
    /// scrolled sideways as far as the diff is.
    pub(super) fn fit(&self, cols: Option<usize>, part: usize) -> diff_view::Fit {
        match cols {
            Some(cols) => diff_view::Fit::Wrap { cols, part },
            None => {
                // The characters up to the view's right edge, as scrolled.
                let (room, char_width) = self.diff_pane.scroll_room.get();
                let shown = match char_width > 0. && room > 0. {
                    true => ((self.diff_pane.x.get() + room) / char_width).floor() as usize,
                    false => usize::MAX,
                };
                diff_view::Fit::Scroll {
                    x: self.diff_pane.x.get(),
                    shown,
                }
            }
        }
    }

    /// A sideways scroll, or ⇧ with a wheel, moves the diff's code while its
    /// lines run on.
    pub(super) fn scroll_diff_sideways(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.diff_pane.wrap == WrapMode::Wrap {
            return;
        }
        let dx = f32::from(event.delta.pixel_delta(px(diff_view::row_height())).x);
        let x = (self.diff_pane.x.get() - dx).clamp(0., self.diff_pane.max_x.get());
        if x != self.diff_pane.x.get() {
            self.diff_pane.x.set(x);
            cx.notify();
        }
    }

    /// A sideways scroll, or ⇧ with a wheel, moves the Snapshot file's
    /// code while its lines run on.
    pub(super) fn scroll_snapshot_sideways(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dx = f32::from(event.delta.pixel_delta(px(diff_view::row_height())).x);
        let x = (self.snapshot.x.get() - dx).clamp(0., self.snapshot.max_x.get());
        if x != self.snapshot.x.get() {
            self.snapshot.x.set(x);
            cx.notify();
        }
    }

    /// Rows a diff skips, with buttons that show more of them: the next
    /// lines down from the hunk above, or up from the one below; all at
    /// once when few are left.
    fn gap_row(
        &self,
        file: usize,
        start: usize,
        end: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self
            .stack
            .diffs
            .get(file)
            .and_then(|diff| diff.as_ref().ok())
            .map_or(0, |diff| {
                diff_view::shown(diff, self.diff_pane.one_column.get()).len()
            });
        let bar = GapBar {
            file,
            range: start..end,
            lines: end - start,
            headings: String::new(),
            rows,
            blocks: false,
        };
        self.gap_bar(bar, theme, cx).into_any_element()
    }

    /// The bar in place of rows left out: a click shows them all, its
    /// buttons some at a time.
    fn gap_bar(&self, bar: GapBar, theme: &Theme, cx: &Context<Self>) -> Stateful<gpui::Div> {
        let GapBar {
            file,
            range: std::ops::Range { start, end },
            lines,
            headings,
            rows,
            blocks,
        } = bar;
        let (above, below) = (start > 0, end < rows);
        let count = end - start;
        let button = |id: &str, label: &'static str, range: std::ops::Range<usize>| {
            let id = SharedString::from(format!("gap-{id}-{file}-{start}"));
            crate::button::button(id, crate::button::Kind::Plain, theme)
                .w(px(22.))
                .h_full()
                .text_color(theme.accent)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.reveal_rows(file, range.clone(), blocks, cx);
                }))
                .child(label)
        };
        let down = || button("down", "↓", start..start + REVEAL_ROWS);
        let up = || button("up", "↑", end - REVEAL_ROWS..end);
        // Past the last hunk only more down, before the first only up.
        let buttons = match (count <= REVEAL_ROWS, above, below) {
            (true, _, _) => vec![button("all", "↕", start..end)],
            (false, true, false) => vec![down()],
            (false, false, true) => vec![up()],
            _ => vec![down(), up()],
        };
        div()
            .flex()
            .items_center()
            .w_full()
            .h(px(diff_view::row_height()))
            .bg(theme.filler)
            .text_color(theme.secondary)
            .id(SharedString::from(format!("gap-{file}-{start}")))
            .cursor_pointer()
            .hover(|bar| bar.bg(theme.selection.opacity(0.5)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.reveal_rows(file, start..end, blocks, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .gap(px(2.))
                    .h_full()
                    .w(px(diff_view::gutter_width()))
                    .children(buttons),
            )
            .child(div().flex_none().child(format!(
                "⋯ {lines} unchanged line{}",
                if lines == 1 { "" } else { "s" }
            )))
            .when(!headings.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .pl(px(12.))
                        .pr(px(12.))
                        .text_color(theme.foreground)
                        .child(headings),
                )
            })
    }

    /// The rows of a Markdown file's preview shown by hand.
    fn revealed_blocks(&self, path: &str) -> &[std::ops::Range<usize>] {
        self.revealed_blocks.get(path).map_or(&[], Vec::as_slice)
    }

    /// Shows rows `range` of a file's diff, or `blocks` of its preview, kept
    /// until the selection changes.
    fn reveal_rows(
        &mut self,
        file: usize,
        range: std::ops::Range<usize>,
        blocks: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.files.get(file).map(|file| file.path().to_string()) else {
            return;
        };
        let revealed = match blocks {
            true => &mut self.revealed_blocks,
            false => &mut self.revealed_rows,
        };
        revealed.entry(path).or_default().push(range);
        self.restack();
        cx.notify();
    }

    fn toggle_section(&mut self, staged: bool, cx: &mut Context<Self>) {
        let folded = &mut self.folded_sections[usize::from(staged)];
        *folded = !*folded;
        self.restack();
        cx.notify();
    }

    /// The files of the unstaged or staged section.
    fn section_files(&self, staged: bool) -> std::ops::Range<usize> {
        let split = self.worktree_split.unwrap_or(0).min(self.files.len());
        match staged {
            true => split..self.files.len(),
            false => 0..split,
        }
    }

    /// Folds every file of a section, or unfolds them all when all are folded.
    fn fold_section_files(&mut self, staged: bool, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.files[self.section_files(staged)]
            .iter()
            .map(|file| file.path().to_string())
            .collect();
        let unfold = paths.iter().all(|path| self.is_folded(path));
        for path in paths {
            self.set_folded(path, !unfold);
        }
        self.after_fold(cx);
    }

    fn toggle_fold(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.files.get(file).map(|file| file.path().to_string()) else {
            return;
        };
        let folded = self.is_folded(&path);
        self.set_folded(path, !folded);
        self.after_fold(cx);
    }

    /// Folds or opens a file; with many files, opening is what is noted.
    pub(super) fn set_folded(&mut self, path: String, fold: bool) {
        match (self.many_files(), fold) {
            (true, true) => self.unfolded.remove(&path),
            (true, false) => self.unfolded.insert(path),
            (false, true) => self.folded.insert(path),
            (false, false) => self.folded.remove(&path),
        };
        if let Some(repo) = &self.repo_path {
            save_folds(repo, &self.folded, &self.unfolded);
        }
    }

    /// Shows the folds; a file opened before its diff was worked out gets
    /// it now.
    pub(super) fn after_fold(&mut self, cx: &mut Context<Self>) {
        let missing = self
            .files
            .iter()
            .zip(&self.stack.diffs)
            .any(|(file, diff)| {
                !self.is_folded(file.path())
                    && diff.as_ref().is_err_and(|error| error == NOT_LOADED)
            });
        self.restack();
        if missing {
            self.load_stacked(true, cx);
        }
        cx.notify();
    }

    /// Code colors for a file's diff: one of the all-files view by its index,
    /// or the one-file view's. Worked out once per file and appearance.
    /// A file's code colors, once made. They are made away from the
    /// window, a large file's taking seconds, and the diff draws plain till
    /// they come.
    pub(super) fn diff_colors(
        &self,
        file: Option<usize>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<Rc<syntax::Colors>> {
        let (path, diff) = match file {
            Some(file) => (
                self.files.get(file)?,
                self.stack.diffs.get(file)?.as_ref().ok()?,
            ),
            None => (
                self.files.get(self.selected_file?)?,
                self.diff_pane.diff.as_ref()?,
            ),
        };
        let path = path.path().to_string();
        let dark = theme.dark;
        // A file staged in part is listed twice, its two diffs apart, so
        // the all-files view keys colors by entry rather than by path.
        let key = (path.clone(), dark, file);
        if let Some(colors) = self.syntax.borrow().get(&key) {
            return Some(colors.clone());
        }
        if !self.syntax_making.borrow_mut().insert(key.clone()) {
            return None;
        }
        let generation = self.syntax_generation.get();
        let diff = diff.clone();
        let make = cx
            .background_executor()
            .spawn(async move { syntax::colors(&path, &diff, dark) });
        cx.spawn(async move |this, cx| {
            let colors = make.await;
            this.update(cx, |this, cx| {
                this.syntax_making.borrow_mut().remove(&key);
                // Made for diffs since replaced: dropped.
                if this.syntax_generation.get() == generation {
                    this.syntax.borrow_mut().insert(key, Rc::new(colors));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        None
    }

    /// A row of the all-files view. Rows can still name files and lines of
    /// the last listing while a new one loads; those draw empty.
    pub(super) fn stack_row(
        &self,
        item: &StackItem,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.stack_item_fits(item) {
            return div()
                .w_full()
                .h(px(diff_view::row_height()))
                .into_any_element();
        }
        let element = self.stack_row_unchecked(item, theme, cx);
        // Rows share one height, so a section's, file's or hunk's header
        // fills its own row and the pad row above it, from where it is drawn.
        match item {
            StackItem::Header(_) | StackItem::Section(..) | StackItem::Hunk { .. } => {
                let height = diff_view::row_height();
                div()
                    .relative()
                    .w_full()
                    .h(px(height))
                    .child(
                        div()
                            .absolute()
                            .top(px(-height))
                            .left_0()
                            .right_0()
                            .child(element),
                    )
                    .into_any_element()
            }
            _ => element,
        }
    }

    /// Whether a row's file and lines are in the files and diffs now held.
    pub(super) fn stack_item_fits(&self, item: &StackItem) -> bool {
        // Rows are drawn only under the file their diff was made from.
        let rows = |file: usize| match self.stack.diffs.get(file) {
            _ if self
                .files
                .get(file)
                .is_none_or(|f| self.stack.files.get(file) != Some(f)) =>
            {
                None
            }
            Some(Ok(diff)) => Some(self.shown_rows(diff).len()),
            Some(Err(_)) => Some(0),
            None => None,
        };
        match *item {
            StackItem::Header(file) | StackItem::Binary(file, _) => rows(file).is_some(),
            StackItem::Preview(file, line) => {
                rows(file).is_some() && line < self.preview_row_count(file)
            }
            StackItem::Row {
                file, row: index, ..
            } => rows(file).is_some_and(|n| index < n),
            StackItem::Hunk { file, end, .. } => rows(file).is_some_and(|n| end <= n),
            _ => true,
        }
    }

    pub(super) fn stack_row_unchecked(
        &self,
        item: &StackItem,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = || {
            div()
                .w_full()
                .h(px(diff_view::row_height()))
                .overflow_hidden()
                .whitespace_nowrap()
        };
        // Sublime Merge's buttons: on sections for all files, on headers for one.
        // Shorter than a row, so buttons on rows next to each other never touch.
        let button = |id: SharedString, label: &str| {
            crate::button::button(id, crate::button::Kind::Normal, theme)
                .h(px(diff_view::row_height() - 3.))
                .line_height(px(diff_view::row_height() - 5.))
                .font_family(crate::preferences::ui_font())
                // As large as the code they sit by, a little lighter.
                .text_size(px(crate::preferences::code_size() * 0.95))
                .child(label.to_string())
        };
        // Section, file and hunk headers are two rows tall: their buttons
        // get room to match, one width side by side.
        let tall = |id: SharedString, label: &str| {
            button(id, label)
                .min_w(px(9. * crate::preferences::code_size()))
                .h(px(1.4 * diff_view::row_height()))
                .px(px(12.))
        };
        match item {
            &StackItem::Section(staged, count) => {
                let button = tall;
                let title = if staged {
                    "Staged Files"
                } else {
                    "Unstaged Files"
                };
                let label = if staged { "Unstage All" } else { "Stage All" };
                let section_folded = self.folded_sections[usize::from(staged)];
                let all_folded = self.files[self.section_files(staged)]
                    .iter()
                    .all(|file| self.is_folded(file.path()));
                let fold_label = if all_folded {
                    "Expand Files"
                } else {
                    "Collapse Files"
                };
                div()
                    .w_full()
                    .h(px(2. * diff_view::row_height()))
                    .whitespace_nowrap()
                    .border_t_1()
                    .border_color(theme.separator)
                    .id(SharedString::from(format!("section-row-{staged}")))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .font_family(crate::preferences::ui_font())
                    // The interface font reads smaller than code at one size,
                    // so titles go up to stand over the diff.
                    .text_size(px(crate::preferences::code_size() * 1.2))
                    .font_weight(gpui::FontWeight::BOLD)
                    .map(|section| {
                        section
                            .cursor_pointer()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_section(staged, cx)),
                            )
                            .child(chevron(
                                !section_folded,
                                theme.secondary,
                                preferences::code_size(),
                            ))
                    })
                    .child(format!("{title} ({count})"))
                    .child(div().flex_1())
                    .when(count > 0 && !section_folded, |section| {
                        section.child(
                            button(
                                SharedString::from(format!("fold-files-{staged}")),
                                fold_label,
                            )
                            .font_weight(gpui::FontWeight::NORMAL)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.fold_section_files(staged, cx)
                                },
                            )),
                        )
                    })
                    // Unstaged changes go all at once, as each file's do.
                    .when(
                        count > 0 && !staged && self.stash_view.is_none(),
                        |section| {
                            section.child(
                                button(SharedString::from("discard-all"), "Discard All")
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_color(theme.error)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.discard_all(window, cx)
                                    })),
                            )
                        },
                    )
                    .when(count > 0 && self.stash_view.is_none(), |section| {
                        section.child(
                            button(SharedString::from(format!("section-{staged}")), label)
                                .font_weight(gpui::FontWeight::NORMAL)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.keep_keys(window, cx);
                                    this.stage(staged, Vec::new(), cx)
                                })),
                        )
                    })
                    .into_any_element()
            }
            &StackItem::Header(index) => {
                let button = tall;
                let file = &self.files[index];
                let folded = self.is_folded(file.path());
                // A stash shows read-only: no buttons.
                let staged = self
                    .worktree_split
                    .map(|split| index >= split)
                    .filter(|_| self.stash_view.is_none());
                // A renamed file goes by both its names, so the old one goes
                // as the new one comes.
                let paths: Vec<String> = file
                    .old_path
                    .iter()
                    .chain(&file.new_path)
                    .cloned()
                    .collect();
                div()
                    .w_full()
                    .h(px(2. * diff_view::row_height()))
                    .whitespace_nowrap()
                    .id(("file-header", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .bg(theme.graph_background)
                    .border_t_1()
                    .border_color(theme.separator)
                    .font_family(crate::preferences::ui_font())
                    .text_size(px(crate::preferences::code_size() * 1.1))
                    .cursor_pointer()
                    // Each click folds or unfolds it, quick ones too; only a
                    // double click on the file's name opens it.
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(index, cx)))
                    .on_mouse_down(MouseButton::Right, this_file_menu(index, cx))
                    .child(chevron(!folded, theme.secondary, preferences::code_size()))
                    .child(
                        div()
                            .text_color(theme.secondary)
                            .child(match file.submodule {
                                // A submodule: its pointer, not a file.
                                true => "⊞".to_string(),
                                false => file.status.clone(),
                            }),
                    )
                    // A renamed file: its old name, then the new one.
                    .children(
                        file.old_path
                            .as_ref()
                            .filter(|_| old_name(file).is_some())
                            .map(|old| div().text_color(theme.secondary).child(format!("{old} →"))),
                    )
                    // Its name: a click folds, as anywhere on the header; a
                    // double click opens the file, leaving the fold as it was.
                    .child(
                        div()
                            .id(("file-name", index))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.toggle_fold(index, cx);
                                if event.click_count() == 2 {
                                    this.open_file(index, cx);
                                }
                            }))
                            .child(file.path().to_string()),
                    )
                    .when(
                        !file.submodule && previews::previewable(file.path()),
                        |header| {
                            header.child(self.preview_switch(
                                &format!("preview-{index}"),
                                file.path(),
                                theme,
                                cx,
                            ))
                        },
                    )
                    .when(file.submodule, |header| {
                        let open = file.path().to_string();
                        header.child(
                            button(SharedString::from(format!("open-sub-{index}")), "Open")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_submodule(&open, cx)
                                })),
                        )
                    })
                    // Not at the commit recorded: Update checks that out.
                    .when(
                        file.submodule
                            && self.stash_view.is_none()
                            && self.submodule_behind(file.path()),
                        |header| {
                            let path = file.path().to_string();
                            let running = self.updating_submodule(&path);
                            let tip = format!("git submodule update --init --recursive -- {path}");
                            header.child(
                                button(
                                    SharedString::from(format!("update-sub-{index}")),
                                    if running { "Updating…" } else { "Update" },
                                )
                                .when(running, |button| button.text_color(theme.secondary))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| crate::workspace::TabPreview(tip.clone())).into()
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.update_submodule(Some(path.clone()), cx)
                                    },
                                )),
                            )
                        },
                    )
                    .when(staged.is_none(), |header| header.child(div().flex_1()))
                    .children(staged.map(|staged| {
                        // The header says what: the buttons just what they do.
                        let label = if staged { "Unstage" } else { "Stage" };
                        let lines = match &self.line_selection {
                            Some((file, rows)) if *file == index => rows.len(),
                            _ => 0,
                        };
                        let lines_label = if staged {
                            "Unstage Lines"
                        } else {
                            "Stage Lines"
                        };
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .gap(px(6.))
                            // Unstaged changes can be thrown away, picked
                            // lines or the whole file.
                            .when(lines > 0 && !staged, |buttons| {
                                buttons.child(
                                    button(
                                        SharedString::from(format!("discard-lines-{index}")),
                                        "Discard Lines",
                                    )
                                    .text_color(theme.error)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.discard_rows(index, Vec::new(), window, cx)
                                    }))
                                    .child(format!(" ({lines})")),
                                )
                            })
                            .when(!staged, |buttons| {
                                buttons.child(
                                    button(
                                        SharedString::from(format!("discard-{index}")),
                                        "Discard",
                                    )
                                    .text_color(theme.error)
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.discard_file(index, window, cx)
                                        },
                                    )),
                                )
                            })
                            .when(lines > 0, |buttons| {
                                buttons.child(
                                    button(
                                        SharedString::from(format!("lines-{index}")),
                                        lines_label,
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.keep_keys(window, cx);
                                        this.stage_selected_lines(staged, cx)
                                    }))
                                    .child(format!(" ({lines})")),
                                )
                            })
                            .child(
                                button(SharedString::from(format!("stage-{index}")), label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.keep_keys(window, cx);
                                        this.stage(staged, paths.clone(), cx)
                                    })),
                            )
                    }))
                    // Marked viewed in review, as on a pull request.
                    .child(self.viewed_box(
                        ("viewed", index),
                        index,
                        (preferences::code_size() * 0.95).round(),
                        true,
                        theme,
                        cx,
                    ))
                    .into_any_element()
            }
            &StackItem::Row {
                file,
                row: index,
                part,
            } => {
                let fit = self.fit(self.file_cols(file), part);
                let colors = self.diff_colors(Some(file), theme, cx);
                match &self.stack.diffs[file] {
                    // Lines of any diff are picked: to copy, and in a worktree
                    // to stage or discard from their hunk's header.
                    Ok(diff) => {
                        let picked = |row: usize| matches!(&self.line_selection, Some((f, rows)) if *f == file && rows.contains(&row));
                        let selected = picked(index);
                        // Picked lines are framed, as one box per run: its
                        // top on the run's first line, its bottom on the last
                        // part of its last line.
                        let parts = self.file_cols(file).map_or(1, |cols| {
                            diff_view::parts(&self.shown_rows(diff)[index], cols)
                        });
                        let top = selected && part == 0 && (index == 0 || !picked(index - 1));
                        let bottom = selected && part + 1 == parts && !picked(index + 1);
                        let group = SharedString::from(format!("line-{file}-{index}-{part}"));
                        div()
                            .id(group.clone())
                            .group(group.clone())
                            .relative()
                            .flex()
                            .w_full()
                            .cursor(gpui::CursorStyle::IBeam)
                            // Pressed on its number, a line is picked, and
                            // dragged over others, they are picked too; on
                            // its code, text is selected.
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| match this
                                    .on_code(file, event.position)
                                {
                                    true => this.press_text(
                                        file,
                                        index,
                                        part,
                                        event.position,
                                        event.click_count,
                                        event.modifiers,
                                        cx,
                                    ),
                                    false => {
                                        this.text_selection = None;
                                        this.press_line(file, index, event.modifiers, cx)
                                    }
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, event: &MouseMoveEvent, _, cx| {
                                    let pressed = event.pressed_button == Some(MouseButton::Left);
                                    this.drag_line(file, index, pressed, cx);
                                    this.drag_text(file, index, part, event.position, pressed, cx)
                                },
                            ))
                            .child(
                                diff_view::row(
                                    &self.shown_rows(diff)[index],
                                    theme,
                                    colors.as_deref(),
                                    fit,
                                    self.diff_pane.one_column.get(),
                                    self.selected_in(file, index),
                                    &self.found_in(file, index, theme),
                                )
                                .flex_1(),
                            )
                            // The frame over a picked line, drawn over the
                            // line's own colors: one per side when
                            // split, across the line when unified.
                            .when(selected, |line| {
                                let frame = || {
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .border_l_2()
                                        .border_r_2()
                                        .when(top, |f| f.border_t_2().rounded_t(px(3.)))
                                        .when(bottom, |f| f.border_b_2().rounded_b(px(3.)))
                                        .border_color(theme.accent.opacity(0.85))
                                };
                                match self.diff_pane.one_column.get() {
                                    true => line.child(frame().left_0().right_0()),
                                    false => line
                                        .child(frame().left_0().w(gpui::relative(0.5)))
                                        .child(frame().left(gpui::relative(0.5)).right_0()),
                                }
                            })
                            .into_any_element()
                    }
                    Err(_) => row().into_any_element(),
                }
            }
            &StackItem::Hunk { file, start, end } => {
                let staged = self.worktree_split.is_some_and(|split| file >= split);
                // Lines picked in the hunk: its buttons take just those.
                let picked: Vec<usize> = match &self.line_selection {
                    Some((f, rows)) if *f == file => rows
                        .iter()
                        .copied()
                        .filter(|row| (start..end).contains(row))
                        .collect(),
                    _ => Vec::new(),
                };
                // The whole hunk goes by the plain verb; picked lines say how
                // many.
                let what = match picked.len() {
                    0 => " Hunk".to_string(),
                    1 => " Line".to_string(),
                    n => format!(" {n} Lines"),
                };
                let label = match staged {
                    true => format!("Unstage{what}"),
                    false => format!("Stage{what}"),
                };
                let rows = match picked.is_empty() {
                    true => (start..end).collect::<Vec<usize>>(),
                    false => picked,
                };
                let discarded = rows.clone();
                // The hunk's first lines on each side, as `@@` headers show them.
                let lines = match &self.stack.diffs[file] {
                    Ok(diff) => {
                        let rows = &self.shown_rows(diff)[start..end];
                        let first = |side: fn(&wtf_core::DiffRow) -> Option<u32>| {
                            rows.iter()
                                .find_map(side)
                                .map_or("—".to_string(), |n| n.to_string())
                        };
                        format!(
                            "@@ −{} +{} @@",
                            first(|row| row.left.as_ref().map(|side| side.line_number)),
                            first(|row| row.right.as_ref().map(|side| side.line_number)),
                        )
                    }
                    Err(_) => String::new(),
                };
                row()
                    .h(px(2. * diff_view::row_height()))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(diff_view::gutter_width()))
                    .pr(px(8.))
                    .bg(theme.filler)
                    .text_color(theme.secondary)
                    .child(div().flex_1().child(lines))
                    .when(!staged && self.stash_view.is_none(), |hunk| {
                        hunk.child(
                            tall(
                                SharedString::from(format!("discard-hunk-{file}-{start}")),
                                &format!("Discard{what}"),
                            )
                            .text_color(theme.error)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.discard_rows(file, discarded.clone(), window, cx)
                                },
                            )),
                        )
                    })
                    .when(self.stash_view.is_none(), |hunk| {
                        hunk.child(
                            tall(SharedString::from(format!("hunk-{file}-{start}")), &label)
                                .text_color(theme.foreground)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.keep_keys(window, cx);
                                    this.stage_rows(file, rows.clone(), staged, cx)
                                })),
                        )
                    })
                    .into_any_element()
            }
            &StackItem::Gap { file, start, end } => self.gap_row(file, start, end, theme, cx),
            &StackItem::Preview(file, line) => self.preview_rows(file, line, theme, cx),
            StackItem::HeaderPad => row().into_any_element(),
            StackItem::Note(text) => row()
                .pl(px(48.))
                .text_color(theme.secondary)
                .child(text.clone())
                .into_any_element(),
            &StackItem::Binary(file, line) => {
                let sizes = match self.stack.diffs.get(file) {
                    Some(Ok(FileDiff {
                        binary: Some(sizes),
                        ..
                    })) => *sizes,
                    _ => return row().into_any_element(),
                };
                let (what, sizes, delta) = diff_view::binary_summary(sizes);
                let height = diff_view::row_height();
                // The card is laid out whole over the file's rows; each row
                // shows its own slice of it, so they join wherever the list
                // starts drawing.
                const PAD: f32 = 14.;
                let card = div()
                    .flex_none()
                    .w(px(360.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(4.))
                    .px(px(PAD))
                    .py(px(diff_view::BINARY_CARD_PAD))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.separator)
                    .bg(theme.filler)
                    .font_family(crate::preferences::ui_font())
                    .line_height(gpui::relative(diff_view::BINARY_CARD_LINE))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("Binary file"),
                            )
                            .child(div().text_color(theme.secondary).child(what)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(div().text_color(theme.foreground).child(sizes))
                            .children(delta.map(|(delta, grew)| {
                                div()
                                    .text_color(match grew {
                                        true => theme.lanes[4],
                                        false => theme.error,
                                    })
                                    .child(delta)
                            })),
                    );
                row()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(-(line as f32) * height))
                            .w_full()
                            .h(px(diff_view::binary_rows() as f32 * height))
                            .flex()
                            .items_center()
                            // The text lines up with the code and hunk lines;
                            // the card reaches out around it.
                            .pl(px(diff_view::gutter_width() - PAD))
                            .child(card),
                    )
                    .into_any_element()
            }
        }
    }
}

/// Lays out the all-files view: each file's header, then, unless the file is
/// folded, its changes with context or a note when there is nothing to show.
/// With `split`, the files before it are unstaged and the rest staged, each
/// group under its section.
/// Stands for a diff not worked out yet: its file was folded among too many
/// to open at once.
const NOT_LOADED: &str = "Loading…";

#[allow(clippy::too_many_arguments)]
pub(super) fn stack_items(
    diffs: &[Result<FileDiff, String>],
    folded: &[bool],
    split: Option<usize>,
    folded_sections: [bool; 2],
    many: bool,
    cols: &dyn Fn(usize) -> Option<usize>,
    revealed: &dyn Fn(usize) -> Vec<std::ops::Range<usize>>,
    one: bool,
) -> Vec<StackItem> {
    let mut items = Vec::new();
    // A row, as many times as it has lines when they wrap at `cols`.
    let lines = |file: usize, row: usize| {
        let parts = match (cols(file), &diffs[file]) {
            (Some(cols), Ok(diff)) => diff_view::parts(&diff_view::shown(diff, one)[row], cols),
            _ => 1,
        };
        (0..parts).map(move |part| StackItem::Row { file, row, part })
    };
    // Why every file is folded, when there are too many to open at once.
    if many {
        items.push(StackItem::Note(format!(
            "{} files: too many to open at once. Open them one by one, or a \
             section's at a time.",
            diffs.len()
        )));
    }
    let sections = split;
    if let Some(split) = sections {
        items.extend([StackItem::HeaderPad, StackItem::Section(false, split)]);
        // An open section with nothing in it says so.
        if split == 0 && !folded_sections[0] {
            items.push(StackItem::Note("No unstaged changes".to_string()));
        }
    }
    for (file, diff) in diffs.iter().enumerate() {
        if sections == Some(file) {
            items.extend([
                StackItem::HeaderPad,
                StackItem::Section(true, diffs.len() - file),
            ]);
        }
        if let Some(split) = sections
            && folded_sections[usize::from(file >= split)]
        {
            continue;
        }
        items.extend([StackItem::HeaderPad, StackItem::Header(file)]);
        if folded.get(file).copied().unwrap_or(false) {
            continue;
        }
        let shown = match diff {
            Ok(diff) => {
                diff_view::shown_rows(diff_view::shown(diff, one), CONTEXT_ROWS, &revealed(file))
            }
            Err(error) => {
                items.push(StackItem::Note(error.clone()));
                continue;
            }
        };
        if shown.is_empty() {
            match diff {
                Ok(diff) if diff.binary.is_some() => items.extend(
                    (0..diff_view::binary_rows()).map(|line| StackItem::Binary(file, line)),
                ),
                _ => items.push(StackItem::Note("No visible changes".to_string())),
            }
        }
        let mut k = 0;
        while k < shown.len() {
            if let diff_view::Shown::Gap(start, end) = shown[k] {
                items.push(StackItem::Gap { file, start, end });
                k += 1;
                continue;
            }
            let rows: Vec<usize> = shown[k..]
                .iter()
                .map_while(|shown| match *shown {
                    diff_view::Shown::Row(row) => Some(row),
                    diff_view::Shown::Gap(..) => None,
                })
                .collect();
            k += rows.len();
            // A worktree file's hunks each get a header to stage them by.
            if split.is_some() {
                items.extend([
                    StackItem::HeaderPad,
                    StackItem::Hunk {
                        file,
                        start: rows[0],
                        end: rows[rows.len() - 1] + 1,
                    },
                ]);
            }
            items.extend(rows.into_iter().flat_map(|row| lines(file, row)));
        }
    }
    if sections.is_some_and(|split| split >= diffs.len()) {
        items.extend([StackItem::HeaderPad, StackItem::Section(true, 0)]);
    }
    items
}

/// Rows a file's diff leaves out, or its preview.
struct GapBar {
    file: usize,
    range: std::ops::Range<usize>,
    /// How many source lines they are.
    lines: usize,
    /// The headings among them, in a preview.
    headings: String,
    /// How many rows there are in all.
    rows: usize,
    /// Whether they are a preview's.
    blocks: bool,
}

/// The room above and below a Markdown preview in the all-files view.
const PREVIEW_PAD: f32 = 16.;

/// The width of a character of code, in its monospaced font.
pub(super) fn code_char_width(window: &Window) -> f32 {
    let text = window.text_system();
    let font = text.resolve_font(&gpui::font(preferences::code_font()));
    text.advance(font, px(preferences::code_size()), 'm')
        .map_or(preferences::code_size() * 0.6, |size| f32::from(size.width))
}
