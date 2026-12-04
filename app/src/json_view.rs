//! JSON as a tree to fold, for previews of diffs and of a file's content:
//! objects and arrays open and close; in a diff, what it added, removed or
//! changed is marked, compared value by value rather than line by line.

use serde_json::Value;
use wtf_core::FileDiff;

/// Whether `path` is a JSON file, which can show as a tree.
pub fn is_json(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    [".json", ".jsonc", ".geojson", ".har", ".webmanifest"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// Files past this size show as text: a tree of them would be too big to
/// draw.
const MAX_BYTES: usize = 2_000_000;

/// What a scalar is, for its color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Class {
    String,
    Number,
    Literal,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Scalar(String, Class),
    Object(Vec<Node>),
    Array(Vec<Node>),
}

/// How a diff changed a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Same,
    Added,
    Removed,
    /// A scalar changed, from this.
    Changed(String),
}

/// A value, under its key or index.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Its key in an object, or its index in an array; empty at the root.
    pub key: String,
    pub index: bool,
    pub kind: Kind,
    pub change: Change,
    /// Whether anything under it changed.
    pub inside: bool,
    /// Where it is, as a JSON pointer, to keep it folded or open by.
    pub pointer: String,
}

impl Node {
    pub fn children(&self) -> &[Node] {
        match &self.kind {
            Kind::Object(children) | Kind::Array(children) => children,
            Kind::Scalar(..) => &[],
        }
    }

    pub fn changed(&self) -> bool {
        self.change != Change::Same || self.inside
    }
}

fn scalar(value: &Value) -> (String, Class) {
    match value {
        Value::String(text) => (
            serde_json::to_string(text).unwrap_or_default(),
            Class::String,
        ),
        Value::Number(number) => (number.to_string(), Class::Number),
        other => (other.to_string(), Class::Literal),
    }
}

/// `value`, whole, as one change: what is in a value added or removed
/// was added or removed with it.
fn tree(value: &Value, key: String, index: bool, pointer: String, change: Change) -> Node {
    let inner = match change {
        Change::Added | Change::Removed => change.clone(),
        _ => Change::Same,
    };
    let kind = match value {
        Value::Object(map) => Kind::Object(
            map.iter()
                .map(|(k, v)| {
                    tree(
                        v,
                        k.clone(),
                        false,
                        format!("{pointer}/{}", escape(k)),
                        inner.clone(),
                    )
                })
                .collect(),
        ),
        Value::Array(items) => Kind::Array(
            items
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    tree(
                        v,
                        k.to_string(),
                        true,
                        format!("{pointer}/{k}"),
                        inner.clone(),
                    )
                })
                .collect(),
        ),
        scalar_value => {
            let (text, class) = scalar(scalar_value);
            Kind::Scalar(text, class)
        }
    };
    Node {
        key,
        index,
        kind,
        change,
        inside: false,
        pointer,
    }
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn parse_value(text: &str) -> Result<Value, String> {
    if text.len() > MAX_BYTES {
        return Err("Too big to show as a tree".to_string());
    }
    serde_json::from_str(text).map_err(|error| format!("Not valid JSON: {error}"))
}

/// A file's tree.
pub fn file_tree(text: &str) -> Result<Node, String> {
    Ok(tree(
        &parse_value(text)?,
        String::new(),
        false,
        String::new(),
        Change::Same,
    ))
}

/// A diff's tree: the new side's, with what the old side had marked
/// where it differs. A file added or deleted shows plain.
pub fn diff_tree(diff: &FileDiff) -> Result<Node, String> {
    let old = crate::diff_view::side_text(diff, true);
    let new = crate::diff_view::side_text(diff, false);
    let has_old = diff.rows.iter().any(|row| row.left.is_some());
    let has_new = diff.rows.iter().any(|row| row.right.is_some());
    match (has_old, has_new) {
        (true, true) => {
            let (old, new) = (parse_value(&old)?, parse_value(&new)?);
            let mut nodes = compare(Some(&old), Some(&new), String::new(), false, String::new());
            Ok(match nodes.len() {
                1 => nodes.remove(0),
                // The root changed type: both, in an array of two.
                _ => Node {
                    key: String::new(),
                    index: false,
                    kind: Kind::Array(nodes),
                    change: Change::Same,
                    inside: true,
                    pointer: String::new(),
                },
            })
        }
        (_, true) => file_tree(&new),
        _ => file_tree(&old),
    }
}

/// The nodes `old` and `new` make under `key`: one when they match in
/// kind, else the old one removed and the new one added.
fn compare(
    old: Option<&Value>,
    new: Option<&Value>,
    key: String,
    index: bool,
    pointer: String,
) -> Vec<Node> {
    match (old, new) {
        (None, None) => Vec::new(),
        (None, Some(new)) => vec![tree(new, key, index, pointer, Change::Added)],
        (Some(old), None) => vec![tree(
            old,
            key,
            index,
            format!("{pointer}#old"),
            Change::Removed,
        )],
        (Some(old), Some(new)) if old == new => {
            vec![tree(new, key, index, pointer, Change::Same)]
        }
        (Some(Value::Object(old)), Some(Value::Object(new))) => {
            let mut children: Vec<Node> = Vec::new();
            for (k, value) in new {
                children.extend(compare(
                    old.get(k),
                    Some(value),
                    k.clone(),
                    false,
                    format!("{pointer}/{}", escape(k)),
                ));
            }
            // Keys gone, where they were among those kept.
            for (at, (k, value)) in old.iter().enumerate() {
                if new.contains_key(k) {
                    continue;
                }
                let before = old
                    .keys()
                    .take(at)
                    .rfind(|k| new.contains_key(*k))
                    .and_then(|k| {
                        children
                            .iter()
                            .position(|node| node.key == *k && !node.index)
                    })
                    .map_or(0, |k| k + 1);
                let gone = compare(
                    Some(value),
                    None,
                    k.clone(),
                    false,
                    format!("{pointer}/{}", escape(k)),
                );
                children.splice(before..before, gone);
            }
            vec![container(key, index, pointer, Kind::Object(children))]
        }
        (Some(Value::Array(old)), Some(Value::Array(new))) => {
            let children = compare_items(old, new, &pointer);
            vec![container(key, index, pointer, Kind::Array(children))]
        }
        (Some(old), Some(new))
            if !old.is_object() && !old.is_array() && !new.is_object() && !new.is_array() =>
        {
            let mut node = tree(new, key, index, pointer, Change::Same);
            node.change = Change::Changed(scalar(old).0);
            vec![node]
        }
        (Some(old), Some(new)) => vec![
            tree(
                old,
                key.clone(),
                index,
                format!("{pointer}#old"),
                Change::Removed,
            ),
            tree(new, key, index, pointer, Change::Added),
        ],
    }
}

fn container(key: String, index: bool, pointer: String, kind: Kind) -> Node {
    let mut node = Node {
        key,
        index,
        kind,
        change: Change::Same,
        inside: false,
        pointer,
    };
    node.inside = node.children().iter().any(Node::changed);
    node
}

/// Arrays' items lined up by what stays the same, as a text diff lines up
/// lines; between those, items in the same places compare one to one, so
/// an object changed in place shows what in it changed.
fn compare_items(old: &[Value], new: &[Value], pointer: &str) -> Vec<Node> {
    let pairs = common(old, new);
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let flush = |i_end: usize, j_end: usize, i: &mut usize, j: &mut usize, out: &mut Vec<Node>| {
        while *i < i_end || *j < j_end {
            let a = (*i < i_end).then(|| &old[*i]);
            let b = (*j < j_end).then(|| &new[*j]);
            let at = if b.is_some() { *j } else { *i };
            out.extend(compare(
                a,
                b,
                at.to_string(),
                true,
                format!("{pointer}/{at}"),
            ));
            *i += usize::from(a.is_some());
            *j += usize::from(b.is_some());
        }
    };
    for (a, b) in pairs {
        flush(a, b, &mut i, &mut j, &mut out);
        out.push(tree(
            &new[b],
            b.to_string(),
            true,
            format!("{pointer}/{b}"),
            Change::Same,
        ));
        i = a + 1;
        j = b + 1;
    }
    flush(old.len(), new.len(), &mut i, &mut j, &mut out);
    out
}

/// The longest run of equal items, as index pairs; past a size the work
/// would take too long for, items in the same places pair up instead.
fn common(old: &[Value], new: &[Value]) -> Vec<(usize, usize)> {
    let (n, m) = (old.len(), new.len());
    if n * m > 4_000_000 {
        return (0..n.min(m))
            .filter(|&k| old[k] == new[k])
            .map(|k| (k, k))
            .collect();
    }
    let mut lengths = vec![vec![0u32; m + 1]; n + 1];
    for a in (0..n).rev() {
        for b in (0..m).rev() {
            lengths[a][b] = match old[a] == new[b] {
                true => lengths[a + 1][b + 1] + 1,
                false => lengths[a + 1][b].max(lengths[a][b + 1]),
            };
        }
    }
    let (mut a, mut b) = (0, 0);
    let mut pairs = Vec::new();
    while a < n && b < m {
        if old[a] == new[b] {
            pairs.push((a, b));
            a += 1;
            b += 1;
        } else if lengths[a + 1][b] >= lengths[a][b + 1] {
            a += 1;
        } else {
            b += 1;
        }
    }
    pairs
}

/// Whether `node` starts folded: in a diff, what has no change in it; in a
/// file, long arrays and what lies deep. `depth` counts from the root's
/// children.
pub fn folded_at_first(node: &Node, depth: usize, diff: bool) -> bool {
    match diff {
        true => !node.changed(),
        false => depth > 2 || node.children().len() > 100,
    }
}

/// A line of the tree as it shows: a node, how deep, and whether it is
/// folded.
pub struct Line<'a> {
    pub node: &'a Node,
    pub depth: usize,
    pub folded: bool,
    /// A run of this many siblings, from `node` on, that did not change,
    /// shown as one line; and the key it opens by.
    pub skipped: usize,
    pub run: String,
}

/// Runs of unchanged siblings shorter than this show whole.
const MIN_RUN: usize = 4;

/// The lines `root` shows with `folded` deciding each container; the root
/// itself only when it is a scalar. Where a container changed, runs of
/// siblings that did not, but for one beside a change, show as one line
/// while `collapsed` says so for the run's key.
pub fn lines<'a>(
    root: &'a Node,
    folded: &dyn Fn(&Node, usize) -> bool,
    collapsed: &dyn Fn(&str) -> bool,
) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    match root.kind {
        Kind::Scalar(..) => out.push(Line {
            node: root,
            depth: 0,
            folded: false,
            skipped: 0,
            run: String::new(),
        }),
        _ => walk(root, 0, folded, collapsed, &mut out),
    }
    out
}

fn walk<'a>(
    parent: &'a Node,
    depth: usize,
    folded: &dyn Fn(&Node, usize) -> bool,
    collapsed: &dyn Fn(&str) -> bool,
    out: &mut Vec<Line<'a>>,
) {
    let nodes = parent.children();
    let mut k = 0;
    while k < nodes.len() {
        // A run that did not change, less one beside each change.
        if parent.inside && !nodes[k].changed() {
            let end = (k..nodes.len())
                .find(|&e| nodes[e].changed())
                .unwrap_or(nodes.len());
            let start = if k > 0 { k + 1 } else { k };
            let stop = if end < nodes.len() { end - 1 } else { end };
            let run = format!("{}#run{start}", parent.pointer);
            if stop >= start + MIN_RUN && collapsed(&run) {
                for node in &nodes[k..start] {
                    line(node, depth, folded, collapsed, out);
                }
                out.push(Line {
                    node: &nodes[start],
                    depth,
                    folded: true,
                    skipped: stop - start,
                    run,
                });
                for node in &nodes[stop..end] {
                    line(node, depth, folded, collapsed, out);
                }
                k = end;
                continue;
            }
        }
        line(&nodes[k], depth, folded, collapsed, out);
        k += 1;
    }
}

fn line<'a>(
    node: &'a Node,
    depth: usize,
    folded: &dyn Fn(&Node, usize) -> bool,
    collapsed: &dyn Fn(&str) -> bool,
    out: &mut Vec<Line<'a>>,
) {
    let container = !matches!(node.kind, Kind::Scalar(..));
    let shut = container && folded(node, depth);
    out.push(Line {
        node,
        depth,
        folded: shut,
        skipped: 0,
        run: String::new(),
    });
    if container && !shut {
        walk(node, depth + 1, folded, collapsed, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(node: &'a Node, key: &str) -> &'a Node {
        node.children().iter().find(|n| n.key == key).unwrap()
    }

    #[test]
    fn a_diff_compares_value_by_value() {
        let old = r#"{"name": "a", "keep": {"x": 1}, "gone": true, "list": [1, 2, 3]}"#;
        let new = r#"{"name": "b", "keep": {"x": 1}, "list": [1, 3, 4], "new": null}"#;
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let root = diff_tree(&diff).unwrap();
        assert_eq!(find(&root, "name").change, Change::Changed("\"a\"".into()));
        assert_eq!(find(&root, "keep").change, Change::Same);
        assert!(!find(&root, "keep").inside);
        assert_eq!(find(&root, "gone").change, Change::Removed);
        assert_eq!(find(&root, "new").change, Change::Added);
        // Items lined up by what stays: 1 and 3 kept, 2 gone, 4 come.
        let kinds: Vec<&Change> = find(&root, "list")
            .children()
            .iter()
            .map(|n| &n.change)
            .collect();
        assert_eq!(
            kinds,
            [
                &Change::Same,
                &Change::Removed,
                &Change::Same,
                &Change::Added
            ]
        );
    }

    #[test]
    fn folds_what_did_not_change() {
        let old = r#"{"a": {"b": 1}, "c": {"d": 1}}"#;
        let new = r#"{"a": {"b": 2}, "c": {"d": 1}}"#;
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let root = diff_tree(&diff).unwrap();
        let shown = lines(
            &root,
            &|node, depth| folded_at_first(node, depth, true),
            &|_| true,
        );
        let keys: Vec<(&str, bool)> = shown
            .iter()
            .map(|l| (l.node.key.as_str(), l.folded))
            .collect();
        assert_eq!(keys, [("a", false), ("b", false), ("c", true)]);
        let deeper = r#"{"x": {"a": {"b": 2}, "c": {"d": 1}}}"#;
        let root = file_tree(deeper).unwrap();
        let shown = lines(
            &root,
            &|node, depth| folded_at_first(node, depth, true),
            &|_| true,
        );
        assert_eq!(shown.len(), 1);
        // A long run that did not change shows as one line.
        let old = r#"[0, 1, 2, 3, 4, 5, 6, 7, 8]"#;
        let new = r#"[0, 1, 2, 3, 4, 5, 6, 7, 9]"#;
        let diff = wtf_core::text_diff(old.as_bytes(), new.as_bytes());
        let root = diff_tree(&diff).unwrap();
        let shown = lines(
            &root,
            &|node, depth| folded_at_first(node, depth, true),
            &|_| true,
        );
        let runs: Vec<usize> = shown.iter().map(|l| l.skipped).collect();
        assert_eq!(runs, [7, 0, 0]);
    }
}
