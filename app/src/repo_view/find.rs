//! Find in what the review shows: the file in Snapshot, the file's diff, or
//! every file's. ⌘F opens a bar over it; what matches is marked, and Enter
//! or ⌘G goes from one match to the next.

use super::*;
use crate::diff_view::Pane;
use crate::text_field::Field;

/// A match: in which file of the all-files view (0 in the others), which
/// row of its diff as shown or line of the Snapshot file, which pane, and
/// which bytes of the line.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Hit {
    pub file: usize,
    pub row: usize,
    pub pane: Pane,
    pub range: std::ops::Range<usize>,
}

/// What the matches were sought in, to seek them again when it changes:
/// the query, then the view and its text's place in memory, which moves
/// when the text is read again.
#[derive(Debug, Clone, PartialEq)]
struct Sought {
    query: String,
    view: u8,
    text: usize,
    rows: usize,
    one: bool,
}

#[derive(Default)]
pub(super) struct Find {
    /// The bar shows, and matches are marked.
    pub open: bool,
    pub field: Field,
    /// The matches, in order, and what they were sought in.
    hits: RefCell<(Option<Sought>, Rc<Vec<Hit>>)>,
    /// The match Enter went to.
    current: Cell<usize>,
    /// The view goes to the current match when next drawn.
    reveal: Cell<bool>,
}

impl Find {
    /// The match Enter went to, by its place among them.
    pub fn current(&self) -> usize {
        self.current.get()
    }
}

/// Where `query` is in `text`, by bytes, not overlapping; with no capital
/// letter in it, whatever the case.
pub(super) fn matches(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    if query.chars().any(char::is_uppercase) {
        return text
            .match_indices(query)
            .map(|(at, found)| at..at + found.len())
            .collect();
    }
    // Lowered, a character may take other bytes: each byte of the lowered
    // text maps back to where its character starts in `text`.
    let mut lower = String::with_capacity(text.len());
    let mut back = Vec::with_capacity(text.len() + 1);
    for (at, c) in text.char_indices() {
        for l in c.to_lowercase() {
            let before = lower.len();
            lower.push(l);
            back.extend(std::iter::repeat_n(at, lower.len() - before));
        }
    }
    back.push(text.len());
    lower
        .match_indices(query)
        .map(|(at, found)| back[at]..back[at + found.len()])
        .filter(|range| range.start < range.end)
        .collect()
}

/// The matches in a diff row: in its one line when `one`, else in each
/// side, old first.
fn row_hits(
    row: &wtf_core::DiffRow,
    one: bool,
    query: &str,
    file: usize,
    index: usize,
) -> Vec<Hit> {
    let panes: &[Pane] = match one {
        true => &[Pane::Unified],
        false => &[Pane::Left, Pane::Right],
    };
    panes
        .iter()
        .filter_map(|&pane| Some((pane, diff_view::pane_side(row, pane)?)))
        .flat_map(|(pane, side)| {
            matches(&side.text, query)
                .into_iter()
                .map(move |range| Hit {
                    file,
                    row: index,
                    pane,
                    range,
                })
        })
        .collect()
}

impl RepoView {
    /// Opens the bar, or goes back to it, its text selected to type over.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = true;
        let edit = &mut self.find.field.edit;
        edit.anchor = Some(0);
        edit.caret = edit.text.len();
        self.find_focus.focus(window);
        self.find.reveal.set(true);
        cx.notify();
    }

    /// Closes the bar, its marks gone.
    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = false;
        self.focus.focus(window);
        cx.notify();
    }

    /// Goes to the next match, or the one before `back`, round from the
    /// last to the first.
    pub(super) fn find_step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find.open {
            return self.open_find(window, cx);
        }
        let count = self.find_hits().len();
        if count == 0 {
            return;
        }
        let at = self.find.current.get().min(count - 1);
        self.find.current.set(match back {
            true => (at + count - 1) % count,
            false => (at + 1) % count,
        });
        self.find.reveal.set(true);
        cx.notify();
    }

    fn find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        match keystroke.key.as_str() {
            "enter" => self.find_step(keystroke.modifiers.shift, window, cx),
            "escape" => self.close_find(window, cx),
            _ => {
                let before = self.find.field.text().to_string();
                if !self.find.field.key(keystroke, cx) {
                    return;
                }
                if self.find.field.text() != before {
                    self.find.current.set(0);
                    self.find.reveal.set(true);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The matches in what the review shows, sought again when the query
    /// or the text changes.
    pub(super) fn find_hits(&self) -> Rc<Vec<Hit>> {
        let query = self.find.field.text();
        if !self.find.open || query.is_empty() {
            return Rc::new(Vec::new());
        }
        let one = self.one_column.get();
        let sought = match self.find_view() {
            FindView::Snapshot(text) => Sought {
                query: query.to_string(),
                view: 0,
                text: text.as_ptr() as usize,
                rows: text.len(),
                one,
            },
            FindView::Stacked => Sought {
                query: query.to_string(),
                view: 1,
                text: self.stacked_diffs.as_ptr() as usize,
                rows: self.stacked.len(),
                one,
            },
            FindView::Diff(diff) => Sought {
                query: query.to_string(),
                view: 2,
                text: diff.rows.as_ptr() as usize,
                rows: diff.rows.len(),
                one,
            },
            FindView::None => return Rc::new(Vec::new()),
        };
        {
            let cached = self.find.hits.borrow();
            if cached.0.as_ref() == Some(&sought) {
                return cached.1.clone();
            }
        }
        let hits: Vec<Hit> = match self.find_view() {
            FindView::Snapshot(text) => text
                .lines()
                .enumerate()
                .flat_map(|(line, text)| {
                    matches(text, query).into_iter().map(move |range| Hit {
                        file: 0,
                        row: line,
                        pane: Pane::Unified,
                        range,
                    })
                })
                .collect(),
            // The rows shown: folded files and the lines between hunks
            // are left out.
            FindView::Stacked => self
                .stacked
                .iter()
                .filter_map(|item| match *item {
                    StackItem::Row(file, row, 0) => Some((file, row)),
                    _ => None,
                })
                .flat_map(|(file, row)| match self.stacked_diffs.get(file) {
                    Some(Ok(diff)) => match diff_view::shown(diff, one).get(row) {
                        Some(shown) => row_hits(shown, one, query, file, row),
                        None => Vec::new(),
                    },
                    _ => Vec::new(),
                })
                .collect(),
            FindView::Diff(diff) => diff_view::shown(diff, one)
                .iter()
                .enumerate()
                .flat_map(|(index, row)| row_hits(row, one, query, 0, index))
                .collect(),
            FindView::None => Vec::new(),
        };
        let hits = Rc::new(hits);
        self.find
            .current
            .set(self.find.current.get().min(hits.len().saturating_sub(1)));
        *self.find.hits.borrow_mut() = (Some(sought), hits.clone());
        hits
    }

    /// What the review shows, as `detail` picks it.
    fn find_view(&self) -> FindView<'_> {
        if self.snapshot_mode {
            return match (&self.snapshot.path, &self.snapshot.text) {
                (Some(path), Some((_, shown, Ok(text)))) if shown == path => {
                    FindView::Snapshot(text)
                }
                _ => FindView::None,
            };
        }
        if self.is_stacked() {
            return FindView::Stacked;
        }
        match &self.diff {
            Some(diff) => FindView::Diff(diff),
            None => FindView::None,
        }
    }

    /// The match the view goes to, once, after Enter or typing.
    pub(super) fn find_reveal(&self) -> Option<Hit> {
        if !self.find.reveal.take() {
            return None;
        }
        self.find_hits().get(self.find.current.get()).cloned()
    }

    /// The matches in a row, each in its color, for it to mark.
    pub(super) fn found_in(&self, file: usize, row: usize, theme: &Theme) -> Vec<diff_view::Found> {
        let hits = self.find_hits();
        let current = self.find.current.get();
        let from = hits.partition_point(|hit| (hit.file, hit.row) < (file, row));
        hits[from..]
            .iter()
            .enumerate()
            .take_while(|(_, hit)| (hit.file, hit.row) == (file, row))
            .map(|(k, hit)| {
                let color = match from + k == current {
                    true => theme.found_current,
                    false => theme.found,
                };
                (hit.pane, hit.range.clone(), color)
            })
            .collect()
    }

    /// Scrolls the code sideways, while lines run on, for a match to show:
    /// `x` as scrolled, `room` the code's width, `max` as far as it goes.
    pub(super) fn reveal_sideways(
        text: &str,
        range: &std::ops::Range<usize>,
        x: f32,
        room: f32,
        char_width: f32,
        max: f32,
    ) -> f32 {
        let column = |byte: usize| text[..byte.min(text.len())].chars().count() as f32 * char_width;
        let (start, end) = (column(range.start), column(range.end));
        if room <= 0. || (start >= x && end <= x + room) {
            return x;
        }
        (start - room / 3.).clamp(0., max.max(0.))
    }

    /// Scrolls the diff's code sideways for a match in `text` to show,
    /// unless its lines wrap at `cols`.
    pub(super) fn reveal_diff_sideways(
        &self,
        text: &str,
        range: &std::ops::Range<usize>,
        cols: Option<usize>,
    ) {
        if cols.is_some() {
            return;
        }
        let (room, char_width) = self.scroll_room.get();
        let x = self.diff_x.get();
        let max = self.diff_max_x.get();
        self.diff_x
            .set(Self::reveal_sideways(text, range, x, room, char_width, max));
    }

    /// Which of a wrapped line's rows, at `cols` characters, a match starts in.
    pub(super) fn wrapped_part(text: &str, byte: usize, cols: Option<usize>) -> usize {
        let Some(cols) = cols else {
            return 0;
        };
        let column = text[..byte.min(text.len())].chars().count();
        diff_view::wrap_starts(text, cols)
            .partition_point(|&start| start <= column)
            .saturating_sub(1)
    }

    /// The bar over the review: the query, which match of how many, ↑ and ↓
    /// between them, and × to close.
    pub(super) fn find_bar(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.find.open {
            return None;
        }
        let focused = self.find_focus.is_focused(window);
        let hits = self.find_hits();
        let count = match (self.find.field.text().is_empty(), hits.len()) {
            (true, _) => String::new(),
            (false, 0) => "No matches".to_string(),
            (false, n) => format!("{} of {n}", self.find.current.get().min(n - 1) + 1),
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px(px(5.))
                .rounded(px(3.))
                .text_color(theme.secondary)
                .cursor_pointer()
                .hover(|button| button.bg(theme.selection))
                .child(label)
        };
        Some(
            div()
                .id("find-bar")
                .occlude()
                .absolute()
                .top(px(6.))
                .right(px(16.))
                .w(px(320.))
                .flex()
                .items_center()
                .gap(px(4.))
                .p(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme.separator)
                .bg(theme.background)
                .shadow_md()
                .text_xs()
                .child(
                    div()
                        .id("find-field")
                        .track_focus(&self.find_focus)
                        .on_key_down(cx.listener(Self::find_key))
                        .on_click(cx.listener(|this, _, window, _| this.find_focus.focus(window)))
                        .flex_1()
                        .min_w_0()
                        .h(px(22.))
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
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(self.find.field.render(
                            "find-text",
                            "Find",
                            focused,
                            true,
                            Vec::new(),
                            &self.find_focus,
                            theme,
                            |this: &mut Self| Some(&mut this.find.field),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .min_w(px(64.))
                        .text_right()
                        .text_color(match hits.is_empty() && !count.is_empty() {
                            true => theme.error,
                            false => theme.secondary,
                        })
                        .child(count),
                )
                .child(
                    button("find-previous", "↑").on_click(
                        cx.listener(|this, _, window, cx| this.find_step(true, window, cx)),
                    ),
                )
                .child(
                    button("find-next", "↓").on_click(
                        cx.listener(|this, _, window, cx| this.find_step(false, window, cx)),
                    ),
                )
                .child(
                    button("find-close", "✕")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

/// What the review shows, to find in.
enum FindView<'a> {
    Snapshot(&'a str),
    Stacked,
    Diff(&'a FileDiff),
    None,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_any_case_unless_the_query_has_capitals() {
        assert_eq!(matches("Foo foo FOO", "foo"), vec![0..3, 4..7, 8..11]);
        assert_eq!(matches("Foo foo FOO", "Foo"), vec![0..3]);
        assert_eq!(matches("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(matches("abc", ""), Vec::<std::ops::Range<usize>>::new());
        // Bytes are the text's own, though lowered characters take others.
        assert_eq!(matches("İx Straße", "straße"), vec![4..11]);
        assert_eq!(matches("ÀB àb", "àb"), vec![0..3, 4..7]);
    }

    #[test]
    fn a_match_shows_in_the_row_it_wraps_into() {
        assert_eq!(RepoView::wrapped_part("abcdef", 4, None), 0);
        let text = "aaaa bbbb cccc";
        let part = |byte| RepoView::wrapped_part(text, byte, Some(5));
        assert_eq!((part(0), part(5), part(12)), (0, 1, 2));
    }

    #[test]
    fn scrolls_sideways_only_for_a_match_out_of_sight() {
        let text = "x".repeat(200);
        let reveal = |range, x| RepoView::reveal_sideways(&text, &range, x, 100., 10., 1900.);
        assert_eq!(reveal(2..4, 0.), 0.);
        assert_eq!(reveal(50..52, 0.), 500. - 100. / 3.);
        assert_eq!(reveal(1..2, 300.), 0.);
    }
}
