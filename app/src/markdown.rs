//! Markdown shown as GitHub shows a file: headings, paragraphs, lists,
//! quotes, code, tables. In a diff, the blocks it changed are marked as
//! GitHub's rich diff marks them: green where added or changed, and what
//! they replaced or removed in red.

use std::collections::HashSet;
use std::ops::Range;

use gpui::{
    AnyElement, Div, FontStyle, FontWeight, Hsla, StrikethroughStyle, StyledText, TextRun, div,
    prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use wtf_core::FileDiff;

use crate::diff_view::Shown;
use crate::preferences;
use crate::theme::Theme;

/// Whether `path` is a Markdown file, which can show as a preview.
pub fn is_markdown(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    [".md", ".markdown", ".mdx", ".mdown", ".mkd"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// A run of text with one style.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: bool,
    pub strike: bool,
    /// An image, by its alt text.
    pub image: bool,
    /// Whether a diff changed these very words, in a block changed in part.
    pub change: Change,
}

/// How a block of a diff's preview changed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Change {
    #[default]
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Heading(u8, Vec<Span>),
    Paragraph(Vec<Span>),
    Code {
        language: String,
        text: String,
    },
    Quote(Vec<Block>),
    /// Its first number when ordered, and its items.
    List {
        start: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        head: Vec<Vec<Span>>,
        rows: Vec<Row>,
    },
    Rule,
    Html(String),
}

/// A table's row: its cells, its source line, and how a diff changed it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub cells: Vec<Vec<Span>>,
    pub line: usize,
    pub change: Change,
}

/// A list item: its task box, checked or not, when it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// A block, with the source lines it came from, 0-based.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub lines: Range<usize>,
    pub change: Change,
}

/// What is being read: the document, a quote, a list or an item, each
/// from where it started.
enum Open {
    Root,
    Quote(usize),
    List(Option<u64>, Vec<Item>, usize),
    Item(Option<bool>),
}

/// A table being read: its header, its rows, the row being read and its
/// line, and where it started.
type Table = (Vec<Vec<Span>>, Vec<Row>, Vec<Vec<Span>>, usize, usize);

fn push(open: &mut [(Open, Vec<Block>)], block: Block) {
    if let Some((_, blocks)) = open.last_mut() {
        blocks.push(block);
    }
}

fn block(kind: Kind, lines: Range<usize>) -> Block {
    Block {
        kind,
        lines,
        change: Change::Same,
    }
}

/// Reads `text` into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |offset: usize| {
        starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    };
    let lines = |range: Range<usize>| {
        let end = range.end.max(range.start + 1);
        line_of(range.start)..line_of(end - 1) + 1
    };
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    // Open containers, each with the blocks read inside it.
    let mut open: Vec<(Open, Vec<Block>)> = vec![(Open::Root, Vec::new())];
    // Text being read for a paragraph, heading or cell, and its style.
    let mut spans: Vec<Span> = Vec::new();
    let mut style = Span::default();
    let mut started: Vec<usize> = Vec::new();
    // Text straight inside an item, as a tight list has it: a paragraph
    // without its tag, from where it started.
    let mut loose: Option<usize> = None;
    let mut code: Option<(String, String, usize)> = None;
    let mut html: Option<(String, usize)> = None;
    let mut table: Option<Table> = None;
    // Text read loose in an item ends as a paragraph.
    let end_loose = |open: &mut Vec<(Open, Vec<Block>)>,
                     spans: &mut Vec<Span>,
                     loose: &mut Option<usize>,
                     at: usize| {
        if let Some(from) = loose.take() {
            let read = std::mem::take(spans);
            if !read.is_empty() {
                // Without the indent of a list right under it, on that
                // one's line.
                let end = from + text[from..at.max(from)].trim_end().len();
                push(
                    open,
                    block(Kind::Paragraph(read), lines(from..end.max(from + 1))),
                );
            }
        }
    };

    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        let span = |text: &str, style: &Span| Span {
            text: text.to_string(),
            ..style.clone()
        };
        match event {
            Event::Start(tag) => {
                let inline = matches!(
                    tag,
                    Tag::Emphasis
                        | Tag::Strong
                        | Tag::Strikethrough
                        | Tag::Link { .. }
                        | Tag::Image { .. }
                );
                if !inline {
                    end_loose(&mut open, &mut spans, &mut loose, range.start);
                }
                match tag {
                    Tag::Paragraph | Tag::Heading { .. } | Tag::TableCell => {
                        spans.clear();
                        style = Span::default();
                        started.push(range.start);
                    }
                    Tag::BlockQuote(_) => open.push((Open::Quote(range.start), Vec::new())),
                    Tag::List(start) => {
                        open.push((Open::List(start, Vec::new(), range.start), Vec::new()))
                    }
                    Tag::Item => open.push((Open::Item(None), Vec::new())),
                    Tag::CodeBlock(kind) => {
                        let language = match kind {
                            CodeBlockKind::Fenced(language) => {
                                language.split_whitespace().next().unwrap_or("").to_string()
                            }
                            CodeBlockKind::Indented => String::new(),
                        };
                        code = Some((language, String::new(), range.start));
                    }
                    Tag::MetadataBlock(_) => {
                        code = Some(("yaml".into(), String::new(), range.start))
                    }
                    Tag::HtmlBlock => html = Some((String::new(), range.start)),
                    Tag::Table(_) => {
                        table = Some((Vec::new(), Vec::new(), Vec::new(), 0, range.start))
                    }
                    Tag::TableHead | Tag::TableRow => {
                        if let Some((_, _, row, line, _)) = &mut table {
                            row.clear();
                            *line = line_of(range.start);
                        }
                    }
                    Tag::Emphasis => style.italic = true,
                    Tag::Strong => style.bold = true,
                    Tag::Strikethrough => style.strike = true,
                    Tag::Link { .. } => style.link = true,
                    Tag::Image { .. } => {
                        style.image = true;
                        spans.push(span("▣ ", &style));
                    }
                    _ => {}
                }
            }
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    let from = started.pop().unwrap_or(range.start);
                    let text = std::mem::take(&mut spans);
                    push(
                        &mut open,
                        block(Kind::Paragraph(text), lines(from..range.end)),
                    );
                }
                TagEnd::Heading(level) => {
                    let from = started.pop().unwrap_or(range.start);
                    let text = std::mem::take(&mut spans);
                    push(
                        &mut open,
                        block(Kind::Heading(level as u8, text), lines(from..range.end)),
                    );
                }
                TagEnd::TableCell => {
                    started.pop();
                    let cell = std::mem::take(&mut spans);
                    if let Some((_, _, row, _, _)) = &mut table {
                        row.push(cell);
                    }
                }
                TagEnd::TableHead => {
                    if let Some((head, _, row, _, _)) = &mut table {
                        *head = std::mem::take(row);
                    }
                }
                TagEnd::TableRow => {
                    if let Some((_, rows, row, line, _)) = &mut table {
                        rows.push(Row {
                            cells: std::mem::take(row),
                            line: *line,
                            change: Change::Same,
                        });
                    }
                }
                TagEnd::Table => {
                    if let Some((head, rows, _, _, from)) = table.take() {
                        push(
                            &mut open,
                            block(Kind::Table { head, rows }, lines(from..range.end)),
                        );
                    }
                }
                TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                    if let Some((language, text, from)) = code.take() {
                        let text = text.trim_end_matches('\n').to_string();
                        push(
                            &mut open,
                            block(Kind::Code { language, text }, lines(from..range.end)),
                        );
                    }
                }
                TagEnd::HtmlBlock => {
                    if let Some((text, from)) = html.take() {
                        let text = text.trim_end().to_string();
                        push(&mut open, block(Kind::Html(text), lines(from..range.end)));
                    }
                }
                TagEnd::Item => {
                    end_loose(&mut open, &mut spans, &mut loose, range.end);
                    if let Some((Open::Item(task), blocks)) = open.pop()
                        && let Some((Open::List(_, items, _), _)) = open.last_mut()
                    {
                        items.push(Item { task, blocks });
                    }
                }
                TagEnd::List(_) => {
                    if let Some((Open::List(start, items, from), _)) = open.pop() {
                        push(
                            &mut open,
                            block(Kind::List { start, items }, lines(from..range.end)),
                        );
                    }
                }
                TagEnd::BlockQuote(_) => {
                    end_loose(&mut open, &mut spans, &mut loose, range.end);
                    if let Some((Open::Quote(from), blocks)) = open.pop() {
                        push(
                            &mut open,
                            block(Kind::Quote(blocks), lines(from..range.end)),
                        );
                    }
                }
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strong => style.bold = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => style.link = false,
                TagEnd::Image => style.image = false,
                _ => {}
            },
            Event::Text(text) => match (&mut code, &mut html) {
                (Some((_, code, _)), _) => code.push_str(&text),
                (_, Some((html, _))) => html.push_str(&text),
                _ => {
                    // Text straight in an item starts a paragraph of it.
                    if started.is_empty() && loose.is_none() {
                        loose = Some(range.start);
                    }
                    spans.push(span(&text, &style));
                }
            },
            Event::Code(text) => {
                if started.is_empty() && loose.is_none() {
                    loose = Some(range.start);
                }
                spans.push(Span {
                    text: text.to_string(),
                    code: true,
                    ..style.clone()
                });
            }
            Event::Html(text) => match &mut html {
                Some((html, _)) => html.push_str(&text),
                None => spans.push(span(&text, &style)),
            },
            Event::InlineHtml(text) => spans.push(span(&text, &style)),
            Event::SoftBreak => spans.push(span(" ", &style)),
            Event::HardBreak => spans.push(span("\n", &style)),
            Event::Rule => {
                end_loose(&mut open, &mut spans, &mut loose, range.start);
                push(&mut open, block(Kind::Rule, lines(range)));
            }
            Event::TaskListMarker(checked) => {
                if let Some((Open::Item(task), _)) = open.last_mut() {
                    *task = Some(checked);
                }
            }
            _ => {}
        }
    }
    end_loose(&mut open, &mut spans, &mut loose, text.len());
    open.into_iter()
        .next()
        .map(|(_, blocks)| blocks)
        .unwrap_or_default()
}

/// Marks the blocks touching `changed` lines: the innermost ones, so a
/// list marks its items and a quote what it quotes.
fn mark(blocks: &mut [Block], changed: &HashSet<usize>, change: Change) {
    for block in blocks {
        if !block.lines.clone().any(|line| changed.contains(&line)) {
            continue;
        }
        match &mut block.kind {
            Kind::Quote(inner) => mark(inner, changed, change),
            Kind::List { items, .. } => {
                for item in items {
                    mark(&mut item.blocks, changed, change);
                }
            }
            // A table marks its rows; a header changed, all of it.
            Kind::Table { rows, .. } if !header_changed(&block.lines, changed) => {
                for row in rows.iter_mut().filter(|row| changed.contains(&row.line)) {
                    row.change = change;
                }
            }
            _ => block.change = change,
        }
    }
}

/// Text to compare word by word: a paragraph or heading, or a table row's
/// cells, with its source lines.
struct Leaf<'a> {
    lines: Range<usize>,
    texts: Vec<&'a mut Vec<Span>>,
}

fn leaves<'a>(blocks: &'a mut [Block], out: &mut Vec<Leaf<'a>>) {
    for block in blocks {
        match &mut block.kind {
            Kind::Heading(_, spans) | Kind::Paragraph(spans) => out.push(Leaf {
                lines: block.lines.clone(),
                texts: vec![spans],
            }),
            Kind::Quote(inner) => leaves(inner, out),
            Kind::List { items, .. } => {
                for item in items {
                    leaves(&mut item.blocks, out);
                }
            }
            Kind::Table { rows, .. } => out.extend(rows.iter_mut().map(|row| Leaf {
                lines: row.line..row.line + 1,
                texts: row.cells.iter_mut().collect(),
            })),
            Kind::Code { .. } | Kind::Rule | Kind::Html(_) => {}
        }
    }
}

/// How many pairs of texts one change's are compared in, at most, to find
/// which became which.
const MOST_PAIRS: usize = 400;

/// Marks the words changed in the texts changed in part: each old one is
/// compared with the new one it became. One with most of it changed has
/// none marked, as its whole block is. Returns the lines of each old text
/// and of the new one it became.
fn mark_words(
    old: &mut [Block],
    new: &mut [Block],
    diff: &FileDiff,
) -> Vec<(Range<usize>, Range<usize>)> {
    let (mut olds, mut news) = (Vec::new(), Vec::new());
    leaves(old, &mut olds);
    leaves(new, &mut news);
    let holding = |leaves: &[Leaf], side: &Option<wtf_core::DiffSide>| {
        let side = side.as_ref().filter(|side| !side.text.trim().is_empty())?;
        let line = (side.line_number as usize).checked_sub(1)?;
        leaves.iter().position(|leaf| leaf.lines.contains(&line))
    };
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let (mut old_paired, mut new_paired) = (HashSet::new(), HashSet::new());
    // A line kept is in the same text on both sides.
    for row in diff.rows.iter().filter(|row| kept_line(row).is_some()) {
        if let (Some(o), Some(n)) = (holding(&olds, &row.left), holding(&news, &row.right))
            && !old_paired.contains(&o)
            && !new_paired.contains(&n)
        {
            old_paired.insert(o);
            new_paired.insert(n);
            pairs.push((o, n));
        }
    }
    // Of the others, those of one change that are the most alike.
    for rows in diff.rows.split(|row| kept_line(row).is_some()) {
        let texts = |leaves: &[Leaf], left: bool, paired: &HashSet<usize>| {
            let mut found: Vec<usize> = rows
                .iter()
                .filter_map(|row| holding(leaves, if left { &row.left } else { &row.right }))
                .filter(|k| !paired.contains(k))
                .collect();
            found.dedup();
            found
        };
        let was = texts(&olds, true, &old_paired);
        let is = texts(&news, false, &new_paired);
        if was.len() * is.len() > MOST_PAIRS {
            continue;
        }
        let mut alike: Vec<(f32, usize, usize)> = was
            .iter()
            .flat_map(|&o| is.iter().map(move |&n| (o, n)))
            .map(|(o, n)| (likeness(&olds[o], &news[n]), o, n))
            .filter(|&(likeness, ..)| likeness > 1. / 3.)
            .collect();
        alike.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, o, n) in alike {
            if !old_paired.contains(&o) && !new_paired.contains(&n) {
                old_paired.insert(o);
                new_paired.insert(n);
                pairs.push((o, n));
            }
        }
    }
    let became = pairs
        .iter()
        .map(|&(o, n)| (olds[o].lines.clone(), news[n].lines.clone()))
        .collect();
    for (o, n) in pairs {
        let (olds, news) = (&mut olds[o].texts, &mut news[n].texts);
        if olds.len() != news.len() {
            continue;
        }
        let cells = olds.len() > 1;
        for (old, new) in olds.iter_mut().zip(news) {
            let (was, is) = (words(old), words(new));
            let (removed, added) = wtf_core::word_changes(&was, &is);
            // One cell of a row changed whole is still a part of the row.
            let whole = |changes: &[wtf_core::TextRange], len: usize| {
                !cells && changes.iter().any(|c| c.start == 0 && c.end >= len)
            };
            if !whole(&removed, was.len()) {
                mark_spans(old, &removed, Change::Removed);
            }
            if !whole(&added, is.len()) {
                mark_spans(new, &added, Change::Added);
            }
        }
    }
    became
}

/// The old and new line a diff's row keeps as it was, 0-based. A blank one
/// tells nothing: it is between blocks, and like any other.
fn kept_line(row: &wtf_core::DiffRow) -> Option<(usize, usize)> {
    let (left, right) = (row.left.as_ref()?, row.right.as_ref()?);
    let kept = left.changes.is_empty() && right.changes.is_empty();
    let line = |side: &wtf_core::DiffSide| (side.line_number as usize).checked_sub(1);
    (kept && !left.text.trim().is_empty() && !right.text.trim().is_empty())
        .then(|| Some((line(left)?, line(right)?)))
        .flatten()
}

/// The text of `spans`, without their styles.
fn words(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// How much of the longer of two texts the other has too, from 0 to 1.
fn likeness(old: &Leaf, new: &Leaf) -> f32 {
    let text = |leaf: &Leaf| -> String {
        let texts: Vec<String> = leaf.texts.iter().map(|spans| words(spans)).collect();
        texts.join(" ")
    };
    let (old, new) = (text(old), text(new));
    let (removed, added) = wtf_core::word_changes(&old, &new);
    let left = |text: &str, changes: &[wtf_core::TextRange]| {
        text.len() - changes.iter().map(|c| c.end - c.start).sum::<usize>()
    };
    let most = old.len().max(new.len()).max(1);
    left(&old, &removed).min(left(&new, &added)) as f32 / most as f32
}

/// Cuts `spans` where `changes` begin and end, and marks those inside them.
fn mark_spans(spans: &mut Vec<Span>, changes: &[wtf_core::TextRange], change: Change) {
    let mut at = 0;
    let mut out = Vec::with_capacity(spans.len());
    for span in std::mem::take(spans) {
        let range = at..at + span.text.len();
        at = range.end;
        let mut cuts: Vec<usize> = changes
            .iter()
            .flat_map(|c| [c.start, c.end])
            .filter(|cut| range.start < *cut && *cut < range.end)
            .collect();
        cuts.push(range.end);
        let mut from = range.start;
        for to in cuts {
            let inside = changes.iter().any(|c| c.start <= from && from < c.end);
            out.push(Span {
                text: span.text[from - range.start..to - range.start].to_string(),
                change: if inside { change } else { Change::Same },
                ..span.clone()
            });
            from = to;
        }
    }
    *spans = out;
}

/// Whether a table's header or the line under it is among `changed`.
fn header_changed(lines: &Range<usize>, changed: &HashSet<usize>) -> bool {
    changed.contains(&lines.start) || changed.contains(&(lines.start + 1))
}

/// A file as it reads, with the blocks holding `changed` lines, 1-based,
/// marked; none when every line is, as in a file just added.
pub fn file_doc(text: &str, changed: &dyn Fn(u32) -> bool) -> Vec<Block> {
    let mut blocks = parse(text);
    let count = text.lines().count();
    let changed: HashSet<usize> = (0..count).filter(|&n| changed(n as u32 + 1)).collect();
    if changed.len() < count {
        mark(&mut blocks, &changed, Change::Added);
    }
    blocks
}

/// A diff as its new side reads, the blocks it changed marked, and before
/// them, the old side's blocks it removed or replaced. A file added or
/// deleted shows plain.
fn diff_doc(diff: &FileDiff) -> Vec<Block> {
    let side_text = |left: bool| crate::diff_view::side_text(diff, left);
    let has_old = diff.rows.iter().any(|row| row.left.is_some());
    let has_new = diff.rows.iter().any(|row| row.right.is_some());
    if !has_old || !has_new {
        return parse(&side_text(!has_new));
    }
    let (added, removed) = changed_lines(diff);
    // Where each old line falls in the new side: after the new lines seen
    // before it.
    let mut place: Vec<(usize, usize)> = Vec::new();
    let mut new_line = 0;
    for row in &diff.rows {
        if let Some(left) = &row.left {
            place.push((left.line_number as usize - 1, new_line));
        }
        if let Some(right) = &row.right {
            new_line = right.line_number as usize;
        }
    }
    let (mut old, mut blocks) = (parse(&side_text(true)), parse(&side_text(false)));
    mark_words(&mut old, &mut blocks, diff);
    mark(&mut blocks, &added, Change::Added);
    let (mut gone, mut gone_rows) = (Vec::new(), Vec::new());
    collect_removed(&old, &removed, &place, &mut gone, &mut gone_rows);
    // A table's rows removed go back into the table where they were, if
    // it is still there; else the old table shows with them.
    for (at, row, old) in gone_rows {
        let table = blocks.iter_mut().find_map(|block| match &mut block.kind {
            Kind::Table { rows, .. } if (block.lines.start + 2..=block.lines.end).contains(&at) => {
                Some(rows)
            }
            _ => None,
        });
        match table {
            Some(rows) => {
                let k = rows.partition_point(|row| row.line < at);
                rows.insert(k, Row { line: at, ..row });
            }
            None => gone.push((at, old)),
        }
    }
    gone.sort_by_key(|(at, _)| *at);
    gone.dedup_by(|a, b| a.1 == b.1);
    // Each old block goes before the first new block from where it was on.
    let mut out = Vec::with_capacity(blocks.len() + gone.len());
    let mut gone = gone.into_iter().peekable();
    for block in blocks {
        while let Some((_, old)) = gone.next_if(|(at, _)| *at <= block.lines.start) {
            out.push(old);
        }
        out.push(block);
    }
    out.extend(gone.map(|(_, old)| old));
    out
}

/// The lines a diff added on its new side and removed from its old one,
/// 0-based, those changed in part among them.
fn changed_lines(diff: &FileDiff) -> (HashSet<usize>, HashSet<usize>) {
    let changed = |side: Option<&wtf_core::DiffSide>, whole: bool| {
        side.filter(|side| whole || !side.changes.is_empty())
            .and_then(|side| (side.line_number as usize).checked_sub(1))
    };
    let (mut added, mut removed) = (HashSet::new(), HashSet::new());
    for row in &diff.rows {
        let both = row.left.is_some() && row.right.is_some();
        added.extend(changed(row.right.as_ref(), !both));
        removed.extend(changed(row.left.as_ref(), !both));
    }
    (added, removed)
}

/// A block of a page in two columns; a list comes an item at a time, for
/// each to stand beside its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub block: Block,
    /// A list's item after its first: it sits closer to the one above.
    pub follows: bool,
}

/// What stands side by side: the old page's pieces and the new one's.
pub type SplitRow = (Vec<Piece>, Vec<Piece>);

fn pieces(blocks: Vec<Block>) -> Vec<Piece> {
    let mut out = Vec::new();
    for block in blocks {
        let Kind::List { start, items } = block.kind else {
            out.push(Piece {
                block,
                follows: false,
            });
            continue;
        };
        for (k, item) in items.into_iter().enumerate() {
            let first = item.blocks.iter().map(|block| block.lines.start).min();
            let last = item.blocks.iter().map(|block| block.lines.end).max();
            let at = block.lines.start;
            out.push(Piece {
                block: Block {
                    lines: first.unwrap_or(at)..last.unwrap_or(at),
                    change: Change::Same,
                    kind: Kind::List {
                        start: start.map(|start| start + k as u64),
                        items: vec![item],
                    },
                },
                follows: k > 0,
            });
        }
    }
    out
}

/// A diff as its two sides read, beside each other: what it removed or
/// replaced marked on the old one, what it added or changed on the new one.
/// Blocks with lines kept, and texts beside what they became, share a row. `None` for a file added
/// or deleted, which has one side only.
fn split_doc(diff: &FileDiff) -> Option<Vec<SplitRow>> {
    if !diff.rows.iter().any(|row| row.left.is_some())
        || !diff.rows.iter().any(|row| row.right.is_some())
    {
        return None;
    }
    let (mut added, mut removed) = changed_lines(diff);
    let side = |left: bool| parse(&crate::diff_view::side_text(diff, left));
    let (mut old, mut new) = (side(true), side(false));
    let became = mark_words(&mut old, &mut new, diff);
    // A text with words only added, or only removed, is changed on both
    // sides: the other one is marked too, with no words of its own.
    for (was, is) in &became {
        let gone = was.clone().any(|line| removed.contains(&line));
        let came = is.clone().any(|line| added.contains(&line));
        if came && !gone {
            removed.insert(was.start);
        } else if gone && !came {
            added.insert(is.start);
        }
    }
    mark(&mut old, &removed, Change::Removed);
    mark(&mut new, &added, Change::Added);
    let (old, new) = (pieces(old), pieces(new));
    let holding =
        |pieces: &[Piece], line: usize| pieces.iter().position(|p| p.block.lines.contains(&line));
    // Lines kept, and texts that became others, in order; one moved past
    // another stays where it is.
    let mut paired: Vec<(usize, usize)> = diff.rows.iter().filter_map(kept_line).collect();
    paired.extend(became.iter().map(|(was, is)| (was.start, is.start)));
    paired.sort_unstable();
    let mut last = 0;
    paired.retain(|&(_, new)| {
        let on = new >= last;
        last = last.max(new);
        on
    });
    // Pieces with a line paired go together, and so do all those one of
    // them is paired with, as a paragraph split in two is.
    let mut groups: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for (was, is) in paired {
        let (Some(o), Some(n)) = (holding(&old, was), holding(&new, is)) else {
            continue;
        };
        match groups.last_mut() {
            Some((olds, news)) if o < olds.end || n < news.end => {
                olds.end = olds.end.max(o + 1);
                news.end = news.end.max(n + 1);
            }
            _ => groups.push((o..o + 1, n..n + 1)),
        }
    }
    groups.push((old.len()..old.len(), new.len()..new.len()));
    let (mut rows, mut o, mut n) = (Vec::new(), 0, 0);
    for (olds, news) in groups {
        // Those paired with none, between: one beside another in turn.
        for k in 0..(olds.start - o).max(news.start - n) {
            let one = |pieces: &[Piece], at: usize, end: usize| {
                pieces[at..end].get(k).cloned().into_iter().collect()
            };
            rows.push((one(&old, o, olds.start), one(&new, n, news.start)));
        }
        (o, n) = (olds.end, news.end);
        if !olds.is_empty() {
            rows.push((old[olds].to_vec(), new[news].to_vec()));
        }
    }
    Some(rows)
}

/// The old side's innermost blocks holding `removed` lines, with the new
/// line each goes before.
fn collect_removed(
    blocks: &[Block],
    removed: &HashSet<usize>,
    place: &[(usize, usize)],
    out: &mut Vec<(usize, Block)>,
    rows_out: &mut Vec<(usize, Row, Block)>,
) {
    let new_at = |old: usize| {
        place
            .iter()
            .find(|(line, _)| *line == old)
            .map_or(0, |&(_, new)| new)
    };
    for block in blocks {
        if !block.lines.clone().any(|line| removed.contains(&line)) {
            continue;
        }
        match &block.kind {
            Kind::Quote(inner) => collect_removed(inner, removed, place, out, rows_out),
            Kind::List { items, .. } => {
                for item in items {
                    collect_removed(&item.blocks, removed, place, out, rows_out);
                }
            }
            Kind::Table { head, rows } if !header_changed(&block.lines, removed) => {
                for row in rows.iter().filter(|row| removed.contains(&row.line)) {
                    let row = Row {
                        change: Change::Removed,
                        ..row.clone()
                    };
                    // Shown alone, should its table be gone.
                    let alone = Block {
                        kind: Kind::Table {
                            head: head.clone(),
                            rows: vec![row.clone()],
                        },
                        lines: block.lines.clone(),
                        change: Change::Removed,
                    };
                    rows_out.push((new_at(row.line), row, alone));
                }
            }
            _ => {
                let at = place
                    .iter()
                    .find(|(old, _)| *old == block.lines.start)
                    .map_or(0, |&(_, new)| new);
                out.push((
                    at,
                    Block {
                        change: Change::Removed,
                        ..block.clone()
                    },
                ));
            }
        }
    }
}

/// Sizes and colors of a preview, after GitHub's.
struct Style {
    size: f32,
    text: Hsla,
    muted: Hsla,
    border: Hsla,
    shade: Hsla,
    link: Hsla,
    added: Hsla,
    added_edge: Hsla,
    removed: Hsla,
    removed_edge: Hsla,
    /// Behind the very words changed.
    added_words: Hsla,
    removed_words: Hsla,
}

impl Style {
    fn new(theme: &Theme) -> Self {
        let green = theme.lanes[4];
        Self {
            size: preferences::code_size(),
            text: theme.foreground,
            muted: theme.secondary,
            border: match theme.dark {
                true => gpui::hsla(0., 0., 1., 0.14),
                false => gpui::hsla(210. / 360., 0.18, 0.84, 1.),
            },
            shade: match theme.dark {
                true => gpui::hsla(0., 0., 1., 0.05),
                false => gpui::hsla(210. / 360., 0.29, 0.97, 1.),
            },
            link: theme.accent,
            added: green.opacity(0.12),
            added_edge: green,
            removed: theme.error.opacity(0.09),
            removed_edge: theme.error,
            added_words: theme.inserted_char,
            removed_words: theme.deleted_char,
        }
    }

    /// The height of a line of text.
    fn line(&self) -> f32 {
        self.size * 1.5
    }
}

/// About how tall `blocks` draw, before they are first measured: a line
/// of text for each source line, and the space between blocks.
fn estimate(blocks: &[Block]) -> f32 {
    let size = preferences::code_size();
    blocks
        .iter()
        .map(|block| (block.lines.len() as f32 + 1.) * size * 1.5)
        .sum()
}

/// `blocks` drawn as a page.
pub fn render(blocks: &[Block], theme: &Theme) -> Div {
    let style = Style::new(theme);
    page(&style).children(
        blocks
            .iter()
            .enumerate()
            .map(|(k, block)| render_block(block, k == 0, &style)),
    )
}

/// How many unchanged rows of a page show on each side of a changed one.
const CONTEXT: usize = 2;
/// How many source lines unchanged rows take, at least, to be hidden: fewer
/// would save no more room than the bar in their place takes.
const HIDDEN_LINES: usize = 6;

/// A changed file as it reads, a row at a time: its blocks, a list's items
/// each on its own, in one column or the old ones beside the new.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// Whether it is in two columns; in one, all is on the new side.
    pub split: bool,
    pub rows: Vec<SplitRow>,
}

impl Page {
    /// A diff's page in `one` column, or in two when it has two sides.
    pub fn of_diff(diff: &FileDiff, one: bool) -> Self {
        match (!one).then(|| split_doc(diff)).flatten() {
            Some(rows) => Self { split: true, rows },
            None => Self {
                split: false,
                rows: pieces(diff_doc(diff))
                    .into_iter()
                    .map(|piece| (Vec::new(), vec![piece]))
                    .collect(),
            },
        }
    }

    /// The rows to show: those changed, some around them and those
    /// `revealed` by hand; the rest, where long, hidden. All of them when
    /// none is changed, as in a file added.
    pub fn shown(&self, revealed: &[Range<usize>]) -> Vec<Shown> {
        let count = self.rows.len();
        let mut keep = vec![false; count];
        for (k, (old, new)) in self.rows.iter().enumerate() {
            if old.iter().chain(new).any(|piece| has_change(&piece.block)) {
                keep[k.saturating_sub(CONTEXT)..(k + CONTEXT + 1).min(count)].fill(true);
            }
        }
        if !keep.contains(&true) {
            return (0..count).map(Shown::Row).collect();
        }
        for range in revealed {
            let end = range.end.min(count);
            keep[range.start.min(end)..end].fill(true);
        }
        let mut shown = Vec::new();
        let mut k = 0;
        while k < count {
            let end = (k..count).find(|&k| keep[k]).unwrap_or(count);
            if end > k && self.lines(k..end) >= HIDDEN_LINES {
                shown.push(Shown::Gap(k, end));
            } else {
                shown.extend((k..end).map(Shown::Row));
            }
            shown.extend((end < count).then_some(Shown::Row(end)));
            k = end + 1;
        }
        shown
    }

    /// How many lines of the new file rows `range` take.
    pub fn lines(&self, range: Range<usize>) -> usize {
        let lines = || {
            self.rows[range.clone()]
                .iter()
                .flat_map(|(_, new)| new)
                .map(|piece| &piece.block.lines)
        };
        let start = lines().map(|lines| lines.start).min().unwrap_or(0);
        let end = lines().map(|lines| lines.end).max().unwrap_or(0);
        end.saturating_sub(start)
    }

    /// The headings among rows `range`, to say what is hidden there: all of
    /// a few; of many, the first ones and the last, which what follows is
    /// under.
    pub fn headings(&self, range: Range<usize>) -> String {
        let mut names: Vec<String> = self.rows[range]
            .iter()
            .flat_map(|(_, new)| new)
            .filter_map(|piece| match &piece.block.kind {
                Kind::Heading(_, spans) => {
                    Some(spans.iter().map(|span| span.text.as_str()).collect())
                }
                _ => None,
            })
            .collect();
        if names.len() > 4 {
            let more = names.len() - 3;
            names.splice(2..2 + more, [format!("+{more} more")]);
        }
        names.join(" · ")
    }

    /// About how tall `shown` draws, as `estimate` has it.
    pub fn estimate(&self, shown: &[Shown]) -> f32 {
        let side = |pieces: &[Piece]| -> f32 {
            pieces
                .iter()
                .map(|piece| estimate(std::slice::from_ref(&piece.block)))
                .sum()
        };
        shown
            .iter()
            .map(|shown| match *shown {
                Shown::Row(k) => side(&self.rows[k].0).max(side(&self.rows[k].1)),
                Shown::Gap(..) => preferences::code_size() * 3.,
            })
            .sum()
    }

    /// The page drawn, its rows at most `width` wide and `gap` drawing the
    /// bar in place of those hidden; in two columns, with a line between.
    pub fn render(
        &self,
        shown: &[Shown],
        gap: &dyn Fn(Range<usize>) -> AnyElement,
        width: f32,
        theme: &Theme,
    ) -> Div {
        let style = Style::new(theme);
        let gap_over = |piece: &Piece| match piece.follows {
            true => style.size * 0.25,
            false => gap_above(&piece.block.kind, &style),
        };
        let side = |pieces: &[Piece], over: f32, under: f32| {
            div()
                .flex_1()
                .min_w_0()
                .pt(px(over))
                .pb(px(under))
                .flex()
                .flex_col()
                .children(pieces.iter().enumerate().map(|(k, piece)| {
                    let over = if k == 0 { 0. } else { gap_over(piece) };
                    div().mt(px(over)).child(marked(
                        block_body(&piece.block, &style),
                        piece.block.change,
                        &style,
                    ))
                }))
        };
        // Room on the left for the marks' edges, which hang out there.
        let room = style.size * 0.6 + 4.;
        let is_gap = |at: usize| matches!(shown.get(at), Some(Shown::Gap(..)));
        page(&style).children(shown.iter().enumerate().map(|(at, item)| {
            let k = match *item {
                Shown::Gap(start, end) => return gap(start..end),
                Shown::Row(k) => k,
            };
            let (old, new) = &self.rows[k];
            let over = match at {
                0 => 0.,
                _ if is_gap(at - 1) => style.size,
                _ => old
                    .first()
                    .into_iter()
                    .chain(new.first())
                    .map(gap_over)
                    .fold(0., f32::max),
            };
            let under = if is_gap(at + 1) { style.size } else { 0. };
            if !self.split {
                return div()
                    .flex()
                    .w_full()
                    .max_w(px(width))
                    .child(side(new, over, under))
                    .into_any_element();
            }
            div()
                .flex()
                .w_full()
                .max_w(px(width))
                .child(
                    side(old, over, under)
                        .overflow_hidden()
                        .pl(px(room))
                        .pr(px(style.size)),
                )
                // The new page is as far from the line between them as the old.
                .child(
                    side(new, over, under)
                        .overflow_hidden()
                        .pl(px(room + style.size))
                        .border_l_1()
                        .border_color(style.border),
                )
                .into_any_element()
        }))
    }
}

/// Whether a diff changed a block or anything in it.
fn has_change(block: &Block) -> bool {
    block.change != Change::Same
        || match &block.kind {
            Kind::Quote(blocks) => blocks.iter().any(has_change),
            Kind::List { items, .. } => items.iter().any(|item| item.blocks.iter().any(has_change)),
            Kind::Table { rows, .. } => rows.iter().any(|row| row.change != Change::Same),
            _ => false,
        }
}

/// An empty page, its text set as a preview's.
fn page(style: &Style) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .font_family(preferences::ui_font())
        .font_weight(FontWeight::NORMAL)
        .text_size(px(style.size))
        .line_height(px(style.line()))
        .text_color(style.text)
        .whitespace_normal()
}

/// The space above a block, under another.
fn gap_above(kind: &Kind, style: &Style) -> f32 {
    match kind {
        Kind::Heading(..) => style.size * 1.5,
        _ => style.size,
    }
}

/// A block, the space above it, and its mark when changed.
fn render_block(block: &Block, first: bool, style: &Style) -> AnyElement {
    let gap = match first {
        true => 0.,
        false => gap_above(&block.kind, style),
    };
    div()
        .mt(px(gap))
        .child(marked(block_body(block, style), block.change, style))
        .into_any_element()
}

/// What a diff changed, on its color, with an edge out to the left of it.
fn marked(inner: AnyElement, change: Change, style: &Style) -> AnyElement {
    let (bg, edge) = match change {
        Change::Same => return inner,
        Change::Added => (style.added, style.added_edge),
        Change::Removed => (style.removed, style.removed_edge),
    };
    div()
        .bg(bg)
        .border_l_4()
        .border_color(edge)
        .pl(px(style.size * 0.6))
        .ml(px(-style.size * 0.6 - 4.))
        .py(px(2.))
        .child(inner)
        .into_any_element()
}

/// A block itself, without the space above it or its mark.
fn block_body(block: &Block, style: &Style) -> AnyElement {
    let size = style.size;
    match &block.kind {
        Kind::Heading(level, spans) => {
            let (scale, rule) = match level {
                1 => (2., true),
                2 => (1.5, true),
                3 => (1.25, false),
                4 => (1., false),
                5 => (0.875, false),
                _ => (0.85, false),
            };
            let color = match level {
                6 => style.muted,
                _ => style.text,
            };
            div()
                .text_size(px(size * scale))
                .line_height(px(size * scale * 1.25))
                .when(rule, |title| {
                    title
                        .pb(px(size * 0.3))
                        .border_b_1()
                        .border_color(style.border)
                })
                .child(text(spans, style, color, true))
                .into_any_element()
        }
        Kind::Paragraph(spans) => div()
            .child(text(spans, style, style.text, false))
            .into_any_element(),
        Kind::Code { text: code, .. } => {
            let code_size = size;
            div()
                .w_full()
                .p(px(size))
                .rounded(px(6.))
                .bg(style.shade)
                .overflow_hidden()
                .font_family(preferences::code_font())
                .text_size(px(code_size))
                .line_height(px(code_size * 1.45))
                .children(code.lines().map(|line| {
                    div()
                        .whitespace_nowrap()
                        .h(px(code_size * 1.45))
                        .child(line.replace('\t', "    "))
                }))
                .into_any_element()
        }
        Kind::Quote(blocks) => div()
            .pl(px(size))
            .border_l_4()
            .border_color(style.border)
            .text_color(style.muted)
            .flex()
            .flex_col()
            .children(
                blocks
                    .iter()
                    .enumerate()
                    .map(|(k, block)| render_block(block, k == 0, style)),
            )
            .into_any_element(),
        Kind::List { start, items } => div()
            .flex()
            .flex_col()
            .gap(px(size * 0.25))
            .children(items.iter().enumerate().map(|(k, item)| {
                let marker = match (item.task, start) {
                    (Some(true), _) => "☑".to_string(),
                    (Some(false), _) => "☐".to_string(),
                    (None, Some(start)) => format!("{}.", start + k as u64),
                    (None, None) => "•".to_string(),
                };
                let marker = div()
                    .flex_none()
                    .w(px(size * 2.))
                    .pr(px(size * 0.5))
                    .flex()
                    .justify_end()
                    .text_color(match item.task {
                        Some(_) => style.muted,
                        None => style.text,
                    })
                    .child(marker);
                // The marker goes with the item's first block, inside its
                // mark, whose edge would cover it otherwise.
                let first = item.blocks.first();
                let line = div()
                    .flex()
                    .child(marker)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .children(first.map(|block| block_body(block, style))),
                    )
                    .into_any_element();
                let change = first.map_or(Change::Same, |block| block.change);
                div()
                    .flex()
                    .flex_col()
                    .child(marked(line, change, style))
                    .child(div().pl(px(size * 2.)).flex().flex_col().children(
                        item.blocks.iter().skip(1).map(|block| {
                            // A list inside an item sits right under it.
                            let nested = matches!(block.kind, Kind::List { .. });
                            render_block(block, nested, style)
                        }),
                    ))
            }))
            .into_any_element(),
        Kind::Table { head, rows } => {
            let columns = head
                .len()
                .max(rows.iter().map(|row| row.cells.len()).max().unwrap_or(0));
            // Columns as wide as their text asks, within reason.
            let widths: Vec<f32> = (0..columns)
                .map(|k| {
                    let chars = std::iter::once(head)
                        .chain(rows.iter().map(|row| &row.cells))
                        .filter_map(|cells| cells.get(k))
                        .map(|cell| {
                            cell.iter()
                                .map(|span| span.text.chars().count())
                                .sum::<usize>()
                        })
                        .max()
                        .unwrap_or(0);
                    (chars.clamp(3, 48) as f32) * size * 0.55 + size * 1.6
                })
                .collect();
            let row = |cells: &[Vec<Span>], header: bool, bg: Option<Hsla>| {
                div()
                    .flex()
                    .when(!header, |row| row.border_t_1().border_color(style.border))
                    .when_some(bg, |row, bg| row.bg(bg))
                    .children((0..columns).map(|k| {
                        let cell = cells.get(k).map(Vec::as_slice).unwrap_or(&[]);
                        div()
                            .flex_none()
                            .w(px(widths[k]))
                            .px(px(size * 0.8))
                            .py(px(size * 0.35))
                            .when(k > 0, |cell| cell.border_l_1().border_color(style.border))
                            .child(text(cell, style, style.text, header))
                    }))
            };
            div()
                .flex()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(style.border)
                        .rounded(px(4.))
                        .overflow_hidden()
                        .child(row(head, true, None))
                        .children(rows.iter().enumerate().map(|(k, r)| {
                            // Rows a diff changed show so; others shade in
                            // turn, as GitHub's do.
                            let bg = match r.change {
                                Change::Added => Some(style.added),
                                Change::Removed => Some(style.removed),
                                Change::Same => (k % 2 == 1).then_some(style.shade),
                            };
                            row(&r.cells, false, bg)
                        })),
                )
                .into_any_element()
        }
        Kind::Rule => div()
            .h(px(4.))
            .my(px(size * 0.5))
            .rounded(px(2.))
            .bg(style.border)
            .into_any_element(),
        Kind::Html(html) => div()
            .font_family(preferences::code_font())
            .text_size(px(size * 0.85))
            .text_color(style.muted)
            .children(html.lines().map(|line| div().child(line.to_string())))
            .into_any_element(),
    }
}

/// Spans as one wrapping text, each in its style; `bold` for all of it.
fn text(spans: &[Span], style: &Style, color: Hsla, bold: bool) -> StyledText {
    let mut text = String::new();
    let mut runs = Vec::new();
    for span in spans.iter().filter(|span| !span.text.is_empty()) {
        text.push_str(&span.text);
        let mut font = gpui::font(match span.code {
            true => preferences::code_font(),
            false => preferences::ui_font(),
        });
        font.weight = match (bold, span.bold) {
            (true, _) => FontWeight::SEMIBOLD,
            (_, true) => FontWeight::BOLD,
            _ => FontWeight::NORMAL,
        };
        if span.italic || span.image {
            font.style = FontStyle::Italic;
        }
        runs.push(TextRun {
            len: span.text.len(),
            font,
            color: match () {
                _ if span.link => style.link,
                _ if span.image => style.muted,
                _ => color,
            },
            background_color: match span.change {
                Change::Added => Some(style.added_words),
                Change::Removed => Some(style.removed_words),
                Change::Same => span.code.then_some(style.muted.opacity(0.18)),
            },
            underline: None,
            strikethrough: span.strike.then_some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
        });
    }
    // Nothing still takes a line.
    if text.is_empty() {
        text.push(' ');
        runs.push(TextRun {
            len: 1,
            font: gpui::font(preferences::ui_font()),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    StyledText::new(text).with_runs(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(spans: &[Span]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn reads_blocks_with_their_lines() {
        let text = "# Title\n\nSome **bold** and `code`\nwraps here.\n\n- one\n- [x] two\n\n> quoted\n\n```rust\nlet a = 1;\n```\n\n| a | b |\n|---|---|\n| c | d |\n";
        let blocks = parse(text);
        assert!(matches!(&blocks[0].kind, Kind::Heading(1, spans) if plain(spans) == "Title"));
        assert_eq!(blocks[0].lines, 0..1);
        match &blocks[1].kind {
            Kind::Paragraph(spans) => {
                assert_eq!(plain(spans), "Some bold and code wraps here.");
                assert!(spans.iter().any(|span| span.bold && span.text == "bold"));
                assert!(spans.iter().any(|span| span.code && span.text == "code"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(blocks[1].lines, 2..4);
        match &blocks[2].kind {
            Kind::List { start: None, items } => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[1].task, Some(true));
                assert!(
                    matches!(&items[0].blocks[0].kind, Kind::Paragraph(spans) if plain(spans) == "one")
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&blocks[3].kind, Kind::Quote(inner) if inner.len() == 1));
        assert!(
            matches!(&blocks[4].kind, Kind::Code { language, text } if language == "rust" && text == "let a = 1;")
        );
        match &blocks[5].kind {
            Kind::Table { head, rows } => {
                assert_eq!(head.len(), 2);
                assert_eq!(rows.len(), 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_table_marks_its_rows() {
        let old = "| a | b |\n|---|---|\n| one | 1 |\n| two | 2 |\n";
        let new = "| a | b |\n|---|---|\n| one | 1 |\n| two | 3 |\n";
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let blocks = diff_doc(&diff);
        assert_eq!(blocks.len(), 1);
        match &blocks[0].kind {
            Kind::Table { rows, .. } => {
                let shown: Vec<(String, Change)> = rows
                    .iter()
                    .map(|row| (plain(&row.cells[1]), row.change))
                    .collect();
                assert_eq!(
                    shown,
                    [
                        ("1".to_string(), Change::Same),
                        ("2".to_string(), Change::Removed),
                        ("3".to_string(), Change::Added),
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// A piece's words and how it changed, a list item's by its first block.
    fn piece(piece: &Piece) -> (String, Change) {
        let block = match &piece.block.kind {
            Kind::List { items, .. } => &items[0].blocks[0],
            _ => &piece.block,
        };
        match &block.kind {
            Kind::Heading(_, spans) | Kind::Paragraph(spans) => (plain(spans), block.change),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn split_puts_each_block_and_list_item_beside_its_own() {
        let old = "# Title\n\nGone.\n\n- one\n- two\n- three\n\nEnd.\n";
        let new = "# Title\n\n- one\n- new\n- two\n- three\n\nEnd.\n";
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let rows: Vec<[Vec<(String, Change)>; 2]> = split_doc(&diff)
            .unwrap()
            .iter()
            .map(|(old, new)| [old, new].map(|side| side.iter().map(piece).collect()))
            .collect();
        let one = |text: &str, change| vec![(text.to_string(), change)];
        let same = |text: &str| [one(text, Change::Same), one(text, Change::Same)];
        assert_eq!(
            rows,
            [
                same("Title"),
                [one("Gone.", Change::Removed), vec![]],
                same("one"),
                [vec![], one("new", Change::Added)],
                same("two"),
                same("three"),
                same("End."),
            ]
        );
        // A file just added has no old page to put beside.
        assert!(split_doc(&wtf_core::text_diff(b"", b"# New\n")).is_none());
    }

    #[test]
    fn long_unchanged_parts_of_a_page_hide() {
        let text = |last: &str| {
            let kept: String = (0..10).map(|k| format!("Kept {k}.\n\n")).collect();
            format!("First {last}.\n\n{kept}End {last}.\n")
        };
        let diff = wtf_core::text_diff(text("old").as_bytes(), text("new").as_bytes());
        let page = Page::of_diff(&diff, false);
        assert!(page.split);
        let row = Shown::Row;
        let shown = page.shown(&[]);
        // Two on each side of a change stay.
        let hidden = Shown::Gap(3, 9);
        let around = [row(0), row(1), row(2), hidden, row(9), row(10), row(11)];
        assert_eq!(shown, around);
        assert_eq!(page.lines(3..9), 11);
        // Shown from one end; what is left is too short to hide.
        assert_eq!(
            page.shown(&[3..5, 5..7]),
            (0..12).map(row).collect::<Vec<_>>()
        );
        assert_eq!(page.headings(3..9), "");
        // In one column, the old blocks are rows too.
        let one = Page::of_diff(&diff, true);
        assert!(!one.split && one.shown(&[]).contains(&Shown::Gap(4, 10)));
        // A file added has no unchanged parts to hide.
        let added = Page::of_diff(&wtf_core::text_diff(b"", text("new").as_bytes()), false);
        assert_eq!(added.shown(&[]).len(), 12);
    }

    /// The words marked as changed on each side of a diff in two columns.
    fn marked_words(old: &str, new: &str) -> [Vec<String>; 2] {
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let mut sides = [Vec::new(), Vec::new()];
        for (old, new) in split_doc(&diff).unwrap() {
            for (side, pieces) in [old, new].into_iter().enumerate() {
                let mut blocks: Vec<Block> = pieces.into_iter().map(|p| p.block).collect();
                let mut found = Vec::new();
                leaves(&mut blocks, &mut found);
                let spans = found
                    .iter()
                    .flat_map(|leaf| &leaf.texts)
                    .flat_map(|s| s.iter());
                sides[side].extend(
                    spans
                        .filter(|span| span.change != Change::Same)
                        .map(|span| span.text.clone()),
                );
            }
        }
        sides
    }

    #[test]
    fn a_paragraph_changed_in_part_marks_its_changed_words() {
        let words = |old: &[&str], new: &[&str]| {
            [old, new].map(|side| side.iter().map(|w| w.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            marked_words(
                "Stop the **old** server first, then make a copy.\n",
                "Stop the **new** server first, then make a copy.\n",
            ),
            words(&["old"], &["new"])
        );
        // Pushed down by a new paragraph, it is still found.
        assert_eq!(
            marked_words(
                "Stop the server first, then make a copy.\n",
                "Read this whole page.\n\nStop the server now, then make a copy.\n",
            ),
            words(&["first,"], &["now,"])
        );
        // So is each of two, blank lines kept between them or not.
        assert_eq!(
            marked_words(
                "Stop the server first.\n\nThen open the page again.\n",
                "Read this.\n\nStop the server now.\n\nThen open the site again.\n",
            ),
            words(&["first.", "page"], &["now.", "site"])
        );
        // Another text altogether is marked as a block alone.
        assert_eq!(
            marked_words("One thing here.\n", "Something else entirely.\n"),
            words(&[], &[])
        );
        // A table's row, by its cells.
        assert_eq!(
            marked_words(
                "| a | b |\n|---|---|\n| keep this row | old |\n",
                "| a | b |\n|---|---|\n| keep this row | new |\n",
            ),
            words(&["old"], &["new"])
        );
    }

    #[test]
    fn a_paragraph_with_words_only_added_or_removed_is_marked_on_both_sides() {
        let short = "First do step 5.\nThen stop here.\n\nKept.\n";
        let long = "First do step 5.\nThen get the logs and stop here.\n\nKept.\n";
        for (old, new) in [(short, long), (long, short)] {
            let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
            let changes: Vec<(Change, Change)> = split_doc(&diff)
                .unwrap()
                .iter()
                .map(|(old, new)| (old[0].block.change, new[0].block.change))
                .collect();
            assert_eq!(
                changes,
                [
                    (Change::Removed, Change::Added),
                    (Change::Same, Change::Same)
                ]
            );
        }
    }

    #[test]
    fn a_bullet_with_an_item_added_under_it_is_not_changed() {
        let blocks = parse("- same\n  - new\n");
        let Kind::List { items, .. } = &blocks[0].kind else {
            panic!("{blocks:?}");
        };
        assert_eq!(items[0].blocks[0].lines, 0..1);
    }

    #[test]
    fn hidden_headings_are_named_the_last_one_always() {
        let page = |count: usize| {
            let text: String = (0..count)
                .map(|k| format!("# H{k}\n\nWords.\n\n"))
                .collect();
            Page::of_diff(&wtf_core::text_diff(b"", text.as_bytes()), true)
        };
        assert_eq!(page(3).headings(0..6), "H0 · H1 · H2");
        assert_eq!(page(3).headings(1..4), "H1");
        assert_eq!(page(7).headings(0..14), "H0 · H1 · +4 more · H6");
    }

    #[test]
    fn a_diff_marks_what_changed_and_shows_what_went() {
        let old = "# Title\n\nKept.\n\nOld words.\n\nGone.\n";
        let new = "# Title\n\nKept.\n\nNew words.\n";
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let shown: Vec<(String, Change)> = diff_doc(&diff)
            .iter()
            .map(|block| match &block.kind {
                Kind::Heading(_, spans) | Kind::Paragraph(spans) => (plain(spans), block.change),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Title".to_string(), Change::Same),
                ("Kept.".to_string(), Change::Same),
                ("Old words.".to_string(), Change::Removed),
                ("New words.".to_string(), Change::Added),
                ("Gone.".to_string(), Change::Removed),
            ]
        );
    }
}
