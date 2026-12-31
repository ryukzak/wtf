//! Files shown as they read rather than as written: Markdown as a page,
//! JSON as a tree to fold.

use super::*;
use crate::json_view::{self, Change, Class, Kind, Node};

/// A file's preview, made from its diff or its content.
pub(super) enum Preview {
    Markdown(Vec<crate::markdown::Block>),
    /// Markdown's old page beside its new one.
    MarkdownSplit(Vec<crate::markdown::SplitRow>),
    /// The tree, or why there is none, as for a file not valid JSON.
    Json(Result<Node, String>),
}

impl Preview {
    /// The preview of a diff of `path`, when it is a kind that has one, in
    /// `one` column or, Markdown changed, in two.
    pub(super) fn of_diff(path: &str, diff: &FileDiff, one: bool) -> Option<Self> {
        if crate::markdown::is_markdown(path) {
            let split = (!one).then(|| crate::markdown::split_doc(diff)).flatten();
            Some(match split {
                Some(rows) => Self::MarkdownSplit(rows),
                None => Self::Markdown(crate::markdown::diff_doc(diff)),
            })
        } else if json_view::is_json(path) {
            Some(Self::Json(json_view::diff_tree(diff)))
        } else {
            None
        }
    }
}

/// Whether `path` can show as it reads.
pub(super) fn previewable(path: &str) -> bool {
    crate::markdown::is_markdown(path) || json_view::is_json(path)
}

/// How deep each level of a JSON tree sits in.
const JSON_INDENT: f32 = 16.;

impl RepoView {
    /// The key a JSON node is kept folded or open by: its tree's, then its
    /// pointer.
    fn json_fold_key(tree: &str, node: &Node) -> String {
        format!("{tree}\u{1f}{}", node.pointer)
    }

    /// The lines a JSON tree shows, folded as chosen or, until then, as it
    /// starts: what a diff did not change folded.
    pub(super) fn json_lines<'a>(
        &self,
        tree: &str,
        root: &'a Node,
        diff: bool,
    ) -> Vec<json_view::Line<'a>> {
        json_view::lines(
            root,
            &|node, depth| {
                self.json_folds
                    .get(&Self::json_fold_key(tree, node))
                    .copied()
                    .unwrap_or_else(|| json_view::folded_at_first(node, depth, diff))
            },
            // In a diff, runs that did not change show as one line until
            // opened.
            &|run| {
                diff && self
                    .json_folds
                    .get(&format!("{tree}\u{1f}{run}"))
                    .copied()
                    .unwrap_or(true)
            },
        )
    }

    /// A JSON tree, a line a row: a chevron folds each object and array.
    pub(super) fn json_page(
        &self,
        tree: &str,
        root: &Result<Node, String>,
        diff: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let height = diff_view::row_height();
        let page = div()
            .flex()
            .flex_col()
            .w_full()
            .font_family(preferences::code_font())
            .font_weight(preferences::code_weight())
            .text_size(px(preferences::code_size()))
            .line_height(px(height));
        let root = match root {
            Ok(root) => root,
            Err(error) => {
                return page.child(
                    div()
                        .h(px(height))
                        .text_color(theme.secondary)
                        .font_family(preferences::ui_font())
                        .child(format!("{error}. Raw shows it as written.")),
                );
            }
        };
        let lines = self.json_lines(tree, root, diff);
        page.children(lines.iter().enumerate().map(|(k, line)| {
            let node = line.node;
            // A run that did not change: one line, opened by a click.
            if line.skipped > 0 {
                let run = format!("{tree}\u{1f}{}", line.run);
                return div()
                    .id(SharedString::from(format!("json-{tree}-{k}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(height))
                    .pl(px(line.depth as f32 * JSON_INDENT + 18.))
                    .font_family(preferences::ui_font())
                    .text_color(theme.secondary)
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.selection.opacity(0.5)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.json_folds.insert(run.clone(), false);
                        cx.notify();
                    }))
                    .child(format!("⋯ {} unchanged", line.skipped))
                    .into_any_element();
            }
            let key = Self::json_fold_key(tree, node);
            let folded = line.folded;
            let container = !matches!(node.kind, Kind::Scalar(..));
            let row = div()
                .id(SharedString::from(format!("json-{tree}-{k}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(height))
                .pl(px(line.depth as f32 * JSON_INDENT))
                .whitespace_nowrap()
                .overflow_hidden()
                .map(|row| match node.change {
                    Change::Added => row.bg(theme.inserted),
                    Change::Removed => row.bg(theme.deleted),
                    _ => row,
                });
            let row = match container {
                true => row
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.selection.opacity(0.5)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.json_folds.insert(key.clone(), !folded);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .flex()
                            .justify_center()
                            .child(chevron(!folded, theme.secondary, 9.)),
                    ),
                false => row.child(div().flex_none().w(px(12.))),
            };
            // Its key, or its index in an array, muted.
            let row = row.when(!node.key.is_empty() || line.depth > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_color(match node.index {
                            true => theme.secondary,
                            false => theme.lanes[1],
                        })
                        .when(node.change == Change::Removed, |key| key.line_through())
                        .child(match node.index {
                            true => format!("{}:", node.key),
                            false => {
                                format!("{}:", serde_json::to_string(&node.key).unwrap_or_default())
                            }
                        }),
                )
            });
            let row =
                match &node.kind {
                    Kind::Scalar(text, class) => {
                        let color = match class {
                            Class::String => theme.lanes[5],
                            Class::Number => theme.lanes[0],
                            Class::Literal => theme.lanes[2],
                        };
                        let value = div()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .when(node.change == Change::Removed, |value| value.line_through())
                            .child(text.clone());
                        match &node.change {
                            // A value changed: the new one, then the old, struck.
                            Change::Changed(old) => row
                                .child(value.px(px(2.)).rounded(px(2.)).bg(theme.inserted))
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(2.))
                                        .rounded(px(2.))
                                        .bg(theme.deleted)
                                        .text_color(theme.secondary)
                                        .line_through()
                                        .child(old.clone()),
                                ),
                            _ => row.child(value),
                        }
                    }
                    Kind::Object(children) | Kind::Array(children) => {
                        let array = matches!(node.kind, Kind::Array(_));
                        let (open, close) = if array { ("[", "]") } else { ("{", "}") };
                        let count = match (array, children.len()) {
                            (true, 1) => "1 item".to_string(),
                            (true, n) => format!("{n} items"),
                            (false, 1) => "1 key".to_string(),
                            (false, n) => format!("{n} keys"),
                        };
                        row.child(div().flex_none().text_color(theme.secondary).child(
                            match folded {
                                true => format!("{open}…{close}"),
                                false => open.to_string(),
                            },
                        ))
                        .child(
                            div()
                                .flex_none()
                                .font_family(preferences::ui_font())
                                .text_size(px(preferences::code_size() * 0.9))
                                .text_color(theme.secondary)
                                .child(count),
                        )
                        // Folded with changes inside: a mark says so.
                        .when(folded && node.inside, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(theme.lanes[3]),
                            )
                        })
                    }
                };
            row.into_any_element()
        }))
    }

    /// How many rows a JSON tree takes, as it is folded now.
    pub(super) fn json_rows(&self, tree: &str, root: &Result<Node, String>, diff: bool) -> usize {
        match root {
            Ok(root) => self.json_lines(tree, root, diff).len(),
            Err(_) => 1,
        }
    }
}
