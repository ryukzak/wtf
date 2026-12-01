//! The commit box: typing a message, the model writing one, and committing.

use super::*;

impl RepoView {
    pub(super) fn commit(&mut self, cx: &mut Context<Self>) {
        let message = self.draft.message.trim().to_string();
        let staged = self
            .worktree_split
            .is_some_and(|split| split < self.files.len());
        let amend = self.draft.amend;
        let no_verify = self.draft.no_verify;
        // With no message typed, the commit waits for the model to write one
        // from what is staged.
        if message.is_empty() && staged && !amend && preferences::summaries() {
            self.draft.commit_when_written = true;
            if !self.draft.writing_message {
                self.draft.suggest_key = None;
                self.suggest_message(cx);
            }
            return;
        }
        let Some(path) = self
            .staging_worktree()
            .filter(|_| (staged || amend) && !message.is_empty())
        else {
            return;
        };
        let worktree = path.clone();
        let run = cx
            .background_executor()
            .spawn(async move { wtf_core::commit(&path, &message, amend, no_verify) });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                // The committed worktree's box empties, shown or put away.
                if result.is_ok() {
                    match this.draft.worktree.as_ref() == Some(&worktree) {
                        true => {
                            this.draft = CommitDraft {
                                worktree: Some(worktree),
                                ..CommitDraft::default()
                            }
                        }
                        false => drop(this.drafts.remove(&worktree)),
                    }
                }
                // A failed commit, a hook's checks most often, opens the
                // terminal, where what it printed shows in full.
                if result.is_err() {
                    this.terminal.update(cx, |terminal, _| terminal.open = true);
                }
                this.after_change(result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Keeps a message from the model in the commit box as staging goes on:
    /// once what is staged settles for a moment, it writes one for it. A
    /// message the user typed or edited stays.
    pub(super) fn suggest_message(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.staging_worktree() else {
            return;
        };
        let own = !self.draft.message.trim().is_empty()
            && self.draft.suggested.as_ref() != Some(&self.draft.message);
        if !preferences::summaries() || own || self.draft.amend {
            return;
        }
        let split = self.worktree_split.unwrap_or(self.files.len());
        let key: Vec<String> = self.files[split.min(self.files.len())..]
            .iter()
            .map(|file| format!("{}:{}", file.path(), file.new_id))
            .collect();
        if key.is_empty() {
            if self.draft.suggested.take().as_ref() == Some(&self.draft.message) {
                self.draft.message.clear();
            }
            (self.draft.suggest_key, self.draft.suggest_task) = (None, None);
            self.draft.writing_message = false;
            return;
        }
        let key = key.join(",");
        if self.draft.suggest_key.as_ref() == Some(&key) {
            return;
        }
        self.draft.suggest_key = Some(key);
        self.draft.writing_message = true;
        let varied = std::mem::take(&mut self.draft.rewrite);
        let repo = self.repo_path.clone().unwrap_or_else(|| path.clone());
        self.draft.suggest_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SUGGEST_DELAY).await;
            let prompt = preferences::message_template(&repo);
            let write = cx
                .background_executor()
                .spawn(async move { wtf_core::write_commit_message(&path, &prompt, varied) });
            let written = write.await;
            this.update(cx, |this, cx| {
                this.draft.writing_message = false;
                let own = !this.draft.message.trim().is_empty()
                    && this.draft.suggested.as_ref() != Some(&this.draft.message);
                match (written, own) {
                    // Amend turned on meanwhile keeps the latest commit's message.
                    (Ok(_), false) if this.draft.amend => {}
                    (Ok(message), false) => {
                        this.set_message(message.clone(), false);
                        this.draft.suggested = Some(message);
                        // A commit asked for with the box empty goes now.
                        if std::mem::take(&mut this.draft.commit_when_written) {
                            this.commit(cx);
                        }
                    }
                    (Err(error), _) if this.draft.commit_when_written => {
                        this.draft.commit_when_written = false;
                        this.error_message = Some(message(error));
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Has the model write the message again, in other words, while it is
    /// still the model's.
    fn rewrite_message(&mut self, cx: &mut Context<Self>) {
        if !self.suggesting() || self.draft.writing_message {
            return;
        }
        self.draft.suggest_key = None;
        self.draft.rewrite = true;
        self.suggest_message(cx);
        cx.notify();
    }

    fn commit_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let ctrl = modifiers.control && !modifiers.platform && !modifiers.alt;
        match keystroke.key.as_str() {
            "enter" if modifiers.platform => self.commit(cx),
            "escape" => self.focus.focus(window),
            "z" if modifiers.platform && modifiers.shift => self.redo_message(),
            "z" if modifiers.platform => self.undo_message(),
            "a" if modifiers.platform => {
                self.draft.message_anchor = Some(0);
                self.draft.message_cursor = Some(self.draft.message.len());
            }
            "c" if modifiers.platform => {
                let range = self.message_selection();
                if !range.is_empty() {
                    let copied = self.draft.message[range].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(copied));
                }
            }
            "x" if modifiers.platform => {
                let range = self.message_selection();
                if range.is_empty() {
                    return;
                }
                let mut text = self.draft.message.clone();
                cx.write_to_clipboard(ClipboardItem::new_string(text[range.clone()].to_string()));
                text.replace_range(range.clone(), "");
                self.message_edited(text, range.start, false);
            }
            "up" | "down" => self.cursor_line(keystroke.key == "down", modifiers.shift),
            "p" | "n" if ctrl => self.cursor_line(keystroke.key == "n", modifiers.shift),
            _ => {
                let mut edit = crate::line_edit::LineEdit {
                    text: self.draft.message.clone(),
                    caret: self.cursor(),
                    anchor: self.draft.message_anchor,
                    multiline: true,
                };
                let paste = || cx.read_from_clipboard().and_then(|item| item.text());
                if !edit.edit(keystroke, paste) {
                    return;
                }
                let (text, cursor, anchor) = (edit.text, edit.caret, edit.anchor);
                if text == self.draft.message {
                    self.draft.message_cursor = Some(cursor);
                    self.draft.message_anchor = anchor;
                } else {
                    // Letters typed in a row undo together; anything else is
                    // a step of its own.
                    let letter = keystroke
                        .key_char
                        .as_deref()
                        .is_some_and(|c| c.chars().all(char::is_alphanumeric))
                        && !modifiers.platform
                        && !modifiers.control;
                    self.message_edited(text, cursor, letter);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Puts in an edited message with the cursor at `cursor`.
    fn message_edited(&mut self, text: String, cursor: usize, letter: bool) {
        // The user writes: a message the model is still writing is dropped.
        if self.draft.writing_message {
            (
                self.draft.suggest_task,
                self.draft.writing_message,
                self.draft.commit_when_written,
            ) = (None, false, false);
        }
        let at_end = cursor == text.len();
        self.set_message(text, letter);
        self.draft.message_cursor = Some(cursor);
        if at_end {
            self.message_scroll.scroll_to_bottom();
        }
    }

    /// The selected bytes of the message, in order; empty at the cursor
    /// when none.
    fn message_selection(&self) -> std::ops::Range<usize> {
        let cursor = self.cursor();
        let anchor = self
            .draft
            .message_anchor
            .filter(|&anchor| self.draft.message.is_char_boundary(anchor))
            .unwrap_or(cursor);
        anchor.min(cursor)..anchor.max(cursor)
    }

    /// Changes the commit message, keeping what it was to undo; `letter`
    /// joins a run of typed letters into one step.
    fn set_message(&mut self, text: String, letter: bool) {
        if text == self.draft.message {
            return;
        }
        if !(letter && self.draft.typing_run) {
            let before = std::mem::take(&mut self.draft.message);
            self.draft.message_undo.push(before);
        }
        self.draft.typing_run = letter;
        self.draft.message_redo.clear();
        self.draft.message = text;
        self.draft.message_cursor = None;
        self.draft.message_anchor = None;
    }

    /// The commit message's cursor, on a character of the text.
    pub(super) fn cursor(&self) -> usize {
        let text = &self.draft.message;
        let mut at = self
            .draft
            .message_cursor
            .unwrap_or(text.len())
            .min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Moves the cursor a line up or down, by where the text lies on screen,
    /// selecting on the way with `select`.
    fn cursor_line(&mut self, down: bool, select: bool) {
        let Some(layout) = self.draft.message_layout.borrow().clone() else {
            return;
        };
        let cursor = self.cursor();
        let Some(at) = layout.position_for_index(cursor) else {
            return;
        };
        let line = layout.line_height();
        let target = point(
            at.x + px(1.),
            at.y + if down { line * 1.5 } else { -line * 0.5 },
        );
        let to = layout.index_for_position(target).unwrap_or_else(|i| i);
        self.move_message_cursor(to, select);
    }

    /// Puts the cursor at `to`, selecting from where it was with `select`.
    fn move_message_cursor(&mut self, to: usize, select: bool) {
        let cursor = self.cursor();
        match select {
            true => {
                self.draft.message_anchor.get_or_insert(cursor);
            }
            false => self.draft.message_anchor = None,
        }
        self.draft.message_cursor = Some(to);
        if self.draft.message_anchor == Some(to) {
            self.draft.message_anchor = None;
        }
    }

    fn undo_message(&mut self) {
        if let Some(before) = self.draft.message_undo.pop() {
            let now = std::mem::replace(&mut self.draft.message, before);
            self.draft.message_redo.push(now);
            self.draft.typing_run = false;
            self.draft.message_cursor = None;
            self.draft.message_anchor = None;
        }
    }

    fn redo_message(&mut self) {
        if let Some(after) = self.draft.message_redo.pop() {
            let now = std::mem::replace(&mut self.draft.message, after);
            self.draft.message_undo.push(now);
            self.draft.typing_run = false;
            self.draft.message_cursor = None;
            self.draft.message_anchor = None;
        }
    }

    /// The commit message with its selection and its cursor, drawn over the
    /// text so it takes no room. A click places the cursor, a drag or a
    /// ⇧-click selects, and a double click selects a word.
    fn message_text(&self, focused: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if self.draft.message.is_empty() {
            self.draft.message_layout.replace(None);
            let placeholder_text = match self.draft.writing_message {
                true => "",
                false => "Commit message",
            };
            return placeholder(placeholder_text, focused, theme);
        }
        let range = self.message_selection();
        let highlights = (focused && !range.is_empty()).then(|| {
            (
                range,
                HighlightStyle {
                    background_color: Some(theme.selection),
                    ..Default::default()
                },
            )
        });
        let text = StyledText::new(self.draft.message.clone()).with_highlights(highlights);
        let layout = text.layout().clone();
        self.draft.message_layout.replace(Some(layout.clone()));
        let (cursor, color) = (self.cursor(), theme.accent);
        let caret = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let Some(at) = layout.position_for_index(cursor) else {
                    return;
                };
                let bounds = gpui::Bounds::new(
                    point(at.x - px(0.75), at.y),
                    gpui::size(px(1.5), layout.line_height()),
                );
                window.paint_quad(gpui::fill(bounds, color));
            },
        )
        .absolute()
        .size_full();
        div()
            .id("commit-message-text")
            .relative()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let Some(layout) = this.draft.message_layout.borrow().clone() else {
                        return;
                    };
                    let at = layout
                        .index_for_position(event.position)
                        .unwrap_or_else(|i| i);
                    match event.click_count {
                        1 => this.move_message_cursor(at, event.modifiers.shift),
                        _ => {
                            let (start, end) = word_around(&this.draft.message, at);
                            this.draft.message_anchor = Some(start);
                            this.draft.message_cursor = Some(end);
                        }
                    }
                    this.draft.message_dragging = event.click_count == 1;
                    this.commit_focus.focus(window);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.draft.message_dragging || event.pressed_button != Some(MouseButton::Left) {
                    this.draft.message_dragging = false;
                    return;
                }
                let Some(layout) = this.draft.message_layout.borrow().clone() else {
                    return;
                };
                let at = layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|i| i);
                this.move_message_cursor(at, true);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.draft.message_dragging = false),
            )
            .child(text)
            .when(focused, |text| text.child(caret))
            .into_any_element()
    }

    /// The commit box holds a message the model wrote, untouched.
    fn suggesting(&self) -> bool {
        !self.draft.message.is_empty() && self.draft.suggested.as_ref() == Some(&self.draft.message)
    }

    /// Turns amending on, with the latest commit's message to edit when none
    /// is typed, or off, dropping that message if it is unchanged.
    fn toggle_amend(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.staging_worktree() else {
            return;
        };
        self.draft.amend = !self.draft.amend;
        let amend = self.draft.amend;
        let load = cx.background_executor().spawn({
            let path = path.clone();
            async move { wtf_core::head_message(&path) }
        });
        cx.spawn(async move |this, cx| {
            let head = load.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                // Amend toggled again, or another worktree picked, meanwhile.
                if this.draft.amend != amend || this.draft.worktree.as_ref() != Some(&path) {
                    return;
                }
                if amend && this.draft.message.trim().is_empty() {
                    this.set_message(head, false);
                } else if !amend && this.draft.message.trim() == head.trim() {
                    this.set_message(String::new(), false);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The commit message box above a worktree's changes.
    pub(super) fn commit_box(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.commit_focus.is_focused(window);
        // The message grows and shrinks with the code text, ⌘+ and ⌘-.
        let message_size = preferences::ui_size() * preferences::code_zoom();
        let staged = self
            .worktree_split
            .map_or(0, |split| self.files.len().saturating_sub(split));
        // An empty message is written by the model, when summaries are on.
        let generate = self.draft.message.trim().is_empty()
            && staged > 0
            && !self.draft.amend
            && preferences::summaries();
        let ready =
            (staged > 0 || self.draft.amend) && (!self.draft.message.trim().is_empty() || generate);
        let label = match (self.draft.amend, staged) {
            (true, 0) => "Amend message".to_string(),
            (true, _) => format!(
                "Amend with {staged} file{}",
                if staged == 1 { "" } else { "s" }
            ),
            (false, 0) => "Nothing staged".to_string(),
            (false, _) => format!("Commit {staged} file{}", if staged == 1 { "" } else { "s" }),
        };
        let has_changes = !self.files.is_empty();
        div()
            .flex()
            .flex_none()
            .gap(px(8.))
            .p(px(8.))
            .border_b_1()
            .border_color(theme.separator)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("commit-message")
                            .track_focus(&self.commit_focus)
                            .on_key_down(cx.listener(Self::commit_key))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_focus.focus(window);
                                cx.notify();
                            }))
                            .flex_1()
                            .min_w_0()
                            // Four lines high whatever it holds, so the view
                            // under it stays put; a longer message scrolls.
                            .h(px(4. * MESSAGE_LINE * message_size + 14.))
                            .text_size(px(message_size))
                            .line_height(px(MESSAGE_LINE * message_size))
                            .overflow_y_scroll()
                            .track_scroll(&self.message_scroll)
                            .p(px(6.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if focused {
                                theme.accent
                            } else {
                                theme.separator
                            })
                            // A message being rewritten fades under the
                            // writing mark.
                            .child(
                                div()
                                    .when(self.draft.writing_message, |text| text.opacity(0.3))
                                    .child(self.message_text(focused, theme, cx)),
                            ),
                    )
                    // While the model writes, into an empty box or over its own
                    // message as staging changes: grey words and a pulsing mark
                    // in the middle.
                    .when(
                        self.draft.writing_message
                            && (self.draft.message.is_empty() || self.suggesting()),
                        |field| {
                            field.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.))
                                    .text_color(theme.secondary)
                                    .child(working_mark(
                                        "writing-message",
                                        (preferences::ui_size() * 0.85).round(),
                                        theme,
                                    ))
                                    .child(shimmer(
                                        "writing-message-text",
                                        "Writing a commit message…".to_string(),
                                        theme.secondary,
                                        theme.foreground,
                                    )),
                            )
                        },
                    )
                    // A model at work, or its message in the box: a mark in the
                    // corner that says so on hover.
                    .children(self.suggesting().then(|| {
                        let note = "Written by Apple Intelligence from what is staged; rewritten \
                                    as staging changes until you edit it. Click the dots for another \
                                    wording. ⌘Z brings back what was there.";
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(6.))
                            .group("ai-mark")
                            .child(
                                div()
                                    .id("ai-mark")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.rewrite_message(cx)
                                    }))
                                    .child(ai_mark((preferences::ui_size() * 0.75).round(), None, theme)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(16.))
                                    .right_0()
                                    .w(px(240.))
                                    .p(px(6.))
                                    .rounded(px(4.))
                                    .map(|panel| floating(panel, theme))
                                    .text_xs()
                                    .invisible()
                                    .group_hover("ai-mark", |note| note.visible())
                                    .child(note),
                            )
                    })),
            )
            // The button over the column's width, its shortcut in it; under
            // it, Amend and Stash on one line.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(gpui::rems(COMMIT_COLUMN))
                    .gap(px(8.))
                    .child(
                        div()
                            .id("commit-button")
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .w_full()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .border_1()
                            .map(|button| match ready {
                                true => button
                                    .bg(theme.accent)
                                    .border_color(theme.accent)
                                    .text_color(theme.tag_head_text)
                                    .cursor_pointer()
                                    .hover(|button| button.opacity(0.85)),
                                false => button
                                    .justify_center()
                                    .border_color(theme.separator)
                                    .text_color(theme.secondary),
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.commit(cx)))
                            .child(div().truncate().child(label))
                            .when(ready, |button| {
                                button.child(div().flex_none().opacity(0.75).child("⌘↩"))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                .child(
                                    div()
                                        .id("amend")
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| this.toggle_amend(cx)))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(12.))
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(theme.secondary)
                                                .when(self.draft.amend, |check| {
                                                    check
                                                        .bg(theme.accent)
                                                        .border_color(theme.accent)
                                                        .text_color(theme.tag_head_text)
                                                        .child("✓")
                                                }),
                                        )
                                        .child("Amend"),
                                )
                                .child(
                                    div()
                                        .id("no-verify")
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.no_verify = !this.draft.no_verify;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(12.))
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(theme.secondary)
                                                .when(self.draft.no_verify, |check| {
                                                    check
                                                        .bg(theme.accent)
                                                        .border_color(theme.accent)
                                                        .text_color(theme.tag_head_text)
                                                        .child("✓")
                                                }),
                                        )
                                        .child("No verify"),
                                )
                            )
                            // Puts all the changes, untracked files too,
                            // aside in a stash, named by the message box when
                            // it says something.
                            .when(has_changes, |row| {
                                row.child(
                                    div()
                                        .id("stash-changes")
                                        .px(px(8.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(theme.separator)
                                        .cursor_pointer()
                                        .hover(|button| button.bg(theme.selection))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(path) = this.staging_worktree() {
                                                let line = popups::stash_push(
                                                    &path,
                                                    &this.draft.message,
                                                    &[],
                                                );
                                                this.expect_stash();
                                                this.run_in_terminal(line, window, cx);
                                            }
                                        }))
                                        .child("Stash"),
                                )
                            }),
                    ),
            )
    }
}

/// The commit box's column of buttons, in rems so it grows with the text:
/// wide enough for "Amend with 12 files ⌘↩".
const COMMIT_COLUMN: f32 = 12.5;

/// An empty field's placeholder, with the caret laid over its start while
/// the field has focus, so the placeholder starts where typed text will.
fn placeholder(text: &str, focused: bool, theme: &Theme) -> AnyElement {
    div()
        .relative()
        .text_color(theme.secondary)
        .child(text.to_string())
        .when(focused, |field| {
            field.child(
                div()
                    .absolute()
                    .left(px(-0.75))
                    .top_0()
                    .bottom_0()
                    .w(px(1.5))
                    .bg(theme.accent),
            )
        })
        .into_any_element()
}
