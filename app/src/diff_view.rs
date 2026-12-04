use gpui::{AnyElement, Div, HighlightStyle, Hsla, StyledText, div, prelude::*, px};
use wtf_core::{DiffRow, DiffSide, FileDiff};

use crate::syntax::{Colors, Spans};
use crate::theme::Theme;

/// Diff rows are a line of code tall, as Settings set it; section and file
/// headers share their height.
pub fn row_height() -> f32 {
    crate::preferences::code_line_height()
}

/// Room for line numbers: four digits of code.
pub fn gutter_width() -> f32 {
    crate::preferences::code_size() * 4.
}

pub fn is_change(row: &DiffRow) -> bool {
    match (&row.left, &row.right) {
        (Some(left), Some(right)) => !left.changes.is_empty() || !right.changes.is_empty(),
        _ => true,
    }
}

/// Index of the first changed row, to scroll the diff to it.
pub fn first_change(rows: &[DiffRow]) -> Option<usize> {
    rows.iter().position(is_change)
}

/// The rows to show around changes, keeping `context` rows on each side; `None`
/// marks skipped rows.
#[cfg(test)]
pub fn hunks(rows: &[DiffRow], context: usize) -> Vec<Option<usize>> {
    let mut shown: Vec<Option<usize>> = shown_rows(rows, context, &[])
        .into_iter()
        .map(|shown| match shown {
            Shown::Row(row) => Some(row),
            Shown::Gap(..) => None,
        })
        .collect();
    if shown.last() == Some(&None) {
        shown.pop();
    }
    shown
}

/// A row a diff shows, or the rows `start..end` it skips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shown {
    Row(usize),
    Gap(usize, usize),
}

/// The rows to show: `context` rows on each side of changes, and those
/// `revealed` by hand; the rest skipped, before, between and after them.
/// A file with no changes shows nothing.
pub fn shown_rows(
    rows: &[DiffRow],
    context: usize,
    revealed: &[std::ops::Range<usize>],
) -> Vec<Shown> {
    let mut keep = vec![false; rows.len()];
    for (i, _) in rows.iter().enumerate().filter(|(_, row)| is_change(row)) {
        let end = (i + context + 1).min(rows.len());
        keep[i.saturating_sub(context)..end].fill(true);
    }
    if !keep.contains(&true) {
        return Vec::new();
    }
    for range in revealed {
        let end = range.end.min(rows.len());
        keep[range.start.min(end)..end].fill(true);
    }
    let mut shown = Vec::new();
    let mut i = 0;
    while i < keep.len() {
        match keep[i] {
            true => {
                shown.push(Shown::Row(i));
                i += 1;
            }
            false => {
                let end = (i..keep.len()).find(|&k| keep[k]).unwrap_or(keep.len());
                shown.push(Shown::Gap(i, end));
                i = end;
            }
        }
    }
    shown
}

/// How a diff row's code fits its side: cut at the edge and moved left by
/// a horizontal scroll, `x`, where the first `shown` characters show; or
/// wrapped at `cols` characters, as line `part` of the row.
#[derive(Clone, Copy)]
pub enum Fit {
    Scroll { x: f32, shown: usize },
    Wrap { cols: usize, part: usize },
}

/// How many lines a row takes wrapped at `cols` characters: as many as its
/// longer side needs.
pub fn parts(row: &DiffRow, cols: usize) -> usize {
    let lines = |side: &Option<DiffSide>| {
        side.as_ref()
            .map_or(1, |side| wrap_starts(&side.text, cols).len())
    };
    lines(&row.left).max(lines(&row.right))
}

/// Where each line of `text` starts, in characters, wrapped at `cols`: after
/// the last space that fits, so words stay whole, or mid-word when one
/// alone is longer than a line.
pub fn wrap_starts(text: &str, cols: usize) -> Vec<usize> {
    let chars: Vec<char> = text.chars().collect();
    let cols = cols.max(1);
    let mut starts = vec![0];
    let mut start = 0;
    while chars.len() - start > cols {
        let end = start + cols;
        // A cut after a space, with more than spaces before it: indentation
        // alone is no line.
        let cut = (start + 1..=end).rev().find(|&at| {
            chars[at - 1].is_whitespace() && chars[start..at].iter().any(|c| !c.is_whitespace())
        });
        start = cut.unwrap_or(end);
        starts.push(start);
    }
    starts
}

/// The longest changed line of `rows`, in characters: how far the code
/// scrolls sideways, so changes show whole, not long lines around them.
pub fn widest_changed(rows: &[DiffRow]) -> usize {
    rows.iter()
        .filter(|row| is_change(row))
        .flat_map(|row| [&row.left, &row.right])
        .flatten()
        .map(|side| side.text.chars().count())
        .max()
        .unwrap_or(0)
}

/// A diff's rows as they show: side by side, or in `one` column.
pub fn shown(diff: &FileDiff, one: bool) -> &[DiffRow] {
    match one {
        true => &diff.unified,
        false => &diff.rows,
    }
}

/// Which code of a row text is selected in: a side of a split diff, or
/// the one line a unified row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Left,
    Right,
    Unified,
}

/// The line of `row` that `pane` shows, if any.
pub fn pane_side(row: &DiffRow, pane: Pane) -> Option<&DiffSide> {
    match pane {
        Pane::Left => row.left.as_ref(),
        Pane::Right => row.right.as_ref(),
        Pane::Unified => row.right.as_ref().or(row.left.as_ref()),
    }
}

/// Text selected in a row: in which pane, and which bytes of its line.
pub type Selected = Option<(Pane, std::ops::Range<usize>)>;

/// Text Find matched in a row: in which pane, which bytes, and the color
/// it shows in.
pub type Found = (Pane, std::ops::Range<usize>, Hsla);

/// A diff row, its code colored by `colors` when its file has them; in
/// `one` column, a row of the unified rows. `selected` and `found` text
/// is marked.
pub fn row(
    row: &DiffRow,
    theme: &Theme,
    colors: Option<&Colors>,
    fit: Fit,
    one: bool,
    selected: Selected,
    found: &[Found],
) -> Div {
    let in_pane = |pane: Pane| {
        selected
            .clone()
            .filter(|(at, _)| *at == pane)
            .map(|(_, range)| range)
    };
    let found_in = |pane: Pane| -> Vec<(std::ops::Range<usize>, Hsla)> {
        found
            .iter()
            .filter(|(at, _, _)| *at == pane)
            .map(|(_, range, color)| (range.clone(), *color))
            .collect()
    };
    if one {
        let (selected, found) = (in_pane(Pane::Unified), found_in(Pane::Unified));
        return unified_row(row, theme, colors, fit, selected, found);
    }
    div()
        .flex()
        .w_full()
        .h(px(row_height()))
        .child(side(
            row.left.as_ref(),
            colors.and_then(|colors| colors.left(row.left.as_ref())),
            theme,
            theme.deleted,
            theme.deleted_char,
            fit,
            in_pane(Pane::Left),
            found_in(Pane::Left),
        ))
        .child(div().w(px(1.)).h_full().bg(theme.separator))
        .child(side(
            row.right.as_ref(),
            colors.and_then(|colors| colors.right(row.right.as_ref())),
            theme,
            theme.inserted,
            theme.inserted_char,
            fit,
            in_pane(Pane::Right),
            found_in(Pane::Right),
        ))
}

/// A row of one column: an old line, a new one, or one both sides share,
/// its numbers on the left, old then new, as `git diff` reads.
fn unified_row(
    row: &DiffRow,
    theme: &Theme,
    colors: Option<&Colors>,
    fit: Fit,
    selected: Option<std::ops::Range<usize>>,
    found: Vec<(std::ops::Range<usize>, Hsla)>,
) -> Div {
    let (side, code, line, char, old, new) = match (&row.left, &row.right) {
        (Some(left), None) => (
            left,
            colors.and_then(|colors| colors.left(Some(left))),
            Some(theme.deleted),
            theme.deleted_char,
            Some(left.line_number),
            None,
        ),
        (None, Some(right)) => (
            right,
            colors.and_then(|colors| colors.right(Some(right))),
            Some(theme.inserted),
            theme.inserted_char,
            None,
            Some(right.line_number),
        ),
        (Some(left), Some(right)) => (
            right,
            colors.and_then(|colors| colors.right(Some(right))),
            None,
            theme.inserted_char,
            Some(left.line_number),
            Some(right.line_number),
        ),
        (None, None) => return div().w_full().h(px(row_height())),
    };
    let first = matches!(fit, Fit::Scroll { .. } | Fit::Wrap { part: 0, .. });
    let number = |n: Option<u32>| {
        div()
            .flex_none()
            .w(px(gutter_width()))
            .pr(px(8.))
            .text_right()
            .text_color(theme.secondary)
            // Lines are picked from their numbers; the code selects text.
            .cursor_pointer()
            .when(first, |gutter| gutter.children(n.map(|n| n.to_string())))
    };
    // The code as a side of its own, its number left out: both are drawn
    // here.
    let cell = side_cell(
        Some(side),
        code,
        theme,
        line.unwrap_or(theme.background),
        char,
        fit,
        false,
        selected,
        found,
    );
    div()
        .flex()
        .w_full()
        .h(px(row_height()))
        .when_some(line, |row, line| row.bg(line))
        .child(number(old))
        .child(number(new))
        .child(cell)
}

/// A line's runs: code colors, with changed words marked over them.
fn highlights(
    side: &DiffSide,
    code: Option<&Spans>,
    theme: &Theme,
    char: Hsla,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    // Changed words are marked only within a line that is partly changed; a
    // line changed as a whole is marked by its background alone, past its
    // indentation.
    let indent = side.text.len() - side.text.trim_start().len();
    let whole = side
        .changes
        .iter()
        .any(|change| change.start <= indent && change.end >= side.text.trim_end().len());
    let changes: &[wtf_core::TextRange] = match whole {
        true => &[],
        false => &side.changes,
    };
    // Code colors, with changed words marked over them: runs cut wherever
    // either starts or ends, so they never overlap.
    let mut cuts = vec![0, side.text.len()];
    for change in changes {
        cuts.extend([change.start, change.end]);
    }
    // Colors made for other text are left out rather than cut a character.
    let fits = |range: &std::ops::Range<usize>| {
        range.end <= side.text.len()
            && side.text.is_char_boundary(range.start)
            && side.text.is_char_boundary(range.end)
    };
    let code: Vec<&(std::ops::Range<usize>, Hsla)> = code
        .into_iter()
        .flatten()
        .filter(|(range, _)| fits(range))
        .collect();
    for (range, _) in &code {
        cuts.extend([range.start, range.end]);
    }
    cuts.retain(|&cut| side.text.is_char_boundary(cut));
    cuts.sort_unstable();
    cuts.dedup();
    // Each run between cuts takes the first code color over it and whether
    // a change is: marked run by run, so a line costs its length, not its
    // runs times its colors.
    let runs = cuts.len().saturating_sub(1);
    let at = |byte: usize| cuts.partition_point(|&cut| cut < byte);
    let mut in_changes = vec![false; runs];
    let span = |start: usize, end: usize| {
        let to = at(end).min(runs);
        at(start).min(to)..to
    };
    for change in changes {
        in_changes[span(change.start, change.end)].fill(true);
    }
    let mut colors: Vec<Option<Hsla>> = vec![None; runs];
    for (range, color) in code.iter().rev() {
        colors[span(range.start, range.end)].fill(Some(*color));
    }
    cuts.windows(2)
        .enumerate()
        .map(|(run, cut)| {
            let (start, end) = (cut[0], cut[1]);
            let in_change = in_changes[run];
            let color = colors[run];
            let style = HighlightStyle {
                color: match (color, in_change) {
                    (Some(color), _) => Some(color),
                    (None, true) => Some(theme.changed_char_text),
                    (None, false) => None,
                },
                background_color: in_change.then_some(char),
                ..Default::default()
            };
            (start..end, style)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn side(
    side: Option<&DiffSide>,
    code: Option<&Spans>,
    theme: &Theme,
    line: Hsla,
    char: Hsla,
    fit: Fit,
    selected: Option<std::ops::Range<usize>>,
    found: Vec<(std::ops::Range<usize>, Hsla)>,
) -> AnyElement {
    side_cell(side, code, theme, line, char, fit, true, selected, found)
}

/// `highlights` with what they leave out of a line `len` bytes long
/// filled in unstyled, so they cover it end to end.
pub fn covering(
    mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    len: usize,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    highlights.sort_by_key(|(range, _)| range.start);
    let mut covered = Vec::with_capacity(highlights.len() * 2 + 1);
    let mut at = 0;
    for (range, style) in highlights {
        if range.start < at {
            continue;
        }
        if at < range.start {
            covered.push((at..range.start, HighlightStyle::default()));
        }
        at = range.end;
        covered.push((range, style));
    }
    if at < len {
        covered.push((at..len, HighlightStyle::default()));
    }
    covered
}

/// `highlights`, covering a line end to end, with each of `marks`' bytes
/// in its color: what Find matched.
pub fn with_marks(
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    marks: impl IntoIterator<Item = (std::ops::Range<usize>, Hsla)>,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    marks
        .into_iter()
        .fold(highlights, |highlights, (range, color)| {
            with_selection(highlights, Some(range), color)
        })
}

/// `highlights`, covering a line end to end, with the `selected` bytes'
/// background the selection's.
pub fn with_selection(
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    selected: Option<std::ops::Range<usize>>,
    color: Hsla,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let Some(selected) = selected.filter(|range| range.start < range.end) else {
        return highlights;
    };
    highlights
        .into_iter()
        .flat_map(|(range, style)| {
            let inside = range.start.max(selected.start)..range.end.min(selected.end);
            if inside.start >= inside.end {
                return vec![(range, style)];
            }
            let marked = HighlightStyle {
                background_color: Some(color),
                ..style
            };
            [
                (range.start..inside.start, style),
                (inside.clone(), marked),
                (inside.end..range.end, style),
            ]
            .into_iter()
            .filter(|(range, _)| range.start < range.end)
            .collect()
        })
        .collect()
}

/// A side's code, tinted as `line` when changed, after its line number
/// when `numbered`.
#[allow(clippy::too_many_arguments)]
fn side_cell(
    side: Option<&DiffSide>,
    code: Option<&Spans>,
    theme: &Theme,
    line: Hsla,
    char: Hsla,
    fit: Fit,
    numbered: bool,
    selected: Option<std::ops::Range<usize>>,
    found: Vec<(std::ops::Range<usize>, Hsla)>,
) -> AnyElement {
    let cell = div().flex().flex_1().min_w_0().h_full().overflow_hidden();
    let Some(side) = side else {
        return cell.bg(theme.filler).into_any_element();
    };
    let changed = !side.changes.is_empty();
    let cropped = match fit {
        Fit::Scroll { shown, .. } => side.text.chars().count() > shown,
        Fit::Wrap { .. } => false,
    };
    let highlights = with_selection(
        with_marks(highlights(side, code, theme, char), found),
        selected,
        theme.selection,
    );
    // Wrapped, a row shows a piece of its line, the number on the first.
    let (text, highlights, number, shift) = match fit {
        Fit::Scroll { x, .. } => (side.text.clone(), highlights, true, x),
        Fit::Wrap { cols, part } => {
            let at = |n: usize| {
                side.text
                    .char_indices()
                    .nth(n)
                    .map_or(side.text.len(), |(i, _)| i)
            };
            let starts = wrap_starts(&side.text, cols);
            let (start, end) = match starts.get(part) {
                Some(&from) => (
                    at(from),
                    starts.get(part + 1).map_or(side.text.len(), |&to| at(to)),
                ),
                None => (side.text.len(), side.text.len()),
            };
            let highlights = highlights
                .into_iter()
                .filter_map(|(range, style)| {
                    let (from, to) = (range.start.max(start), range.end.min(end));
                    (from < to).then(|| (from - start..to - start, style))
                })
                .collect();
            (side.text[start..end].to_string(), highlights, part == 0, 0.)
        }
    };

    cell.when(changed, |cell| cell.bg(line))
        .when(numbered, |cell| {
            cell.child(
                div()
                    .flex_none()
                    .w(px(gutter_width()))
                    .pr(px(8.))
                    .text_right()
                    .text_color(theme.secondary)
                    .cursor_pointer()
                    .when(number, |gutter| gutter.child(side.line_number.to_string())),
            )
        })
        // The code alone moves with a horizontal scroll; its number stays.
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(
                    div()
                        .relative()
                        .left(px(-shift))
                        .whitespace_nowrap()
                        .text_color(if changed {
                            theme.changed_text
                        } else {
                            theme.foreground
                        })
                        .child(StyledText::new(text).with_highlights(highlights)),
                )
                // A line running on past the edge says so there.
                .when(cropped, |code| {
                    code.child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .h_full()
                            .bg(theme.background)
                            .child(
                                div()
                                    .h_full()
                                    .px(px(3.))
                                    .when(changed, |mark| mark.bg(line))
                                    .text_color(theme.secondary)
                                    .child("›"),
                            ),
                    )
                }),
        )
        .into_any_element()
}

/// The binary file card's room inside its border, above and below the
/// text, and between it and the rows around it.
pub const BINARY_CARD_PAD: f32 = 10.;
pub const BINARY_CARD_MARGIN: f32 = 10.;
/// A line of the card's text, as tall for its size.
pub const BINARY_CARD_LINE: f32 = 1.3;

/// How many rows a binary file's card takes in the all-files view, room
/// around it included: as many as its two lines need at the code size.
pub fn binary_rows() -> usize {
    let text = 2. * BINARY_CARD_LINE * crate::preferences::code_size() + 4.;
    let card = text + 2. * BINARY_CARD_PAD + 2.;
    ((card + 2. * BINARY_CARD_MARGIN) / row_height())
        .ceil()
        .max(2.) as usize
}

/// A size as Finder shows it: `512 bytes`, `1.2 KB`, `4.6 MB`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return match bytes {
            1 => "1 byte".to_string(),
            n => format!("{n} bytes"),
        };
    }
    let mut size = bytes as f64 / 1000.;
    let mut unit = 0;
    while size >= 999.95 && unit + 1 < UNITS.len() {
        size /= 1000.;
        unit += 1;
    }
    match size < 10. {
        true => format!("{size:.1} {}", UNITS[unit]),
        false => format!("{size:.0} {}", UNITS[unit]),
    }
}

/// What a binary file's change reads as: what happened to it, its size
/// or sizes, and for one changed, how much it grew, `true`, or shrank.
pub fn binary_summary(
    sizes: wtf_core::BinarySizes,
) -> (&'static str, String, Option<(String, bool)>) {
    match (sizes.old, sizes.new) {
        (None, Some(new)) => ("added", human_size(new), None),
        (Some(old), None) => ("deleted", format!("was {}", human_size(old)), None),
        (Some(old), Some(new)) if old == new => (
            "changed",
            format!("{}, the same size", human_size(new)),
            None,
        ),
        (Some(old), Some(new)) => {
            let grew = new > old;
            let by = human_size(new.abs_diff(old));
            let sign = if grew { "+" } else { "−" };
            let delta = match old {
                0 => format!("{sign}{by}"),
                _ => {
                    let percent = (new as f64 - old as f64) / old as f64 * 100.;
                    format!("{sign}{by} ({sign}{:.0}%)", percent.abs())
                }
            };
            let sizes = format!("{} → {}", human_size(old), human_size(new));
            ("changed", sizes, Some((delta, grew)))
        }
        (None, None) => ("changed", String::new(), None),
    }
}

/// A side of a diff as the file read: its lines, by their numbers, old on
/// the left, new on the right.
pub fn side_text(diff: &FileDiff, left: bool) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for row in &diff.rows {
        let side = match left {
            true => row.left.as_ref(),
            false => row.right.as_ref(),
        };
        if let Some(side) = side.filter(|side| side.line_number > 0) {
            let k = side.line_number as usize;
            if lines.len() < k {
                lines.resize(k, "");
            }
            lines[k - 1] = &side.text;
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use wtf_core::{DiffSide, TextRange};

    use super::*;

    fn line(changed: bool) -> DiffRow {
        let side = DiffSide {
            line_number: 1,
            text: String::new(),
            changes: if changed {
                vec![TextRange { start: 0, end: 1 }]
            } else {
                Vec::new()
            },
        };
        DiffRow {
            left: Some(side.clone()),
            right: Some(side),
        }
    }

    #[test]
    fn keeps_context_around_changes_and_marks_gaps() {
        let mut rows: Vec<DiffRow> = (0..20).map(|_| line(false)).collect();
        rows[10] = line(true);
        assert_eq!(
            hunks(&rows, 2),
            vec![None, Some(8), Some(9), Some(10), Some(11), Some(12)]
        );

        rows[0] = line(true);
        assert_eq!(hunks(&rows, 2)[..4], [Some(0), Some(1), Some(2), None]);
    }

    #[test]
    fn a_row_wraps_as_its_longer_side_needs() {
        let side = |text: &str| {
            Some(DiffSide {
                line_number: 1,
                text: text.to_string(),
                changes: Vec::new(),
            })
        };
        let row = DiffRow {
            left: side("abc"),
            right: side("абвгдеж"),
        };
        assert_eq!(parts(&row, 3), 3, "by characters, not bytes");
        // Words stay whole; one longer than a line is cut.
        assert_eq!(wrap_starts("let total = sum", 10), [0, 10]);
        assert_eq!(wrap_starts("abcdefghij klm", 4), [0, 4, 8, 11]);
        // Indentation alone does not make a line.
        assert_eq!(wrap_starts("    abcdefgh", 6), [0, 6]);
        assert_eq!(parts(&row, 10), 1);
        let empty = DiffRow {
            left: None,
            right: side(""),
        };
        assert_eq!(parts(&empty, 3), 1);
        // Only changed lines count: `row` is unchanged, `empty` has none.
        assert_eq!(widest_changed(&[row, empty]), 0);
    }

    #[test]
    fn rows_revealed_by_hand_narrow_the_gaps() {
        let mut rows: Vec<DiffRow> = (0..30).map(|_| line(false)).collect();
        rows[10] = line(true);
        rows[25] = line(true);
        let gaps = |revealed: &[std::ops::Range<usize>]| -> Vec<(usize, usize)> {
            shown_rows(&rows, 2, revealed)
                .into_iter()
                .filter_map(|shown| match shown {
                    Shown::Gap(start, end) => Some((start, end)),
                    Shown::Row(_) => None,
                })
                .collect()
        };
        assert_eq!(gaps(&[]), [(0, 8), (13, 23), (28, 30)]);
        assert_eq!(gaps(&[13..18, 5..8, 28..40]), [(0, 5), (18, 23)]);
        assert_eq!(
            gaps(&[13..23_usize; 1]),
            [(0, 8), (28, 30)],
            "a gap shown whole joins its hunks"
        );
    }

    #[test]
    fn binary_files_read_by_their_sizes() {
        assert_eq!(human_size(1), "1 byte");
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1_234), "1.2 KB");
        assert_eq!(human_size(84_000), "84 KB");
        assert_eq!(human_size(4_600_000), "4.6 MB");
        assert_eq!(human_size(999_990), "1.0 MB");
        let sizes = |old, new| binary_summary(wtf_core::BinarySizes { old, new });
        assert_eq!(
            sizes(None, Some(4_600_000)),
            ("added", "4.6 MB".into(), None)
        );
        assert_eq!(
            sizes(Some(2_000), None),
            ("deleted", "was 2.0 KB".into(), None)
        );
        assert_eq!(
            sizes(Some(1_200_000), Some(1_284_000)),
            (
                "changed",
                "1.2 MB → 1.3 MB".into(),
                Some(("+84 KB (+7%)".into(), true))
            )
        );
        assert_eq!(
            sizes(Some(2_000), Some(1_000)).2,
            Some(("−1.0 KB (−50%)".into(), false))
        );
        assert_eq!(sizes(Some(5), Some(5)).1, "5 bytes, the same size");
    }

    #[test]
    fn unchanged_file_shows_nothing() {
        let rows: Vec<DiffRow> = (0..5).map(|_| line(false)).collect();
        assert!(hunks(&rows, 3).is_empty());
    }

    #[test]
    fn colors_for_other_text_never_cut_a_character() {
        let side = DiffSide {
            line_number: 1,
            text: "a — b".to_string(),
            changes: vec![TextRange { start: 0, end: 1 }],
        };
        let red = gpui::hsla(0., 1., 0.5, 1.);
        // Made for a line where the dash was a plain `-`.
        let code: Spans = vec![(0..3, red), (3..5, red)];
        let theme = Theme::for_appearance(gpui::WindowAppearance::Light);
        for (range, _) in highlights(&side, Some(&code), &theme, red) {
            assert!(side.text.is_char_boundary(range.start));
            assert!(side.text.is_char_boundary(range.end));
        }
    }
}
