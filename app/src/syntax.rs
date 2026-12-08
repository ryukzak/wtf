//! Code colors for diffs, by Sublime Text's grammars and themes through
//! syntect: each side of a file is read top to bottom, so strings and
//! comments over several lines keep their color.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use gpui::{HighlightStyle, Hsla};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::SyntaxSet;
use wtf_core::{DiffSide, FileDiff};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEMES: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

/// How light code colors are at least on a dark background.
const MIN_DARK_LIGHTNESS: f32 = 0.68;

/// A line's text runs and their colors.
pub type Spans = Vec<(Range<usize>, Hsla)>;

/// Colors for both sides of a file's diff, by line number.
#[derive(Default)]
pub struct Colors {
    pub left: HashMap<u32, Spans>,
    pub right: HashMap<u32, Spans>,
}

impl Colors {
    pub fn left(&self, side: Option<&DiffSide>) -> Option<&Spans> {
        self.left.get(&side?.line_number)
    }

    pub fn right(&self, side: Option<&DiffSide>) -> Option<&Spans> {
        self.right.get(&side?.line_number)
    }
}

fn theme(dark: bool) -> &'static Theme {
    // Eighties has the brightest colors of the dark themes syntect ships.
    let name = if dark {
        "base16-eighties.dark"
    } else {
        "InspiredGitHub"
    };
    &THEMES.themes[name]
}

/// A grammar's color as drawn. On a dark background, over a diff's red and
/// green lines, dim colors such as comments' are lifted so they still read.
fn hsla(color: syntect::highlighting::Color, dark: bool) -> Hsla {
    let rgba = u32::from_be_bytes([color.r, color.g, color.b, color.a]);
    let mut color: Hsla = gpui::rgba(rgba).into();
    if dark {
        color.l = color.l.max(MIN_DARK_LIGHTNESS);
    }
    color
}

/// Colors a file's diff, or nothing for a file no grammar knows.
pub fn colors(path: &str, diff: &FileDiff, dark: bool) -> Colors {
    // By extension, then by whole name, such as `Makefile`, then by a first
    // line such as a shebang.
    let first_line = diff
        .rows
        .iter()
        .find_map(|row| row.right.as_ref().or(row.left.as_ref()))
        .filter(|side| side.line_number == 1)
        .map_or("", |side| side.text.as_str());
    let Some(syntax) = syntax_for(path, first_line) else {
        return Colors::default();
    };
    let side = |pick: fn(&wtf_core::DiffRow) -> Option<&DiffSide>| {
        let mut lines = HighlightLines::new(syntax, theme(dark));
        let mut spans = HashMap::new();
        for side in diff.rows.iter().filter_map(pick) {
            let line = format!("{}\n", side.text);
            let Ok(styled) = lines.highlight_line(&line, &SYNTAXES) else {
                break;
            };
            let mut at = 0;
            let mut runs = Spans::new();
            for (style, text) in styled {
                let end = (at + text.len()).min(side.text.len());
                if at < end {
                    runs.push((at..end, hsla(style.foreground, dark)));
                }
                at += text.len();
            }
            spans.insert(side.line_number, runs);
        }
        spans
    };
    Colors {
        left: side(|row| row.left.as_ref()),
        right: side(|row| row.right.as_ref()),
    }
}

/// The grammar for a file, by its extension, its whole name such as
/// `Makefile`, or its first line such as a shebang.
fn syntax_for(path: &str, first_line: &str) -> Option<&'static syntect::parsing::SyntaxReference> {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    // Grammars syntect lacks, read as the nearest it has: TypeScript as
    // JavaScript.
    let near = match extension {
        "ts" | "tsx" | "mts" | "cts" => "js",
        _ => extension,
    };
    SYNTAXES
        .find_syntax_by_extension(extension)
        .or_else(|| SYNTAXES.find_syntax_by_extension(name))
        .or_else(|| SYNTAXES.find_syntax_by_extension(near))
        .or_else(|| SYNTAXES.find_syntax_by_first_line(first_line))
}

/// Colors for a whole text, as a file at `path`, by byte ranges of it;
/// none for a file no grammar knows.
pub fn text_colors(path: &str, text: &str, dark: bool) -> Spans {
    let first = text.lines().next().unwrap_or_default();
    let Some(syntax) = syntax_for(path, first) else {
        return Spans::new();
    };
    let mut lines = HighlightLines::new(syntax, theme(dark));
    let mut spans = Spans::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        // The grammars expect each line to end with its line break.
        let owned;
        let shown = match line.ends_with('\n') {
            true => line,
            false => {
                owned = format!("{line}\n");
                &owned
            }
        };
        let Ok(styled) = lines.highlight_line(shown, &SYNTAXES) else {
            break;
        };
        let mut offset = at;
        for (style, run) in styled {
            let end = (offset + run.len()).min(at + line.trim_end_matches('\n').len());
            if offset < end {
                spans.push((offset..end, hsla(style.foreground, dark)));
            }
            offset += run.len();
        }
        at += line.len();
    }
    spans
}

/// The colors of `spans`, in order as [`text_colors`] makes them, that lie
/// within `line`, as highlights of its text: from its start. Found by a
/// binary search, as a text's every line looks up its own.
pub fn line_highlights(spans: &Spans, line: Range<usize>) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = spans.partition_point(|(range, _)| range.start < line.start);
    spans[first..]
        .iter()
        .take_while(|(range, _)| range.start < line.end)
        .filter(|(range, _)| range.end <= line.end)
        .map(|(range, color)| {
            let style = HighlightStyle {
                color: Some(*color),
                ..Default::default()
            };
            (range.start - line.start..range.end - line.start, style)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wtf_core::DiffRow;

    #[test]
    fn colors_a_whole_text_by_its_bytes() {
        let text = "fn main() {\n    let s = \"hi\";\n}";
        let spans = text_colors("a.rs", text, false);
        // Every run lies inside the text, on one line.
        assert!(
            spans
                .iter()
                .all(|(r, _)| r.end <= text.len() && !text[r.clone()].contains('\n'))
        );
        let string = text.find("\"hi\"").unwrap();
        assert!(spans.iter().any(|(r, _)| r.contains(&string)));
        assert!(text_colors("notes.unknownext", text, false).is_empty());
        // Each line finds its own runs, from its start.
        let second = text.find("    let").unwrap()..text.find("\n}").unwrap();
        let runs = line_highlights(&spans, second.clone());
        assert!(!runs.is_empty());
        let in_line: Vec<_> = spans
            .iter()
            .filter(|(r, _)| r.start >= second.start && r.end <= second.end)
            .map(|(r, _)| r.start - second.start..r.end - second.start)
            .collect();
        assert_eq!(
            runs.into_iter().map(|(r, _)| r).collect::<Vec<_>>(),
            in_line
        );
        // TypeScript reads as JavaScript.
        assert!(!text_colors("a.ts", "const s = \"hi\";", false).is_empty());
    }

    #[test]
    fn colors_known_code_and_skips_the_rest() {
        let side = |n: u32, text: &str| DiffSide {
            line_number: n,
            text: text.to_string(),
            changes: Vec::new(),
        };
        let diff = FileDiff::new(
            String::new(),
            vec![
                DiffRow {
                    left: Some(side(1, "fn main() {")),
                    right: Some(side(1, "fn main() {")),
                },
                DiffRow {
                    left: None,
                    right: Some(side(2, "    let s = \"hi\";")),
                },
            ],
        );
        let colors = colors("src/main.rs", &diff, false);
        let line = &colors.right[&2];
        assert_eq!(line.last().map(|run| run.0.end), Some(17));
        assert!(
            line.iter()
                .map(|run| run.1)
                .collect::<Vec<_>>()
                .windows(2)
                .any(|w| w[0] != w[1])
        );
        assert!(!colors.left.contains_key(&2));
        assert!(
            super::colors("notes.unknown-ext", &diff, false)
                .right
                .is_empty()
        );
    }
}
