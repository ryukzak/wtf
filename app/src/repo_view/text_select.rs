//! Selecting part of the diff's code, as text, to copy: dragged over the
//! code, a word double-clicked, a line triple-clicked, and dragged on from
//! there by words or lines. Lines are picked from their numbers instead.

use gpui::{
    ClipboardItem, Context, Modifiers, MouseDownEvent, MouseMoveEvent, Pixels, Point, Window,
};

use super::*;
use crate::diff_view::{self, Pane};

/// A place in the code: a file's diff row and a byte of its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TextAt {
    pub row: usize,
    pub byte: usize,
}

/// Text selected in one file's diff, in one pane, from `anchor` to `head`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TextSelection {
    pub file: usize,
    pub pane: Pane,
    pub anchor: TextAt,
    pub head: TextAt,
}

impl TextSelection {
    fn ordered(&self) -> (TextAt, TextAt) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
}

/// A press that starts a selection: its clicks, and from where to where
/// it selected.
pub(super) type Press = (usize, TextAt, TextAt);

/// The anchor and head of a selection `press` started, dragged to `at` on
/// line `text`: by characters after one click, else by words or lines,
/// with what the press selected kept whole.
fn drag_to(press: Press, at: TextAt, text: &str) -> (TextAt, TextAt) {
    let (clicks, start, end) = press;
    let (from, to) = match clicks {
        0 | 1 => return (start, at),
        2 => word_around(text, at.byte),
        _ => (0, text.len()),
    };
    let from = TextAt {
        row: at.row,
        byte: from,
    };
    let to = TextAt {
        row: at.row,
        byte: to,
    };
    match from < start {
        true => (end, from),
        false => (start, to.max(end)),
    }
}

impl RepoView {
    /// The pane and the character column, scrolled, the mouse at `position`
    /// is over on a row; columns count from the start of the row's part.
    /// In `pane`, when given, wherever the mouse is.
    fn column_at(
        &self,
        file: usize,
        position: Point<Pixels>,
        pane: Option<Pane>,
    ) -> Option<(Pane, f32)> {
        let bounds = self.stack.scroll.0.borrow().base_handle.bounds();
        let x = f32::from(position.x - bounds.origin.x);
        let width = f32::from(bounds.size.width);
        let gutter = diff_view::gutter_width();
        let half = (width - 1.) / 2.;
        let (pane, left) = match (self.diff_pane.one_column.get(), pane) {
            (true, _) => (Pane::Unified, 2. * gutter),
            (false, Some(Pane::Left)) => (Pane::Left, gutter),
            (false, Some(_)) => (Pane::Right, half + 1. + gutter),
            (false, None) if x < half => (Pane::Left, gutter),
            (false, None) => (Pane::Right, half + 1. + gutter),
        };
        if self.diff_pane.scroll_room.get().1 <= 0. {
            return None;
        }
        Some((pane, (x - left + self.shift(file)) / self.char_width()))
    }

    /// The byte of `row`'s line in `pane` nearest column `column` of
    /// wrapped part `part`.
    fn byte_at(&self, file: usize, row: usize, part: usize, pane: Pane, column: f32) -> usize {
        let Some(text) = self.row_text(file, row, pane) else {
            return 0;
        };
        let start = match self.file_cols(file) {
            Some(cols) => diff_view::wrap_starts(text, cols)
                .get(part)
                .copied()
                .unwrap_or(0),
            None => 0,
        };
        let column = start + column.round().max(0.) as usize;
        text.char_indices()
            .nth(column)
            .map_or(text.len(), |(i, _)| i)
    }

    /// The line of a file's diff row in `pane`.
    pub(super) fn row_text(&self, file: usize, row: usize, pane: Pane) -> Option<&str> {
        let diff = self.stack.diffs.get(file)?.as_ref().ok()?;
        let row = self.shown_rows(diff).get(row)?;
        diff_view::pane_side(row, pane).map(|side| side.text.as_str())
    }

    /// Whether a press at `position` on a row lands on its code, not on
    /// the line numbers, where lines are picked.
    pub(super) fn on_code(&self, file: usize, position: Point<Pixels>) -> bool {
        self.column_at(file, position, None)
            .is_some_and(|(_, column)| column + self.shift(file) / self.char_width() >= 0.)
    }

    fn shift(&self, file: usize) -> f32 {
        match self.file_cols(file) {
            Some(_) => 0.,
            None => self.diff_pane.x.get(),
        }
    }

    fn char_width(&self) -> f32 {
        self.diff_pane.scroll_room.get().1.max(1.)
    }

    /// A press on the code: starts a selection there, a word's on a double
    /// click, the line's on a triple; ⇧ extends the one there is.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn press_text(
        &mut self,
        file: usize,
        row: usize,
        part: usize,
        position: Point<Pixels>,
        clicks: usize,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some((pane, column)) = self.column_at(file, position, None) else {
            return;
        };
        let byte = self.byte_at(file, row, part, pane, column);
        let at = TextAt { row, byte };
        self.line_selection = None;
        self.line_drag = None;
        match &mut self.text_selection {
            Some(selection) if modifiers.shift && selection.file == file => {
                selection.head = at;
                self.selecting_text = Some((1, selection.anchor, selection.anchor));
            }
            _ => {
                let text = self.row_text(file, row, pane).unwrap_or_default();
                let (start, end) = match clicks {
                    1 => (byte, byte),
                    2 => word_around(text, byte),
                    _ => (0, text.len()),
                };
                let (start, end) = (TextAt { row, byte: start }, TextAt { row, byte: end });
                self.text_selection = Some(TextSelection {
                    file,
                    pane,
                    anchor: start,
                    head: end,
                });
                self.selecting_text = Some((clicks, start, end));
            }
        }
        cx.notify();
    }

    /// The mouse over a row while text is being selected: the selection
    /// runs to it, in its own file and pane, by the press's characters,
    /// words or lines. Released, it is over.
    pub(super) fn drag_text(
        &mut self,
        file: usize,
        row: usize,
        part: usize,
        position: Point<Pixels>,
        pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = self.selecting_text else {
            return;
        };
        if !pressed {
            self.selecting_text = None;
            return;
        }
        let Some(selection) = &self.text_selection else {
            return;
        };
        if selection.file != file {
            return;
        }
        let pane = selection.pane;
        let Some((_, column)) = self.column_at(file, position, Some(pane)) else {
            return;
        };
        let byte = self.byte_at(file, row, part, pane, column);
        let text = self.row_text(file, row, pane).unwrap_or_default();
        let (anchor, head) = drag_to(press, TextAt { row, byte }, text);
        if let Some(selection) = &mut self.text_selection
            && (selection.anchor, selection.head) != (anchor, head)
        {
            selection.anchor = anchor;
            selection.head = head;
            cx.notify();
        }
    }

    /// The bytes of `row`'s line selected, and in which pane.
    pub(super) fn selected_in(&self, file: usize, row: usize) -> diff_view::Selected {
        let selection = self.text_selection.as_ref().filter(|s| s.file == file)?;
        let (from, to) = selection.ordered();
        if row < from.row || row > to.row {
            return None;
        }
        let len = self.row_text(file, row, selection.pane).map_or(0, str::len);
        let start = if row == from.row { from.byte } else { 0 };
        let end = if row == to.row { to.byte } else { len };
        Some((selection.pane, start.min(len)..end.min(len)))
    }

    /// Copies the selected text, its lines joined by newlines; a pane with
    /// no line on a row adds none. False with nothing selected.
    pub(super) fn copy_selected_text(&self, cx: &mut Context<Self>) -> bool {
        let Some(selection) = &self.text_selection else {
            return false;
        };
        let (from, to) = selection.ordered();
        if from == to {
            return false;
        }
        let lines: Vec<&str> = (from.row..=to.row)
            .filter_map(|row| {
                let text = self.row_text(selection.file, row, selection.pane)?;
                let start = if row == from.row { from.byte } else { 0 };
                let end = if row == to.row { to.byte } else { text.len() };
                text.get(start.min(text.len())..end.min(text.len()))
            })
            .collect();
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        true
    }

    /// The Snapshot file's line `row`, as shown.
    fn snapshot_line(&self, row: usize) -> Option<&str> {
        let (_, _, text) = self.snapshot.text.as_ref()?;
        text.as_ref().ok()?.lines().nth(row)
    }

    /// Where in the Snapshot file the mouse at `position` over its row
    /// `shown` is nearest: the line, and the byte in it.
    fn snapshot_at(&self, shown: usize, position: Point<Pixels>, window: &Window) -> TextAt {
        let bounds = self.snapshot.scroll.0.borrow().base_handle.bounds();
        let x = f32::from(position.x - bounds.origin.x) - diff_view::gutter_width()
            + self.snapshot.x.get();
        let width = stack::code_char_width(window).max(1.);
        let column = (x / width).round().max(0.) as usize;
        let row = self.snapshot.rows.borrow().get(shown).copied();
        let Some(super::SnapshotRow { line, start, end }) = row else {
            return TextAt {
                row: shown,
                byte: 0,
            };
        };
        let text = self.snapshot_line(line).unwrap_or_default();
        let part = text.get(start..end).unwrap_or_default();
        let byte = part
            .char_indices()
            .nth(column)
            .map_or(end, |(i, _)| start + i);
        TextAt { row: line, byte }
    }

    /// A press on the Snapshot file: starts a selection there, a word's on
    /// a double click, the line's on a triple; ⇧ extends the one there is.
    pub(super) fn press_snapshot(
        &mut self,
        row: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        let TextAt { row, byte } = self.snapshot_at(row, event.position, window);
        match &mut self.snapshot.selection {
            Some((shown, anchor, head)) if event.modifiers.shift && *shown == path => {
                *head = TextAt { row, byte };
                self.snapshot.selecting = Some((1, *anchor, *anchor));
            }
            _ => {
                let text = self.snapshot_line(row).unwrap_or_default();
                let (start, end) = match event.click_count {
                    0 | 1 => (byte, byte),
                    2 => word_around(text, byte),
                    _ => (0, text.len()),
                };
                let (start, end) = (TextAt { row, byte: start }, TextAt { row, byte: end });
                self.snapshot.selection = Some((path, start, end));
                self.snapshot.selecting = Some((event.click_count, start, end));
            }
        }
        cx.notify();
    }

    /// The mouse over the Snapshot file's line `row` while selecting: the
    /// selection runs to it, by the press's characters, words or lines.
    /// Released, it is over.
    pub(super) fn drag_snapshot(
        &mut self,
        row: usize,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = self.snapshot.selecting else {
            return;
        };
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.snapshot.selecting = None;
            return;
        }
        let at = self.snapshot_at(row, event.position, window);
        let text = self.snapshot_line(at.row).unwrap_or_default();
        let (anchor, head) = drag_to(press, at, text);
        if let Some((_, from, to)) = &mut self.snapshot.selection
            && (*from, *to) != (anchor, head)
        {
            *from = anchor;
            *to = head;
            cx.notify();
        }
    }

    /// Copies the text selected in the Snapshot file; false with none.
    pub(super) fn copy_snapshot_text(&self, cx: &mut Context<Self>) -> bool {
        let Some((path, anchor, head)) = &self.snapshot.selection else {
            return false;
        };
        if self.snapshot.path.as_ref() != Some(path) || anchor == head {
            return false;
        }
        let (from, to) = (*anchor.min(head), *anchor.max(head));
        let lines: Vec<&str> = (from.row..=to.row)
            .filter_map(|row| {
                let text = self.snapshot_line(row)?;
                let start = if row == from.row { from.byte } else { 0 };
                let end = if row == to.row { to.byte } else { text.len() };
                text.get(start.min(text.len())..end.min(text.len()))
            })
            .collect();
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: usize, byte: usize) -> TextAt {
        TextAt { row, byte }
    }

    #[test]
    fn a_drag_after_one_click_runs_by_characters() {
        let press = (1, at(0, 2), at(0, 2));
        assert_eq!(drag_to(press, at(1, 5), "let a = b"), (at(0, 2), at(1, 5)));
    }

    #[test]
    fn a_drag_after_a_double_click_runs_by_words_and_keeps_the_word() {
        // "sections" double-clicked on line 0, bytes 4..12.
        let press = (2, at(0, 4), at(0, 12));
        let line = "let sections = foldl place";
        assert_eq!(
            drag_to(press, at(0, 7), line),
            (at(0, 4), at(0, 12)),
            "a wobble inside the word keeps it"
        );
        assert_eq!(drag_to(press, at(0, 17), line), (at(0, 4), at(0, 20)));
        assert_eq!(
            drag_to(press, at(0, 1), line),
            (at(0, 12), at(0, 0)),
            "back to the left, the word stays selected"
        );
    }

    #[test]
    fn a_drag_after_a_triple_click_runs_by_lines_and_keeps_the_line() {
        let press = (3, at(5, 0), at(5, 9));
        assert_eq!(drag_to(press, at(5, 3), "let a = b"), (at(5, 0), at(5, 9)));
        assert_eq!(drag_to(press, at(7, 2), "  c"), (at(5, 0), at(7, 3)));
        assert_eq!(drag_to(press, at(3, 2), "  c"), (at(5, 9), at(3, 0)));
    }
}
