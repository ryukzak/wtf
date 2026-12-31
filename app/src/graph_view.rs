use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point,
    ScrollHandle, SharedString, Window, canvas, div, point, prelude::*, px,
};
use wtf_core::{GraphNode, NodeKind, Revision, WorkflowGraph};

use crate::popups::Target;
use crate::repo_view::RepoView;
use crate::theme::Theme;

/// How the worktree list names worktrees.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WorktreeNames {
    FolderAndBranch,
    Branch,
    Folder,
}

/// A worktree's name in the list: its folder, its branch, or both when they
/// differ; detached worktrees only have a folder.
pub fn worktree_label(node: &GraphNode, names: WorktreeNames) -> String {
    let folder = match &node.tip {
        Revision::Worktree(path) => crate::workspace::folder_name(path),
        Revision::Commit(_) => String::new(),
    };
    match (names, &node.branch) {
        (WorktreeNames::Branch, Some(branch)) => branch.clone(),
        (WorktreeNames::Folder, _) | (WorktreeNames::Branch, None) => folder,
        (WorktreeNames::FolderAndBranch, Some(branch)) if *branch == folder => folder,
        (WorktreeNames::FolderAndBranch, Some(branch)) => format!("{folder} · {branch}"),
        (WorktreeNames::FolderAndBranch, None) => format!("{folder} · detached"),
    }
}

/// How worktree rows are ordered down from the main row.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WorktreeOrder {
    /// The latest to branch off nearest the main row, so no row's way down
    /// crosses a row above it; at one fork, newest first.
    ForkPoint,
    /// Newest first, by the last commit.
    LastCommit,
    /// Newest first, by the first commit.
    FirstCommit,
}

/// What a right-click on a worktree acts on.
fn worktree_target(graph: &WorkflowGraph, index: usize) -> Target {
    let node = &graph.nodes[index];
    let path = match &node.tip {
        Revision::Worktree(path) => path.clone(),
        Revision::Commit(_) => String::new(),
    };
    Target::Worktree {
        path,
        branch: node.branch.clone(),
        commit: node.base.clone().unwrap_or_default(),
        leaf: leaf(graph, index),
        stale: stale_worktree(graph, index),
        upstream: node.branch.as_ref().and_then(|name| {
            let branch = graph
                .branches
                .iter()
                .find(|branch| &branch.name == name && !branch.remote)?;
            Some((branch.upstream.clone()?, branch.behind))
        }),
    }
}

/// A worktree done with: no changes, on a branch a channel has merged or
/// whose remote branch is gone.
pub fn stale_worktree(graph: &WorkflowGraph, index: usize) -> bool {
    let node = &graph.nodes[index];
    let clean = (node.added, node.removed) == (0, 0);
    let done = node.branch.as_ref().is_some_and(|name| {
        graph
            .branches
            .iter()
            .find(|branch| branch.name == *name)
            .is_some_and(|branch| !branch.stale.is_empty())
    });
    node.kind == NodeKind::Uncommitted && clean && done
}

/// Whether a worktree's branch can go with it, and whether the main branch
/// has merged it: only the main branch's history, if anything, follows its
/// HEAD; no other branch or worktree grows from it.
fn leaf(graph: &WorkflowGraph, worktree: usize) -> Option<bool> {
    let head = *graph.nodes[worktree].parents.first()?;
    // A detached worktree has no branch to delete.
    graph.nodes[worktree].branch.as_ref()?;
    grows_alone(graph, head, worktree)
}

/// What a branch's menu acts on, the same wherever the branch is shown:
/// its worktree when one has it checked out, a remote-tracking branch, or
/// a local one.
pub fn label_target(graph: &WorkflowGraph, name: &str, commit: String) -> Target {
    let worktree = graph.nodes.iter().position(|node| {
        node.kind == NodeKind::Uncommitted && node.refs.first().map(String::as_str) == Some(name)
    });
    if let Some(worktree) = worktree {
        return worktree_target(graph, worktree);
    }
    let remote = graph
        .branches
        .iter()
        .any(|branch| branch.name == name && branch.remote);
    match name.split_once('/').filter(|_| remote) {
        Some((remote, branch)) => Target::Remote {
            remote: remote.to_string(),
            branch: branch.to_string(),
            commit,
        },
        None => branch_target(graph, name, commit),
    }
}

/// A branch label's target, with whether the branch can go: nothing but the
/// main branch's history grows from its node, and whether that has merged it.
fn branch_target(graph: &WorkflowGraph, name: &str, commit: String) -> Target {
    let node = graph
        .nodes
        .iter()
        .position(|node| node.kind != NodeKind::Uncommitted && node.refs.iter().any(|r| r == name));
    let upstream = graph
        .branches
        .iter()
        .find(|branch| branch.name == name && !branch.remote && !branch.worktree)
        .and_then(|branch| Some((branch.upstream.clone()?, branch.behind)));
    Target::Branch {
        name: name.to_string(),
        commit,
        leaf: node.and_then(|node| grows_alone(graph, node, node)),
        upstream,
    }
}

/// Whether only the main branch's history follows node `head`, leaving out
/// node `except`: `Some(merged)` then, and `None` when another branch or
/// worktree grows from it or it is the main branch's tip.
fn grows_alone(graph: &WorkflowGraph, head: usize, except: usize) -> Option<bool> {
    if graph.main_node == Some(head) {
        return None;
    }
    let on_main = |i: usize| graph.on_main.get(i).copied().unwrap_or(false);
    let others_grow = graph
        .nodes
        .iter()
        .enumerate()
        .any(|(i, node)| i != except && node.parents.contains(&head) && !on_main(i));
    (!others_grow).then(|| on_main(head))
}

/// The graph's look, from Settings, at the zoom.
fn style() -> crate::preferences::GraphStyle {
    let g = crate::preferences::graph();
    let k = zoom();
    crate::preferences::GraphStyle {
        row_height: g.row_height * k,
        column: g.column * k,
        bead_spacing: g.bead_spacing * k,
        dot: g.dot * k,
        line: g.line * k,
        hover_line: g.hover_line * k,
        curve: g.curve * k,
        ..g
    }
}

/// How far the graph is zoomed in, 1 for its own size; every graph shares it.
static ZOOM: AtomicU32 = AtomicU32::new(0x3f80_0000);

const ZOOM_RANGE: (f32, f32) = (0.4, 2.5);

pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(Ordering::Relaxed))
}

pub fn set_zoom(zoom: f32) {
    let zoom = zoom.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
    ZOOM.store(zoom.to_bits(), Ordering::Relaxed);
}

/// A size in the graph at the zoom.
fn z(size: f32) -> f32 {
    size * zoom()
}

/// The graph drawn with its text at the zoom: the interface's rem scaled,
/// so labels in rems grow and shrink with the rest.
struct Zoomed(AnyElement);

impl IntoElement for Zoomed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Zoomed {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let rem = window.rem_size() * zoom();
        let id = window.with_rem_size(Some(rem), |window| self.0.request_layout(window, cx));
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size() * zoom();
        window.with_rem_size(Some(rem), |window| self.0.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size() * zoom();
        window.with_rem_size(Some(rem), |window| self.0.paint(window, cx));
    }
}

/// A worktree's rectangle around its dot, and the step between rectangles.
fn symbol() -> f32 {
    style().dot + 2. * z(FRAME_PAD)
}

fn symbol_step() -> f32 {
    symbol() + z(4.)
}

/// Beads are narrow ellipses, a little over half a dot wide.
pub fn bead_width() -> f32 {
    style().dot * 0.6
}

/// Room left and right of the graph inside its margin.
const PAD_X: f32 = 12.;
/// What the mark says while it is being pulled.
const HISTORY_HINT: &str = "Keep scrolling";

/// Room on the left for the mark of older commits left out.
const OLDER_WIDTH: f32 = 110.;

/// Where the graph's first column starts.
fn left_edge(graph: &WorkflowGraph) -> f32 {
    match graph.older {
        0 => z(PAD_X),
        _ => z(PAD_X) + z(OLDER_WIDTH),
    }
}
const PAD_Y: f32 = 4.;
/// Label width estimates for the extra-small font: per character, and for a
/// tag's padding, edge and hide button.
const LABEL_CHAR: f32 = 7.;
const LABEL_EXTRA: f32 = 28.;
const LABEL_SPACING: f32 = 6.;
/// Room between a label's name and its stale note.
const NOTE_GAP: f32 = 5.;
const ROW_GAP: f32 = 24.;
const HIT: f32 = 20.;
const TAG_HEIGHT: f32 = 16.;
const TAG_GAP: f32 = 8.;
/// How far a worktree off the middle of a lane sits from its commit.
const DETACHED_OFFSET: f32 = 36.;
/// Room between a tip and its worktrees when more of them fork below.
const FORK_GAP: f32 = 22.;
/// Room between the graph and the worktree list.
const COLUMN_GAP: f32 = 24.;
const SYMBOL_GAP: f32 = 6.;
/// Room between a worktree's rectangle and what it frames, and how much more
/// each further clean worktree on the same commit takes.
const FRAME_PAD: f32 = 4.;
const FRAME_STEP: f32 = 3.;

pub struct Layout {
    /// Horizontal extent and vertical center of each node.
    pub nodes: Vec<(f32, f32, f32)>,
    /// Worktrees off a commit in the middle of a lane, on rows of their own.
    pub detached: Vec<usize>,
    /// The clean ones of them: frames around their commits, with no rail to
    /// their rows.
    pub framed: Vec<usize>,
    /// Where the worktree list starts.
    pub column: f32,
    /// Dashed leads to the list, one per row of worktrees: where each starts,
    /// its row, and its worktrees.
    pub leads: Vec<(f32, f32, Vec<usize>)>,
    /// Where each worktree's tag sits in the list; worktrees sharing a row
    /// sit side by side.
    pub list_x: Vec<Option<f32>>,
    /// Stashes, each on a row of its own off the commit it was made on.
    pub stashes: Vec<StashPlace>,
    /// Release lines' bars with what their merges brought, and the row
    /// under each where that runs.
    pub runs: Vec<(usize, f32)>,
    pub width: f32,
    pub height: f32,
}

/// A stash's or tag's place: like a short branch, forking from its commit.
pub struct StashPlace {
    /// The node of the commit it was made on, or is on.
    pub node: usize,
    pub name: String,
    /// A tag, not a stash.
    pub tag: bool,
    /// The center of a stash's mark; where a tag's label starts.
    pub x: f32,
    pub y: f32,
}

pub fn layout(graph: &WorkflowGraph, order: WorktreeOrder) -> Layout {
    let mut xs = topological(graph);
    // Branches stacked on others get lanes of their own, as stairs; the
    // layout's other lanes come after them.
    let (lane_of, step_from) = stair_lanes(graph);
    let base = step_from.len();
    let mut step_from = stack_lanes(graph, &lane_of, step_from);
    let worktrees = place_worktrees(graph, &lane_of, &mut xs);
    let lanes = Lanes::new(graph, lane_of, base, worktrees);
    let stash_x: Vec<f32> = lanes
        .stash_rows
        .iter()
        .map(|&(p, _, tag)| {
            let mark = if tag { 0. } else { symbol() / 2. };
            xs[p].1 + style().dot / 2. + z(FORK_GAP) + mark
        })
        .collect();
    lanes.step_own_rows(&mut step_from);
    let spans = lanes.spans(&xs, &stash_x);
    let sorted = lanes.sorted(&spans, &step_from, order);
    let ordered = lanes.stacked(sorted, &step_from);
    let (row_of, row_count) = lanes.rows_below(&ordered, &spans, &step_from);
    let (above_row, above_count) = lanes.rows_above(&spans);

    let shift = above_count as f32 * style().row_height;
    let above_y = |row: usize| {
        z(PAD_Y) + shift - (row + 1) as f32 * style().row_height + style().row_height / 2.
    };
    let row_y = |lane: usize| match above_row[lane] {
        Some(row) => above_y(row),
        None => {
            z(PAD_Y) + shift + row_of[lane] as f32 * style().row_height + style().row_height / 2.
        }
    };
    let nodes: Vec<(f32, f32, f32)> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, _)| (xs[i].0, xs[i].1, row_y(lanes.row(i))))
        .collect();
    let runs: Vec<(usize, f32)> = lanes
        .run_nodes
        .iter()
        .enumerate()
        .map(|(k, &i)| (i, row_y(lanes.run_lane(k))))
        .collect();
    let stashes: Vec<StashPlace> = lanes
        .stash_rows
        .iter()
        .enumerate()
        .map(|(k, (node, name, tag))| StashPlace {
            node: *node,
            name: name.clone(),
            tag: *tag,
            x: stash_x[k],
            y: row_y(lanes.stash_lane(k)),
        })
        .collect();
    let leads = lanes.leads(&xs, &nodes);
    let (column, list_x, list) = lanes.list(&xs, &spans, &leads);
    let Lanes { worktrees, .. } = lanes;
    Layout {
        nodes,
        detached: worktrees.detached,
        framed: worktrees.framed,
        column,
        leads,
        list_x,
        stashes,
        runs,
        width: column + list + z(PAD_X),
        height: z(PAD_Y) + shift + row_count as f32 * style().row_height,
    }
}

/// Which lanes step down from which, past the stairs: a branch growing off
/// another branch, not the main line, goes below it too, however its lane
/// came about, and so does one merged into another branch.
fn stack_lanes(
    graph: &WorkflowGraph,
    lane_of: &[usize],
    mut step_from: Vec<Option<usize>>,
) -> Vec<Option<usize>> {
    // A stack reads down. Work on a release line goes right under the line.
    for (i, node) in graph.nodes.iter().enumerate() {
        let lane = lane_of[i];
        let Some(&p) = node.parents.first() else {
            continue;
        };
        let first = node.kind != NodeKind::Uncommitted
            && lane_of[p] != lane
            && lane_of[p] != 0
            && step_from[lane].is_none();
        if first {
            step_from[lane] = Some(lane_of[p]);
        }
    }
    // A branch merged into another branch, not the main line, goes right
    // below that one too: it rises into it, crossing no row between.
    for (i, node) in graph.nodes.iter().enumerate() {
        let lane = lane_of[i];
        for &p in node.parents.iter().skip(1) {
            let merged = lane_of[p];
            if node.kind != NodeKind::Uncommitted
                && lane != 0
                && merged != 0
                && merged != lane
                && step_from[merged].is_none()
                && step_from[lane] != Some(merged)
                && !graph.nodes[p].channel
            {
                step_from[merged] = Some(lane);
            }
        }
    }
    step_from
}

/// Where each worktree goes, by its commit.
struct Worktrees {
    /// Commits something follows on their row: later commits, or a merge rail.
    followed: Vec<bool>,
    /// Changed worktrees right after their commit, by the commit.
    at_tip: Vec<Vec<usize>>,
    /// Worktrees off a commit in the middle of a lane, on rows of their own.
    detached: Vec<usize>,
    /// Clean worktrees: frames around their commits.
    framed: Vec<usize>,
}

/// Places the worktrees along their rows. A clean worktree is a frame
/// around its HEAD commit. A changed one is a square right after that
/// commit when nothing follows it; otherwise later commits or a merge rail
/// are in the way, so it branches off to a row of its own. A branch forking
/// off the commit goes to another row, so it is not in the way.
fn place_worktrees(graph: &WorkflowGraph, lane_of: &[usize], xs: &mut [(f32, f32)]) -> Worktrees {
    let mut followed = vec![false; graph.nodes.len()];
    for (i, node) in graph.nodes.iter().enumerate() {
        if node.kind == NodeKind::Uncommitted {
            continue;
        }
        for (k, &p) in node.parents.iter().enumerate() {
            // A merge's rail runs along the merged commit's row.
            if k > 0 || lane_of[p] == lane_of[i] {
                followed[p] = true;
            }
        }
    }
    // A frame's lead runs on the commit's own row, from the commit's labels
    // straight to the list.
    let mut worktrees = vec![Vec::new(); graph.nodes.len()];
    let mut detached = Vec::new();
    let mut framed = Vec::new();
    for (i, node) in graph.nodes.iter().enumerate() {
        if node.kind != NodeKind::Uncommitted {
            continue;
        }
        let parent = node.parents[0];
        // A clean one is always the frame, as `render` draws it. Of changed
        // ones at a tip, the first follows the commit on its row; any more
        // get rows of their own, so no two sit in one row.
        if (node.added, node.removed) == (0, 0) {
            xs[i] = xs[parent];
            framed.push(i);
        } else if !followed[parent] && worktrees[parent].is_empty() {
            worktrees[parent].push(i);
        } else {
            let x = xs[parent].1 + z(DETACHED_OFFSET);
            xs[i] = (x, x);
            detached.push(i);
        }
    }
    // Worktrees forking from a tip stand one under the other, past room
    // for the fork's curve.
    let forks = |parent: usize| {
        !followed[parent]
            && detached
                .iter()
                .any(|&w| graph.nodes[w].parents.first() == Some(&parent))
    };
    // A tip reads commit, its labels, then the work on it: the worktrees'
    // squares come after the branch they have checked out.
    for (parent, group) in worktrees.iter().enumerate() {
        let labels = labels_width(graph, &graph.nodes[parent]);
        let gap = match (labels > 0., forks(parent)) {
            (true, _) => z(TAG_GAP) + labels,
            (false, true) => z(FORK_GAP),
            (false, false) => z(SYMBOL_GAP),
        };
        for (k, &worktree) in group.iter().enumerate() {
            let x =
                xs[parent].1 + style().dot / 2. + gap + symbol() / 2. + k as f32 * symbol_step();
            xs[worktree] = (x, x);
        }
    }
    for &worktree in &detached {
        let parent = graph.nodes[worktree].parents[0];
        if let Some(&first) = worktrees[parent].first() {
            xs[worktree] = xs[first];
        }
    }
    Worktrees {
        followed,
        at_tip: worktrees,
        detached,
        framed,
    }
}

/// The layout's lanes, each laid out on a row: the graph's own, then, past
/// them, rows of their own for worktrees off the middle of a lane, for
/// stashes and tags, for leads of clean worktrees that rise, and for what
/// merges into release lines brought.
struct Lanes<'a> {
    graph: &'a WorkflowGraph,
    /// The graph lane of each node.
    lane_of: Vec<usize>,
    /// How many lanes the graph's own take; the rows of their own follow.
    base: usize,
    worktrees: Worktrees,
    /// Stashes and tags, each forking off its commit onto a row of its
    /// own, as short branches do: the commit, the name, and whether a tag.
    stash_rows: Vec<(usize, String, bool)>,
    /// For each of them on a line other than the main one, that line.
    stash_over: Vec<Option<usize>>,
    /// Clean worktrees whose leads rise to rows of their own.
    framed_up: Vec<usize>,
    /// Release lines' bars with what their merges brought.
    run_nodes: Vec<usize>,
}

impl<'a> Lanes<'a> {
    fn new(
        graph: &'a WorkflowGraph,
        lane_of: Vec<usize>,
        base: usize,
        worktrees: Worktrees,
    ) -> Self {
        // Lanes span from their first edge to their last tag, or to the worktree
        // list for rows with a worktree's dashed line. The main lane keeps the top
        // row; other lanes share rows where they do not overlap.
        // Worktrees off a commit with something after it get layout lanes of their
        // own, past the graph's lanes, so their rows never hold their commit.
        // Stashes fork off their commits onto rows of their own too, as short
        // branches do; so do tags, off the main line, which they would break.
        let stash_rows: Vec<(usize, String, bool)> = graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.kind != NodeKind::Uncommitted)
            .flat_map(|(i, node)| {
                let stashes = node
                    .stashes
                    .iter()
                    .map(move |name| (i, name.clone(), false));
                stashes.chain(node.tags.iter().map(move |name| (i, name.clone(), true)))
            })
            .collect();
        // Clean worktrees on a commit with history after it: their frames stay
        // on the commit, but their leads rise to rows of their own above the
        // main row, not along the commit's row past later commits and their
        // labels, which would read as if the worktree were on them.
        // Only what goes on along the commit's own row counts: branches forking
        // off it go elsewhere, so the lead along the row passes none of them.
        let mut continued = vec![false; graph.nodes.len()];
        for (i, node) in graph.nodes.iter().enumerate() {
            if node.kind == NodeKind::Uncommitted {
                continue;
            }
            for &p in &node.parents {
                if lane_of[p] == lane_of[i] {
                    continued[p] = true;
                }
            }
        }
        // A detached one on the main line has no branch to start from: its
        // lead leaves the commit for a row of its own. At the tip of a branch
        // of no name, it leads on along that branch's row, which goes where
        // the lead would.
        let framed_up: Vec<usize> = worktrees
            .framed
            .iter()
            .copied()
            .filter(|&w| {
                let commit = graph.nodes[w].parents[0];
                continued[commit] || graph.nodes[w].branch.is_none() && lane_of[commit] == 0
            })
            .collect();
        // What merges into a release line brought runs on a row of its own
        // right under the line.
        let run_nodes: Vec<usize> = graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.kind != NodeKind::Uncommitted)
            .filter(|(_, node)| release_layout(graph, node).is_some())
            .map(|(i, _)| i)
            .collect();
        // A stash or tag on a line other than the main one gets a row of its own right
        // above that line's, below the rest: going up from it, it crosses no
        // other row. Stashes on the main line go up above it.
        let stash_over: Vec<Option<usize>> = stash_rows
            .iter()
            .map(|&(parent, _, _)| (lane_of[parent] != 0).then_some(lane_of[parent]))
            .collect();
        Self {
            graph,
            lane_of,
            base,
            worktrees,
            stash_rows,
            stash_over,
            framed_up,
            run_nodes,
        }
    }

    fn count(&self) -> usize {
        self.base
            + self.worktrees.detached.len()
            + self.stash_rows.len()
            + self.framed_up.len()
            + self.run_nodes.len()
    }

    /// The lane of a worktree off the middle of a lane.
    fn own_lane(&self, worktree: usize) -> usize {
        let detached = &self.worktrees.detached;
        self.base + detached.iter().position(|&w| w == worktree).unwrap_or(0)
    }

    /// The lane of the `k`th stash or tag.
    fn stash_lane(&self, k: usize) -> usize {
        self.base + self.worktrees.detached.len() + k
    }

    /// The lane of a clean worktree's rising lead.
    fn framed_lane(&self, worktree: usize) -> usize {
        self.base
            + self.worktrees.detached.len()
            + self.stash_rows.len()
            + self
                .framed_up
                .iter()
                .position(|&w| w == worktree)
                .unwrap_or(0)
    }

    /// The lane of what the `k`th release line's merges brought.
    fn run_lane(&self, k: usize) -> usize {
        self.base + self.worktrees.detached.len() + self.stash_rows.len() + self.framed_up.len() + k
    }

    /// A worktree off the middle of the main line goes up; off another line,
    /// down, a merged one's too: going up it would cross the main row. Without
    /// the main line's history known, every one goes up.
    fn goes_up(&self, worktree: usize) -> bool {
        let commit = self.graph.nodes[worktree].parents[0];
        self.worktrees.followed[commit]
            && self
                .graph
                .on_main
                .get(commit)
                .is_none_or(|&on| on && self.lane_of[commit] == 0)
    }

    /// Whether the `k`th worktree off the middle of a lane goes up.
    fn mid_lane(&self, k: usize) -> bool {
        self.goes_up(self.worktrees.detached[k])
    }

    /// The layout lane whose row a node sits in: a worktree's commit's, or
    /// one of its own when detached.
    fn row(&self, i: usize) -> usize {
        let node = &self.graph.nodes[i];
        match node.kind {
            NodeKind::Uncommitted if self.worktrees.detached.contains(&i) => self.own_lane(i),
            NodeKind::Uncommitted if self.framed_up.contains(&i) => self.framed_lane(i),
            NodeKind::Uncommitted => self.lane_of[node.parents[0]],
            _ => self.lane_of[i],
        }
    }

    /// The rows of their own that step down from a line: what a release
    /// line's merges brought, and a worktree off the middle of a line other
    /// than the main one, right under it, as a stair does, crossing no
    /// other row.
    fn step_own_rows(&self, step_from: &mut Vec<Option<usize>>) {
        step_from.resize(self.count(), None);
        for (k, &i) in self.run_nodes.iter().enumerate() {
            step_from[self.run_lane(k)] = Some(self.lane_of[i]);
        }
        for (&worktree, lane) in self
            .worktrees
            .detached
            .iter()
            .zip(self.base..)
            .chain(self.framed_up.iter().map(|w| (w, self.framed_lane(*w))))
        {
            let commit = self.graph.nodes[worktree].parents[0];
            if !self.goes_up(worktree) && self.lane_of[commit] != 0 {
                step_from[lane] = Some(self.lane_of[commit]);
            }
        }
    }

    /// Each lane's stretch along its row, from its first edge to its last
    /// label; one leading to the worktree list runs on without end.
    fn spans(&self, xs: &[(f32, f32)], stash_x: &[f32]) -> Vec<Option<(f32, f32)>> {
        let graph = self.graph;
        let lane_of = &self.lane_of;
        let mut spans: Vec<Option<(f32, f32)>> = vec![None; self.count()];
        let widen = |spans: &mut Vec<Option<(f32, f32)>>, lane: usize, start: f32, end: f32| {
            let span = spans[lane].get_or_insert((start, end));
            *span = (span.0.min(start), span.1.max(end));
        };
        for &worktree in &self.worktrees.detached {
            let start = xs[graph.nodes[worktree].parents[0]].1;
            widen(&mut spans, self.own_lane(worktree), start, f32::INFINITY);
        }
        for &worktree in &self.framed_up {
            let start = xs[graph.nodes[worktree].parents[0]].1;
            widen(&mut spans, self.framed_lane(worktree), start, f32::INFINITY);
        }
        for (k, &i) in self.run_nodes.iter().enumerate() {
            widen(&mut spans, self.run_lane(k), xs[i].0, xs[i].1);
        }
        for (k, (parent, name, tag)) in self.stash_rows.iter().enumerate() {
            let mark = if *tag { 0. } else { symbol() / 2. + z(TAG_GAP) };
            let end = stash_x[k] + mark + label_width(name);
            widen(&mut spans, self.stash_lane(k), xs[*parent].1, end);
        }
        for (i, node) in graph.nodes.iter().enumerate() {
            if node.kind == NodeKind::Uncommitted {
                continue;
            }
            // A rail from another lane's commit drops at that commit and turns
            // into this row a curve later; one into another lane's leaves this
            // row a curve before. So a branch merged into a commit and one
            // forking from it can share a row.
            let curve = style().curve;
            let start = node
                .parents
                .iter()
                .map(|&p| match lane_of[p] == lane_of[i] {
                    true => xs[p].1,
                    false => xs[p].1 + curve,
                })
                .fold(xs[i].0, f32::min);
            let leads_on = !self.worktrees.at_tip[i].is_empty()
                || self
                    .worktrees
                    .framed
                    .iter()
                    .any(|&w| graph.nodes[w].parents[0] == i && !self.framed_up.contains(&w));
            let end = match leads_on {
                false => tags_start(i, xs) + labels_width(graph, node),
                true => f32::INFINITY,
            };
            widen(&mut spans, lane_of[i], start, end);
            // A merge rail runs in the merged lane's row up to the merge.
            for &p in node.parents.iter().skip(1) {
                if let Some(span) = &mut spans[lane_of[p]] {
                    span.1 = span.1.max(xs[i].0 - curve);
                }
            }
        }
        spans
    }

    /// The lanes that go below the main row, with their spans, in the
    /// order they are placed down from it.
    fn sorted(
        &self,
        spans: &[Option<(f32, f32)>],
        step_from: &[Option<usize>],
        order: WorktreeOrder,
    ) -> Vec<(usize, (f32, f32))> {
        let graph = self.graph;
        let lane_of = &self.lane_of;
        let lane_count = self.count();
        // Lanes forking from or merging into the main lane sit closest to it, merged
        // branches first, then branches with names; other lanes come after.
        let mut touches_main = vec![false; lane_count];
        let mut named = vec![false; lane_count];
        // Lanes that come back into the main lane, merged.
        let mut returns = vec![false; lane_count];
        for (i, node) in graph.nodes.iter().enumerate() {
            if node.kind == NodeKind::Uncommitted {
                match self.worktrees.detached.contains(&i) {
                    true => {
                        named[self.own_lane(i)] = true;
                        if graph.nodes[node.parents[0]].lane == 0 {
                            touches_main[self.own_lane(i)] = true;
                        }
                    }
                    false => named[lane_of[node.parents[0]]] = true,
                }
                continue;
            }
            named[lane_of[i]] |= !node.refs.is_empty();
            for &p in &node.parents {
                match (lane_of[i], lane_of[p]) {
                    (0, 0) => {}
                    (0, lane) => {
                        touches_main[lane] = true;
                        returns[lane] = true;
                    }
                    (lane, 0) => touches_main[lane] = true,
                    _ => {}
                }
            }
        }
        // Rows of worktrees off the middle of the main line, and stash rows,
        // are placed apart, above the main row. Worktrees off the middle of
        // another line stay below, near it: going up they would cross every
        // row between; so do worktrees stacked under another at a tip.
        let base = self.base;
        let stash_lane0 = self.stash_lane(0);
        let mut lanes: Vec<(usize, (f32, f32))> = (1..stash_lane0)
            .filter(|&lane| !(base..stash_lane0).contains(&lane) || { !self.mid_lane(lane - base) })
            .chain(
                self.framed_up
                    .iter()
                    .filter(|&&w| !self.goes_up(w))
                    .map(|&w| self.framed_lane(w)),
            )
            .chain(
                (0..self.stash_rows.len())
                    .filter(|&k| self.stash_over[k].is_some())
                    .map(|k| self.stash_lane(k)),
            )
            .chain((0..self.run_nodes.len()).map(|k| self.run_lane(k)))
            .filter_map(|lane| Some((lane, spans[lane]?)))
            .collect();
        // Worktree rows come right after merged branches, newest first by the chosen
        // commit; other lanes follow by where they start.
        let mut times: Vec<Option<(i64, i64)>> = vec![None; lane_count];
        for (i, node) in graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind != NodeKind::Uncommitted)
        {
            let time = times[lane_of[i]].get_or_insert((node.first_time, node.last_time));
            *time = (time.0.min(node.first_time), time.1.max(node.last_time));
        }
        for (i, node) in graph.nodes.iter().enumerate() {
            if node.kind != NodeKind::Uncommitted {
                continue;
            }
            let parent = &graph.nodes[node.parents[0]];
            let lane = self.row(i);
            times[lane].get_or_insert((parent.last_time, parent.last_time));
        }

        let time = |lane: usize| {
            let (first, last) = times[lane].unwrap_or_default();
            match order {
                WorktreeOrder::ForkPoint | WorktreeOrder::LastCommit => last,
                WorktreeOrder::FirstCommit => first,
            }
        };
        // Merged branches come first, named or not: their way back to the main
        // row then crosses no other row. Branches come next, checked out in a
        // worktree or not, so a checkout leaves the rows where they were.
        // A lane that runs on to the list, a worktree's or a branch's lead,
        // crosses the rows under it all the way: the later it starts, the
        // nearer its line it goes, so the way down to one starting later
        // crosses none of them, merged or not.
        // A worktree's lead on a row of its own, stepping down from the
        // branch's, counts as the branch's.
        let runs_on = |lane: usize| spans[lane].is_some_and(|(_, end)| end.is_infinite());
        let leads = |lane: usize| {
            runs_on(lane)
                || (0..lane_count).any(|l| step_from.get(l) == Some(&Some(lane)) && runs_on(l))
        };
        let group = |lane: usize| match (touches_main[lane], named[lane]) {
            (true, _) if returns[lane] && !leads(lane) => 0,
            (true, false) => 0,
            (true, true) => 1,
            (false, _) if leads(lane) => 2,
            (false, _) => 3,
        };
        // A lane's name, by the refs at its newest node, to keep lanes the rest
        // can't tell apart in a set order.
        let mut names: Vec<Option<(i64, &str)>> = vec![None; lane_count];
        for (i, node) in graph.nodes.iter().enumerate() {
            if node.kind == NodeKind::Uncommitted {
                continue;
            }
            if let Some(name) = node.refs.first() {
                let lane = lane_of[i];
                if names[lane].is_none_or(|(time, _)| node.last_time > time) {
                    names[lane] = Some((node.last_time, name.as_str()));
                }
            }
        }
        // Lanes alike in all else: the latest work first, then by name.
        let tie = |a: usize, b: usize| {
            let last = |lane: usize| times[lane].map_or(0, |(_, last)| last);
            last(b)
                .cmp(&last(a))
                .then_with(|| names[a].map(|(_, n)| n).cmp(&names[b].map(|(_, n)| n)))
        };
        lanes.sort_by(|&(a, a_span), &(b, b_span)| {
            group(a)
                .cmp(&group(b))
                .then_with(|| match (group(a), order) {
                    // A row that starts further left goes further down: rows above
                    // it start later, so its way down passes none of them.
                    // Merged first where alike: its way back up then crosses
                    // no row of one starting with it.
                    (1, WorktreeOrder::ForkPoint) => b_span
                        .0
                        .total_cmp(&a_span.0)
                        .then_with(|| returns[b].cmp(&returns[a]))
                        .then_with(|| time(b).cmp(&time(a))),
                    (1, _) => returns[b]
                        .cmp(&returns[a])
                        .then_with(|| time(b).cmp(&time(a))),
                    (2, _) => b_span
                        .0
                        .total_cmp(&a_span.0)
                        .then_with(|| time(b).cmp(&time(a))),
                    // Off the main row and back: the one that ends first nearest
                    // it, so a lane inside another's run crosses it neither going
                    // out nor coming back.
                    (0, _) if returns[a] || returns[b] => a_span
                        .1
                        .total_cmp(&b_span.1)
                        .then_with(|| a_span.0.total_cmp(&b_span.0)),
                    // Off it for good: where it ends crosses nothing. One that
                    // starts further left goes further down, its way down
                    // passing no row above.
                    (0, _) => b_span.0.total_cmp(&a_span.0),
                    _ => a_span.0.total_cmp(&b_span.0),
                })
                .then_with(|| tie(a, b))
        });
        lanes
    }

    /// The sorted lanes with each stack in whole: each lane right after the
    /// one it steps down from, whatever its own place in the order, so it
    /// knows that one's row and no other lane comes between; and each stash
    /// or tag off a line right before that line.
    fn stacked(
        &self,
        lanes: Vec<(usize, (f32, f32))>,
        step_from: &[Option<usize>],
    ) -> Vec<(usize, (f32, f32))> {
        let in_order: Vec<usize> = lanes.iter().map(|&(lane, _)| lane).collect();
        let parent_of = |lane: usize| {
            step_from
                .get(lane)
                .copied()
                .flatten()
                .filter(|from| in_order.contains(from))
        };
        let mut ordered: Vec<(usize, (f32, f32))> = Vec::with_capacity(lanes.len());
        let mut stack: Vec<usize> = Vec::new();
        for &(root, _) in lanes.iter().filter(|&&(lane, _)| parent_of(lane).is_none()) {
            stack.push(root);
            while let Some(lane) = stack.pop() {
                if let Some(&found) = lanes.iter().find(|&&(l, _)| l == lane) {
                    ordered.push(found);
                }
                // Children in the order's own order, the first on top.
                let children: Vec<usize> = in_order
                    .iter()
                    .copied()
                    .filter(|&child| parent_of(child) == Some(lane))
                    .collect();
                stack.extend(children.into_iter().rev());
            }
        }
        // Any left, as a cycle would leave them, keep their place.
        for &(lane, span) in &lanes {
            if !ordered.iter().any(|&(l, _)| l == lane) {
                ordered.push((lane, span));
            }
        }
        // Each such stash goes right before its line, so it takes the row above
        // the line's and the line the one under it.
        for (k, over) in self.stash_over.iter().enumerate() {
            let Some(line) = *over else {
                continue;
            };
            let lane = self.stash_lane(k);
            let Some(at) = ordered.iter().position(|&(l, _)| l == lane) else {
                continue;
            };
            let stash = ordered.remove(at);
            let to = ordered
                .iter()
                .position(|&(l, _)| l == line)
                .unwrap_or(ordered.len());
            ordered.insert(to, stash);
        }
        ordered
    }

    /// Places the lanes in rows from the main one down: each takes the
    /// first row with a free stretch for it; a stair, one below the lane it
    /// steps down from. The row of each lane, and how many rows there are.
    fn rows_below(
        &self,
        ordered: &[(usize, (f32, f32))],
        spans: &[Option<(f32, f32)>],
        step_from: &[Option<usize>],
    ) -> (Vec<usize>, usize) {
        let mut row_of = vec![0; self.count()];
        let mut rows: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
        let stash_of_lane = |lane: usize| {
            (0..self.stash_rows.len())
                .find(|&k| self.stash_lane(k) == lane)
                .and_then(|k| self.stash_over[k])
        };
        let fits = |row: &[(f32, f32)], (start, end): (f32, f32)| {
            row.iter()
                .all(|&(s, e)| end + z(ROW_GAP) < s || e + z(ROW_GAP) < start)
        };
        let placed: Vec<usize> = ordered.iter().map(|&(lane, _)| lane).collect();
        for &(lane, span) in ordered {
            // A stash or tag off the main line goes in with its line, below.
            if stash_of_lane(lane).is_some_and(|line| placed.contains(&line)) {
                continue;
            }
            let stepped = |lane: usize| {
                step_from
                    .get(lane)
                    .copied()
                    .flatten()
                    .map_or(1, |from| row_of[from] + 1)
            };
            // The line's stashes and tags, packed into rows of their own, the
            // first right above the line.
            let mut tags: Vec<Vec<(usize, (f32, f32))>> = Vec::new();
            if stash_of_lane(lane).is_none() {
                let mut own: Vec<(usize, (f32, f32))> = (0..self.stash_rows.len())
                    .filter(|&k| self.stash_over[k] == Some(lane))
                    .filter_map(|k| Some((self.stash_lane(k), spans[self.stash_lane(k)]?)))
                    .collect();
                own.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
                for tag in own {
                    match tags.iter().position(|row| {
                        let spans: Vec<(f32, f32)> = row.iter().map(|&(_, span)| span).collect();
                        fits(&spans, tag.1)
                    }) {
                        Some(row) => tags[row].push(tag),
                        None => tags.push(vec![tag]),
                    }
                }
            }
            // The line and its tags as one block, so nothing comes between: the
            // first row from which all of it has room.
            let t = tags.len();
            let free_at = |row: usize, spans: &[(f32, f32)]| {
                rows.get(row)
                    .is_none_or(|have| spans.iter().all(|&span| fits(have, span)))
            };
            let top = (stepped(lane).max(1)..)
                .find(|&top| {
                    (0..t).all(|j| {
                        let spans: Vec<(f32, f32)> = tags[j].iter().map(|&(_, s)| s).collect();
                        free_at(top + t - 1 - j, &spans)
                    }) && free_at(top + t, &[span])
                })
                .unwrap_or(rows.len());
            if rows.len() <= top + t {
                rows.resize(top + t + 1, Vec::new());
            }
            for (j, row) in tags.iter().enumerate() {
                for &(tag, tag_span) in row {
                    rows[top + t - 1 - j].push(tag_span);
                    row_of[tag] = top + t - 1 - j;
                }
            }
            rows[top + t].push(span);
            row_of[lane] = top + t;
        }
        (row_of, rows.len())
    }

    /// Places the lanes that go up from the main row. Branches go down
    /// from it; stashes, set-aside work rather than history, go up: each
    /// takes the first row above with room for it, the nearest first.
    /// Worktrees on a commit with something after it go up too, as stashes
    /// do: they are where work stands, off the history, not a branch of it.
    /// The row that ends first comes nearest the main row, as below it: a
    /// stash, ending at its label, sits under a worktree whose lead runs on
    /// to the list, so the stash's way up crosses no worktree's lead.
    /// The row above of each lane that goes up, and how many rows there are.
    fn rows_above(&self, spans: &[Option<(f32, f32)>]) -> (Vec<Option<usize>>, usize) {
        let mut above: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut above_row: Vec<Option<usize>> = vec![None; self.count()];
        let mut up: Vec<(usize, (f32, f32))> = (0..self.worktrees.detached.len())
            .filter(|&k| self.mid_lane(k))
            .map(|k| self.base + k)
            .chain(
                self.framed_up
                    .iter()
                    .filter(|&&w| self.goes_up(w))
                    .map(|&w| self.framed_lane(w)),
            )
            .chain(
                (0..self.stash_rows.len())
                    .filter(|&k| self.stash_over[k].is_none())
                    .map(|k| self.stash_lane(k)),
            )
            .filter_map(|lane| Some((lane, spans[lane]?)))
            .collect();
        up.sort_by(|a, b| a.1.1.total_cmp(&b.1.1).then(a.1.0.total_cmp(&b.1.0)));
        for (lane, (start, end)) in up {
            let free = |row: &Vec<(f32, f32)>| {
                row.iter()
                    .all(|&(s, e)| end + z(ROW_GAP) < s || e + z(ROW_GAP) < start)
            };
            let row = match above.iter().position(free) {
                Some(row) => row,
                None => {
                    above.push(Vec::new());
                    above.len() - 1
                }
            };
            above[row].push((start, end));
            above_row[lane] = Some(row);
        }
        (above_row, above.len())
    }

    /// The dashed leads to the worktree list, one a row. A row of squares
    /// after a commit gets one lead, from the commit; a worktree on a row
    /// of its own starts at its square.
    fn leads(&self, xs: &[(f32, f32)], nodes: &[(f32, f32, f32)]) -> Vec<(f32, f32, Vec<usize>)> {
        let graph = self.graph;
        let mut leads: Vec<(f32, f32, Vec<usize>)> = Vec::new();
        for (parent, group) in self.worktrees.at_tip.iter().enumerate() {
            // From the commit, under its squares and labels, which hide it, so it
            // shows right where they end.
            if !group.is_empty() {
                let from = xs[parent].1 + style().dot / 2.;
                leads.push((from, nodes[parent].2, group.clone()));
            }
        }
        for &worktree in &self.worktrees.detached {
            leads.push((
                xs[worktree].1 + symbol() / 2. + z(3.),
                nodes[worktree].2,
                vec![worktree],
            ));
        }
        // A framed worktree's lead leaves its commit and runs under the commit's
        // labels, which hide it, so it shows right where they end, however wide
        // they turn out.
        for &worktree in &self.worktrees.framed {
            let parent = graph.nodes[worktree].parents[0];
            match self.framed_up.contains(&worktree) {
                // On a row of its own: from past the way off the frame.
                true => {
                    let from = xs[parent].1 + style().dot / 2. + z(FORK_GAP);
                    leads.push((from, nodes[worktree].2, vec![worktree]));
                }
                false => {
                    let from = xs[parent].1 + style().dot / 2.;
                    leads.push((from, nodes[parent].2, vec![worktree]));
                }
            }
        }
        // Leads on one row merge into one, from its leftmost start, and their
        // worktrees share the row of the list, in the order their leads start.
        leads.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
        let mut merged: Vec<(f32, f32, Vec<usize>)> = Vec::new();
        for (from, y, group) in leads {
            match merged.last_mut() {
                Some(last) if last.1 == y => last.2.extend(group),
                _ => merged.push((from, y, group)),
            }
        }
        merged
    }

    /// The worktree list: where it starts, past the labels of the commits
    /// the leads leave; where each worktree's tag sits in it; and how wide
    /// it is.
    fn list(
        &self,
        xs: &[(f32, f32)],
        spans: &[Option<(f32, f32)>],
        leads: &[(f32, f32, Vec<usize>)],
    ) -> (f32, Vec<Option<f32>>, f32) {
        let graph = self.graph;
        let detached = &self.worktrees.detached;
        let labels_end = self
            .worktrees
            .at_tip
            .iter()
            .enumerate()
            .filter(|(_, group)| !group.is_empty())
            .map(|(parent, _)| parent)
            .chain(
                self.worktrees
                    .framed
                    .iter()
                    .map(|&w| graph.nodes[w].parents[0]),
            )
            .map(|parent| tags_start(parent, xs) + labels_width(graph, &graph.nodes[parent]));
        let own_labels_end = detached.iter().filter_map(|&w| {
            let name = own_row_branch(graph, detached, w)?;
            Some(
                xs[w].1
                    + symbol() / 2.
                    + z(TAG_GAP)
                    + label_width(name)
                    + extras_width(graph, name),
            )
        });
        let right = spans
            .iter()
            .flatten()
            .map(|span| span.1)
            .chain(own_labels_end)
            .filter(|end| end.is_finite())
            .chain(xs.iter().map(|x| x.1 + symbol()))
            .chain(leads.iter().map(|lead| lead.0))
            .chain(labels_end)
            .fold(0., f32::max);
        let column = right + z(COLUMN_GAP);
        let mut list_x = vec![None; graph.nodes.len()];
        let mut list = 0.;
        for (_, _, group) in leads {
            let mut x = 0.;
            for &worktree in group {
                list_x[worktree] = Some(column + x);
                let node = &graph.nodes[worktree];
                // Its branch's standing shows on the branch's own label.
                x += label_width(&worktree_label(node, WorktreeNames::Folder)) + z(AGE_WIDTH);
            }
            list = f32::max(list, x);
        }
        (column, list_x, list)
    }
}

/// The branch a worktree on a row of its own has checked out: its label
/// sits on that row, not on its commit's.
fn own_row_branch<'a>(
    graph: &'a WorkflowGraph,
    detached: &[usize],
    worktree: usize,
) -> Option<&'a str> {
    detached
        .contains(&worktree)
        .then(|| graph.nodes[worktree].branch.as_deref())
        .flatten()
}

/// A filled diamond of `size` points, drawn as an image: GPUI turns no box.
fn diamond(color: Hsla, size: f32) -> impl IntoElement {
    let rgba = gpui::Rgba::from(color);
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 16 16"><path d="M8 1 L15 8 L8 15 L1 8 Z" fill="rgb({},{},{})" fill-opacity="{}"/></svg>"#,
        (rgba.r * 255.) as u8,
        (rgba.g * 255.) as u8,
        (rgba.b * 255.) as u8,
        rgba.a,
    );
    gpui::img(std::sync::Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Svg,
        svg.into_bytes(),
    )))
    .flex_none()
    .size(px(size))
}

/// Where the tags of a node start: after its worktree symbols, if any.
fn tags_start(node: usize, xs: &[(f32, f32)]) -> f32 {
    xs[node].1 + style().dot / 2. + z(TAG_GAP)
}

/// Where commit `k` of a node is drawn, from side to side, of nodes as laid
/// out: at its own place on a release line, else spread evenly between the
/// bar's ends, as its beads stand for its commits.
pub fn commit_x(graph: &WorkflowGraph, nodes: &[(f32, f32, f32)], node: usize, k: usize) -> f32 {
    let (start, end, _) = nodes[node];
    if let Some((places, _)) = release_layout(graph, &graph.nodes[node])
        && let Some(&place) = places.get(k)
    {
        return start + place;
    }
    match graph.nodes[node].commits.len() {
        0 | 1 => start,
        count => start + (end - start) * k as f32 / (count - 1) as f32,
    }
}

/// How wide a label is, roughly, with the room after it.
fn label_width(name: &str) -> f32 {
    name.chars().count() as f32 * z(LABEL_CHAR) + z(LABEL_EXTRA) + z(LABEL_SPACING)
}

/// A remote branch at the same commit as its local one: that one's dot
/// stands for it, with no label of its own.
fn beside_local(graph: &WorkflowGraph, node: &GraphNode, name: &str) -> bool {
    graph.branches.iter().any(|b| b.name == name && b.remote)
        && partner(graph, name).is_some_and(|local| node.refs.contains(&local))
}

/// How wide a node's labels are, roughly, so nothing is drawn over them.
fn labels_width(graph: &WorkflowGraph, node: &GraphNode) -> f32 {
    let shown: Vec<&String> = node
        .refs
        .iter()
        .filter(|name| !beside_local(graph, node, name))
        .collect();
    let notes: f32 = shown.iter().map(|name| extras_width(graph, name)).sum();
    shown.into_iter().map(|name| label_width(name)).sum::<f32>() + notes
}

/// Why a branch looks left behind, as its labels say it: `merged · idle 30d`.
/// Idle counts from its last commit, against the days set in Settings.
pub fn stale_note(graph: &WorkflowGraph, name: &str) -> Option<String> {
    let branch = graph.branches.iter().find(|branch| branch.name == name)?;
    let mut reasons = branch.stale.clone();
    if let Some(days) = idle_days(graph, branch) {
        reasons.push(format!("idle {days}d"));
    }
    (!reasons.is_empty()).then(|| reasons.join(" · "))
}

/// How many days a branch has sat idle, from its last commit, once that
/// reaches the days set in Settings; none for live work: a branch busy in
/// a worktree, a remote one, or the main one.
fn idle_days(graph: &WorkflowGraph, branch: &wtf_core::Branch) -> Option<i64> {
    let days = (crate::repo_view::now_seconds() - branch.time) / 86_400;
    let live = branch.busy || branch.remote || branch.name == graph.main;
    let limit = graph
        .idle_days
        .unwrap_or(crate::preferences::DEFAULT_IDLE_DAYS);
    (!live && branch.time > 0 && days >= i64::from(limit)).then_some(days)
}

/// How far a local branch is from its upstream, as its labels say it:
/// `↑2 ↓1`; nothing when in step, or when Settings turn badges off.
pub fn sync_badge(graph: &WorkflowGraph, name: &str) -> Option<String> {
    if !crate::preferences::sync_badges() {
        return None;
    }
    let branch = graph
        .branches
        .iter()
        .find(|branch| branch.name == name && !branch.remote)?;
    // Diverged, by what the commits are: rewritten, new, and lost to a
    // force-push; those from the main branch are not the branch's own.
    let counts = match branch.divergence {
        Some(d) => vec![("↻", d.rewritten), ("↑", d.new), ("↓", d.lost)],
        None => vec![("↑", branch.ahead), ("↓", branch.behind)],
    };
    let parts: Vec<String> = counts
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(arrow, count)| format!("{arrow}{count}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// What a diverged branch's badge stands for, in words: how it differs
/// from its upstream, and what a push does to that.
pub fn sync_tip(graph: &WorkflowGraph, name: &str) -> Option<String> {
    let branch = graph
        .branches
        .iter()
        .find(|branch| branch.name == name && !branch.remote)?;
    let d = branch.divergence?;
    let upstream = branch.upstream.as_deref()?;
    let mut parts = Vec::new();
    if d.rewritten > 0 {
        parts.push(format!("{} rewritten", d.rewritten));
    }
    if d.new > 0 {
        parts.push(format!("{} new", d.new));
    }
    if d.from_main > 0 {
        parts.push(format!("{} from {}", d.from_main, graph.main));
    }
    let lead = match d.rewritten > 0 && d.from_main > 0 {
        true => format!("Rebased onto {}", graph.main),
        false => format!("Apart from {upstream}"),
    };
    let push = match force_push_loss(branch) {
        Some(words) => format!("A force-push {words}."),
        None => {
            let remote = upstream
                .split_once('/')
                .map_or("origin", |(remote, _)| remote);
            format!("A push goes to {remote}/{name}; {upstream} stays as it is.")
        }
    };
    Some(format!("{lead}: {}. {push}", parts.join(", ")))
}

/// What a force-push of a diverged branch does to its upstream, as "loses
/// nothing on origin/fix"; none when the branch pushes to its own name, as
/// one tracking an upstream of another name does, leaving that alone.
pub fn force_push_loss(branch: &wtf_core::Branch) -> Option<String> {
    let d = branch.divergence?;
    let upstream = branch.upstream.as_deref()?;
    let (_, name) = upstream.split_once('/')?;
    if name != branch.name {
        return None;
    }
    Some(match d.lost {
        0 => format!("loses nothing on {upstream}"),
        1 => format!("drops 1 commit only {upstream} has"),
        n => format!("drops {n} commits only {upstream} has"),
    })
}

/// How much a stale note widens its label, roughly.
fn note_width(note: &str) -> f32 {
    note.chars().count() as f32 * z(LABEL_CHAR) + z(NOTE_GAP)
}

/// How much a branch's remote dot, its counts and its idle age widen its
/// label.
fn extras_width(graph: &WorkflowGraph, name: &str) -> f32 {
    let cloud = z(CLOUD.0) + z(NOTE_GAP);
    let remote = match remote_of(graph, name) {
        Some(Remote::Local) | None => 0.,
        Some(Remote::Apart(counts)) => cloud + note_width(&counts),
        Some(Remote::InStep | Remote::Gone) => cloud,
    };
    remote + idle_age(graph, name).map_or(0., |age| note_width(&age))
}

/// Where a local branch stands against the remote, as the cloud after its
/// label shows it.
#[derive(Clone, PartialEq, Debug)]
enum Remote {
    /// On the remote, at the same commit: a cloud.
    InStep,
    /// Ahead or behind it, by the counts: a cloud and `↑2 ↓1`.
    Apart(String),
    /// Never pushed: no cloud.
    Local,
    /// Its remote branch is gone, as after a merged pull request: a red
    /// cloud, struck out.
    Gone,
}

/// A local branch's remote standing; none for a remote branch.
fn remote_of(graph: &WorkflowGraph, name: &str) -> Option<Remote> {
    let branch = graph
        .branches
        .iter()
        .find(|branch| branch.name == name && !branch.remote)?;
    if branch.stale.iter().any(|reason| reason == "remote gone") {
        return Some(Remote::Gone);
    }
    // A remote branch of the same name, `origin/<name>`.
    let pushed = branch.upstream.is_some()
        || graph.branches.iter().any(|other| {
            other.remote
                && other
                    .name
                    .strip_suffix(name)
                    .is_some_and(|remote| remote.ends_with('/'))
        });
    if !pushed {
        return Some(Remote::Local);
    }
    Some(match sync_badge(graph, name) {
        Some(counts) => Remote::Apart(counts),
        None => Remote::InStep,
    })
}

/// How long a branch has sat idle, short, as `40d`: from its last commit,
/// against the days set in Settings; none for live work.
fn idle_age(graph: &WorkflowGraph, name: &str) -> Option<String> {
    let branch = graph.branches.iter().find(|branch| branch.name == name)?;
    idle_days(graph, branch).map(|days| format!("{days}d"))
}

/// The cloud after a local branch's label: there when the branch is on
/// the remote, struck out in red when its remote branch is gone, none when
/// it was never pushed.
fn remote_cloud(remote: &Remote, color: Hsla, theme: &Theme) -> Option<gpui::Div> {
    let (color, struck) = match remote {
        Remote::InStep | Remote::Apart(_) => (color, false),
        Remote::Gone => (theme.error, true),
        Remote::Local => return None,
    };
    Some(
        div()
            .flex_none()
            .w(px(z(CLOUD.0)))
            .h(px(z(CLOUD.1)))
            .ml(px(z(NOTE_GAP)))
            .child(cloud(color, struck)),
    )
}

/// A cloud's size, and how wide its stroke is.
const CLOUD: (f32, f32) = (14., 10.5);
const CLOUD_STROKE: f32 = 1.3;

/// An outlined cloud filling its box, `struck` through.
fn cloud(color: Hsla, struck: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // Drawn in a 16 by 12 box, scaled to the one given.
            let (sx, sy) = (
                f32::from(bounds.size.width) / 16.,
                f32::from(bounds.size.height) / 12.,
            );
            let at = |x: f32, y: f32| bounds.origin + point(px(x * sx), px(y * sy));
            let mut path = PathBuilder::stroke(px(z(CLOUD_STROKE)));
            path.move_to(at(4.5, 11.));
            path.line_to(at(12., 11.));
            for (to, control) in [
                ((14.6, 7.6), (15.6, 11.)),
                ((11., 5.2), (14., 4.6)),
                ((5.8, 2.8), (9.4, 0.9)),
                ((4., 6.), (3.6, 3.6)),
                ((1.4, 9.), (0.8, 6.6)),
                ((4.5, 11.), (2., 11.)),
            ] {
                path.curve_to(at(to.0, to.1), at(control.0, control.1));
            }
            if struck {
                path.move_to(at(1.5, 0.8));
                path.line_to(at(14.5, 11.6));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size_full()
}

/// A branch's label: filled when a worktree has it checked out. After its
/// name, a cloud when it is on the remote, and how far apart
/// they are. Left behind, merged or its remote gone, it fades, in italics,
/// struck through when the remote is gone; idle long, its age follows. A
/// branch only on the remote is outlined, dashed, with no fill.
fn branch_tag(
    graph: &WorkflowGraph,
    name: &str,
    shown: &str,
    color: Hsla,
    filled: bool,
    theme: &Theme,
) -> gpui::Div {
    BranchLook::of(graph, name).tag(shown, color, filled, theme)
}

/// What a branch's label shows besides its name.
struct BranchLook {
    remote_only: bool,
    remote: Option<Remote>,
    faded: bool,
    age: Option<String>,
    /// What its counts stand for, when it has diverged from its upstream.
    tip: Option<String>,
}

impl BranchLook {
    fn of(graph: &WorkflowGraph, name: &str) -> Self {
        Self {
            remote_only: graph
                .branches
                .iter()
                .any(|branch| branch.name == name && branch.remote),
            remote: remote_of(graph, name),
            faded: stale_note(graph, name).is_some(),
            age: idle_age(graph, name),
            tip: sync_tip(graph, name),
        }
    }

    fn tag(&self, shown: &str, color: Hsla, filled: bool, theme: &Theme) -> gpui::Div {
        if self.remote_only {
            return pill()
                .pl(px(z(6.)))
                .border_1()
                .border_dashed()
                .border_color(color)
                .text_color(theme.secondary)
                .italic()
                .child(shown.to_string());
        }
        let faded = self.faded;
        // On a filled label, the cloud takes the label's text colour, to show.
        let dot_color = match (faded, filled) {
            (true, _) => theme.secondary,
            (false, true) => theme.tag_head_text,
            (false, false) => color,
        };
        let dot = self
            .remote
            .as_ref()
            .and_then(|remote| remote_cloud(remote, dot_color, theme));
        let counts = match &self.remote {
            Some(Remote::Apart(counts)) => {
                let counts = div()
                    .ml(px(z(NOTE_GAP) / 2.))
                    .opacity(0.8)
                    .child(counts.clone());
                Some(match self.tip.clone() {
                    Some(tip) => counts
                        .id(SharedString::from(format!("sync-tip-{shown}")))
                        .tooltip(move |_, cx| {
                            cx.new(|_| crate::workspace::TabPreview(tip.clone())).into()
                        })
                        .into_any_element(),
                    None => counts.into_any_element(),
                })
            }
            _ => None,
        };
        let age = self
            .age
            .as_ref()
            .map(|age| div().ml(px(z(NOTE_GAP))).opacity(0.7).child(age.clone()));
        let label = match faded {
            false => tag(shown, color, filled, theme),
            true => tag(shown, color.opacity(0.45), false, theme)
                .italic()
                .text_color(theme.secondary),
        };
        label
            .when(self.remote == Some(Remote::Gone), |label| {
                label.line_through()
            })
            .flex()
            .items_center()
            .children(dot)
            .children(counts)
            .children(age)
    }
}

/// A local branch's cloud and how far it is from the remote, `↑1`, in
/// `color`, for a chip naming the branch away from its label; none when
/// it was never pushed.
pub fn remote_notes(
    graph: &WorkflowGraph,
    name: &str,
    color: Hsla,
    theme: &Theme,
) -> Option<gpui::Div> {
    let remote = remote_of(graph, name)?;
    let cloud = remote_cloud(&remote, color, theme)?;
    let counts = match remote {
        Remote::Apart(counts) => Some(div().ml(px(z(NOTE_GAP) / 2.)).child(counts)),
        _ => None,
    };
    Some(div().flex().items_center().child(cloud).children(counts))
}

/// Room for a worktree's age after its name, as "12m".
const AGE_WIDTH: f32 = 34.;
/// How long a worktree goes without work before it shows quiet.
const QUIET_AFTER: i64 = 86_400;

/// Whether node `i` steps down from its parent `p`, a branch stacked on
/// another: it carries `p`'s lane on, and `p` ends a named branch. The
/// main line and release lines never step.
fn steps_down(graph: &WorkflowGraph, p: usize, i: usize) -> bool {
    let (parent, node) = (&graph.nodes[p], &graph.nodes[i]);
    node.kind != NodeKind::Uncommitted
        && parent.lane == node.lane
        && node.lane != 0
        && !parent.channel
        && !node.channel
        && parent
            .refs
            .iter()
            .any(|name| graph.branches.iter().any(|b| b.name == *name))
}

/// The lanes the layout gives rows to: the graph's, with each branch
/// stacked on another moved to a lane of its own; and for each lane made
/// so, the lane it steps down from. Lanes made start at `graph.lane_count`.
fn stair_lanes(graph: &WorkflowGraph) -> (Vec<usize>, Vec<Option<usize>>) {
    let mut lane = vec![0; graph.nodes.len()];
    let mut from: Vec<Option<usize>> = vec![None; graph.lane_count];
    for (i, node) in graph.nodes.iter().enumerate() {
        lane[i] = match node.parents.first() {
            Some(&p) if node.kind != NodeKind::Uncommitted && steps_down(graph, p, i) => {
                from.push(Some(lane[p]));
                from.len() - 1
            }
            Some(&p) if graph.nodes[p].lane == node.lane => lane[p],
            Some(&p) if node.kind == NodeKind::Uncommitted => lane[p],
            _ => node.lane,
        };
    }
    (lane, from)
}

/// Each node one column after its parents, as long as its commits' beads, and
/// past a parent's labels and tags when it continues that parent's branch.
fn topological(graph: &WorkflowGraph) -> Vec<(f32, f32)> {
    let mut xs: Vec<(f32, f32)> = Vec::with_capacity(graph.nodes.len());
    for (index, node) in graph.nodes.iter().enumerate() {
        let start = node
            .parents
            .iter()
            .map(|&p| {
                let parent = &graph.nodes[p];
                // A branch stepping down from it clears its labels on the
                // row below, so it starts as a fork would.
                let continues = parent.lane == node.lane && !steps_down(graph, p, index);
                // Its tags, on a row above, end before the next ones along
                // the line start, so a line's tags share one row.
                let tags = parent
                    .tags
                    .iter()
                    .map(|name| {
                        style().dot / 2. + z(FORK_GAP) + label_width(name) + z(ROW_GAP) + z(TAG_GAP)
                    })
                    .fold(0., f32::max);
                let labels = match continues {
                    true => (style().dot / 2.
                        + z(TAG_GAP)
                        + labels_width(graph, parent)
                        + style().curve)
                        .max(tags),
                    false => 0.,
                };
                xs[p].1 + style().column.max(labels)
            })
            .fold(left_edge(graph), f32::max);
        // A release line's merges, folded into it, show as its beads, with
        // what they brought beside them.
        let length = match release_layout(graph, node) {
            Some((places, _)) => places.last().copied().unwrap_or_default(),
            None => {
                node.commits.len().saturating_sub(1).min(style().beads) as f32
                    * style().bead_spacing
            }
        };
        xs.push((start, start + length));
    }
    xs
}

/// How many beads a run of commits merged into a release line takes at
/// most; more say how many they are.
const RUN_BEADS: usize = 5;

/// A run of commits a merge into a release line brought, on the row under
/// the line, from `start` to `end` along its bar, rising into its merge,
/// the bar's `merge`-th commit.
struct ReleaseRun {
    merge: usize,
    start: f32,
    end: f32,
}

/// A release line's bar whose merges brought commits the graph leaves out:
/// each commit's place along it, oldest first, from 0; before each such
/// merge, room for what it brought, on the row under the line, rising
/// into it. `None` for any other bar.
fn release_layout(graph: &WorkflowGraph, node: &GraphNode) -> Option<(Vec<f32>, Vec<ReleaseRun>)> {
    if !node.channel
        || !node
            .commits
            .iter()
            .any(|commit| graph.merged_in.contains_key(&commit.id))
    {
        return None;
    }
    let spacing = style().bead_spacing;
    let mut at = 0.;
    let mut places = Vec::with_capacity(node.commits.len());
    let mut runs = Vec::new();
    for (k, commit) in node.commits.iter().enumerate() {
        match graph.merged_in.get(&commit.id) {
            Some(brought) => {
                let length = (brought.len().min(RUN_BEADS) - 1) as f32 * spacing;
                // Room after the commit before for the drop into the run.
                let start = if k == 0 {
                    0.
                } else {
                    at + spacing + style().curve
                };
                runs.push(ReleaseRun {
                    merge: k,
                    start,
                    end: start + length,
                });
                at = start + length + style().curve;
            }
            None if k > 0 => at += spacing,
            None => {}
        }
        places.push(at);
    }
    Some((places, runs))
}

/// Where a bar's first bead sits along it: past the room for what a
/// release line's opening merge brought, else at its start. Rails into the
/// bar end there.
fn first_place(graph: &WorkflowGraph, node: &GraphNode) -> f32 {
    release_layout(graph, node).map_or(0., |(places, _)| places[0])
}

/// The node what a release line's merge brought forks from: the one whose
/// newest commit is the parent of the oldest commit brought, if shown.
fn run_parent(graph: &WorkflowGraph, line: usize, run: &ReleaseRun) -> Option<usize> {
    let brought = graph
        .merged_in
        .get(&graph.nodes[line].commits[run.merge].id)?;
    let parent = brought.last()?.parent.as_ref()?;
    graph.nodes.iter().position(|node| {
        node.kind != NodeKind::Uncommitted && node.commits.last().map(|c| &c.id) == Some(parent)
    })
}

/// What a merge brought is a branch of its own: a lane color apart from
/// the line's.
fn run_color(graph: &WorkflowGraph, line: usize, r: usize, theme: &Theme) -> Hsla {
    theme.lanes[(graph.nodes[line].lane + 1 + r) % theme.lanes.len()]
}

/// What the graph shows of the user's state.
pub struct Marks<'a> {
    pub selected: &'a [usize],
    /// Commits the commit list narrows the selection to; empty for all.
    pub picked: &'a [String],
    /// How far a pull for older commits has gone, from 0 to 1.
    pub pull: Option<f32>,
    pub hovered: Option<usize>,
    /// The stash shown in the review area, if any.
    pub stash: Option<&'a str>,
    /// The current worktree, where Pull, Push and the commands go.
    pub current: Option<usize>,
}

/// Empty room around the graph, to drag its edges a little inward.
pub const MARGIN: f32 = 16.;

pub fn render(
    graph: &WorkflowGraph,
    layout: &Layout,
    marks: Marks,
    scroll: &ScrollHandle,
    theme: &Theme,
    cx: &mut Context<RepoView>,
) -> AnyElement {
    let Marks {
        selected,
        picked,
        pull,
        hovered,
        stash: shown_stash,
        current,
    } = marks;
    // History, and a release line work grows from, are not the work's own:
    // muted.
    let color = |node: &GraphNode| match node.kind {
        NodeKind::History => theme.secondary,
        _ if node.channel => theme.secondary,
        _ => theme.lanes[node.lane % theme.lanes.len()],
    };

    // Like Sublime Merge's rails: a branch leaves its fork point at once and runs
    // in its own row; a merge runs in the merged branch's row until the end.
    let mut edges: Vec<Edge> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(i, node)| {
            node.kind != NodeKind::Uncommitted
                || (layout.detached.contains(i) && !layout.framed.contains(i))
        })
        .flat_map(|(i, node)| {
            let (start, end, y) = layout.nodes[i];
            let start = start + first_place(graph, node) - bar_gap(start, end);
            node.parents.iter().enumerate().map(move |(k, &p)| {
                let (parent_start, parent_end, parent_y) = layout.nodes[p];
                let end = parent_end + bar_gap(parent_start, parent_end);
                let merge = k > 0;
                // A merge rail belongs to the merged branch, a fork to the new one.
                let owner = if merge { &graph.nodes[p] } else { node };
                Edge {
                    from: point(px(end), px(parent_y)),
                    to: point(px(start), px(y)),
                    merge,
                    rank: 0,
                    room: label_room(graph, p, parent_start, parent_end),
                    top: 0.,
                    dashed: false,
                    strong: false,
                    current: false,
                    lane: owner.lane,
                    color: color(owner),
                }
            })
        })
        .collect();
    // Older commits left out: a dashed rail into the oldest node from a mark
    // that brings more of them, as scrolling to the left edge does.
    let oldest = graph
        .nodes
        .iter()
        .position(|node| node.kind == NodeKind::History);
    if let Some(oldest) = oldest.filter(|_| graph.older > 0) {
        let (start, _, y) = layout.nodes[oldest];
        edges.push(Edge {
            from: point(px(z(PAD_X) + z(OLDER_WIDTH) - 12.), px(y)),
            to: point(px(start), px(y)),
            merge: false,
            rank: 0,
            room: f32::INFINITY,
            top: 0.,
            dashed: true,
            strong: false,
            current: false,
            lane: graph.nodes[oldest].lane,
            color: theme.secondary,
        });
    }
    // A clean worktree off the middle of a lane leaves its frame for a row
    // of its own, where its lead runs on to its name.
    for &w in &layout.framed {
        let parent = graph.nodes[w].parents[0];
        let (_, parent_end, parent_y) = layout.nodes[parent];
        let y = layout.nodes[w].2;
        if y == parent_y {
            continue;
        }
        let frames = layout
            .framed
            .iter()
            .filter(|&&other| graph.nodes[other].parents.first() == Some(&parent))
            .count();
        let pad = z(FRAME_PAD) + (frames - 1) as f32 * z(FRAME_STEP);
        let picked = current == Some(w);
        // Up from the frame's top edge, or down from its bottom one.
        let edge = match y < parent_y {
            true => parent_y - style().dot / 2. - pad,
            false => parent_y + style().dot / 2. + pad,
        };
        edges.push(Edge {
            from: point(px(parent_end), px(edge)),
            to: point(px(parent_end + style().dot / 2. + z(FORK_GAP)), px(y)),
            merge: false,
            rank: 0,
            room: f32::INFINITY,
            top: 0.,
            dashed: true,
            strong: picked || selected.contains(&w),
            current: picked,
            lane: row_lane(graph, layout, w),
            // The worktree's color, as its lead's: one line from frame to name.
            color: color(&graph.nodes[w]),
        });
    }
    // Dashed lines lead from the worktrees to their names in the list.
    for (from, y, group) in &layout.leads {
        let first = group[0];
        // The current worktree's lead has longer dashes, from its branch or
        // commit to its name: where work goes, whatever the review shows.
        let picked = group.iter().any(|&w| current == Some(w));
        // Heavier for the current worktree, a selected one, or one hovered
        // with its commit, its branch label or its tag.
        let strong = picked
            || group.iter().any(|&w| {
                selected.contains(&w)
                    || hovered == Some(w)
                    || hovered.is_some() && hovered == graph.nodes[w].parents.first().copied()
            });
        edges.push(Edge {
            from: point(px(*from), px(*y)),
            to: point(px(layout.column - z(6.)), px(*y)),
            merge: false,
            rank: 0,
            room: f32::INFINITY,
            top: 0.,
            dashed: true,
            current: picked,
            strong,
            lane: row_lane(graph, layout, first),
            // Full color for the current worktree and one picked or hovered;
            // lighter for the rest, pointers rather than history; fainter
            // still for worktrees done with.
            color: match (strong, group.iter().all(|&w| stale_worktree(graph, w))) {
                (true, _) => color(&graph.nodes[first]),
                (false, false) => color(&graph.nodes[first]).opacity(0.6),
                (false, true) => color(&graph.nodes[first]).opacity(0.25),
            },
        });
    }
    // A stash forks up from its commit, dashed: set aside, not history; a
    // tag does too, off the main line.
    for place in &layout.stashes {
        let (parent_start, parent_end, parent_y) = layout.nodes[place.node];
        // A commit framed by clean worktrees: the line leaves the outermost
        // frame's top edge, not the commit inside it, so it crosses none.
        let frames = layout
            .framed
            .iter()
            .filter(|&&w| graph.nodes[w].parents.first() == Some(&place.node))
            .count();
        // A tagged commit ends its node, so a tag's line leaves the last
        // bead itself; a stash's, past the bar.
        let gap = match place.tag {
            true => 0.,
            false => bar_gap(parent_start, parent_end),
        };
        let from = match frames {
            0 => point(px(parent_end + gap), px(parent_y)),
            n => {
                let pad = z(FRAME_PAD) + (n - 1) as f32 * z(FRAME_STEP);
                point(px(parent_end), px(parent_y - style().dot / 2. - pad))
            }
        };
        // A tag's line is history's, solid, in its colour, up to its label.
        // Off a frame it rises straight from the top edge, as a stash's
        // does, rather than first running along it.
        edges.push(match place.tag {
            true => Edge {
                from,
                to: point(px(place.x), px(place.y)),
                merge: false,
                rank: 0,
                room: match frames {
                    0 => f32::INFINITY,
                    _ => 0.,
                },
                top: 0.,
                dashed: false,
                strong: false,
                current: false,
                lane: usize::MAX,
                color: theme.git_tag_background,
            },
            false => Edge {
                from,
                to: point(px(place.x - symbol() / 2.), px(place.y)),
                merge: false,
                rank: 0,
                room: f32::INFINITY,
                top: 0.,
                dashed: true,
                strong: shown_stash == Some(place.name.as_str()),
                current: false,
                lane: usize::MAX,
                color: theme.secondary,
            },
        });
    }
    // What a merge into a release line brought rises from its row into
    // the merge, as a merged branch does.
    for &(i, run_y) in &layout.runs {
        let Some((places, runs)) = release_layout(graph, &graph.nodes[i]) else {
            continue;
        };
        let (start, _, y) = layout.nodes[i];
        // The line runs under its commits, spread apart for the runs.
        if let (Some(first), Some(last)) = (places.first(), places.last()) {
            edges.push(Edge {
                from: point(px(start + first), px(y)),
                to: point(px(start + last), px(y)),
                merge: false,
                rank: 0,
                room: f32::INFINITY,
                top: 0.,
                dashed: false,
                strong: false,
                current: false,
                lane: graph.nodes[i].lane,
                color: color(&graph.nodes[i]),
            });
        }
        for (r, run) in runs.iter().enumerate() {
            let run_color = run_color(graph, i, r, theme);
            if let Some(p) = run_parent(graph, i, run) {
                let (parent_start, parent_end, parent_y) = layout.nodes[p];
                edges.push(Edge {
                    from: point(
                        px(parent_end + bar_gap(parent_start, parent_end)),
                        px(parent_y),
                    ),
                    to: point(px(start + run.start - bead_width() / 2. - z(1.)), px(run_y)),
                    merge: false,
                    rank: 0,
                    room: label_room(graph, p, parent_start, parent_end),
                    top: 0.,
                    dashed: false,
                    strong: false,
                    current: false,
                    lane: graph.nodes[i].lane,
                    color: run_color,
                });
            } else if run.merge > 0 {
                // Forked from the line itself, as a pull request into it
                // is: it drops from the line's commit before the merge.
                let before = start + places[run.merge - 1];
                edges.push(Edge {
                    from: point(px(before + bead_width() / 2. + z(1.)), px(y)),
                    to: point(px(start + run.start - bead_width() / 2. - z(1.)), px(run_y)),
                    merge: false,
                    rank: 0,
                    room: f32::INFINITY,
                    top: 0.,
                    dashed: false,
                    strong: false,
                    current: false,
                    lane: graph.nodes[i].lane,
                    color: run_color,
                });
            }
            edges.push(Edge {
                from: point(px(start + run.end), px(run_y)),
                to: point(px(start + places[run.merge]), px(y)),
                merge: true,
                rank: 0,
                room: f32::INFINITY,
                top: 0.,
                dashed: false,
                strong: false,
                current: false,
                lane: graph.nodes[i].lane,
                color: run_color,
            });
        }
    }
    // Hovering a line pairs a local branch with its remote one: both
    // labels are ringed, wherever they are.
    let paired: Vec<String> = hovered
        .map(|i| {
            let node = &graph.nodes[i];
            let names = node.refs.iter().chain(node.branch.as_ref());
            names
                .filter_map(|name| Some([name.clone(), partner(graph, name)?]))
                .flatten()
                .collect()
        })
        .unwrap_or_default();
    // The hovered node's branch is drawn bold on top of everything else.
    let hovered_lane = hovered.map(|i| row_lane(graph, layout, i));
    rank_forks(&mut edges);
    let (bold, plain): (Vec<Edge>, Vec<Edge>) = edges
        .into_iter()
        // Leads stay under the labels they run behind, bold or not.
        .partition(|edge| !edge.dashed && Some(edge.lane) == hovered_lane);
    let mut content = div()
        .relative()
        .w(px(layout.width))
        .h(px(layout.height))
        .child(rails(plain, style().line));
    let xs: Vec<(f32, f32)> = layout.nodes.iter().map(|node| (node.0, node.1)).collect();
    for (i, node) in graph.nodes.iter().enumerate() {
        let (start, end, y) = layout.nodes[i];
        // A commit picked in the list can sit off the selected nodes, on a
        // branch a selected merge brought in: its node shows it as picked.
        let is_selected = selected.contains(&i)
            || (!picked.is_empty() && node.commits.iter().any(|c| picked.contains(&c.id)));
        let color = color(node);
        let worktree = node.kind == NodeKind::Uncommitted;
        let dirty = (node.added, node.removed) != (0, 0);

        // A worktree is a rectangle: around its HEAD commit when clean, around
        // a dot for its unsaved changes otherwise. Clean ones on one commit nest.
        if worktree && !dirty {
            let parent = node.parents[0];
            let (start, end, y) = layout.nodes[parent];
            let nested = graph.nodes[..i]
                .iter()
                .filter(|other| {
                    other.kind == NodeKind::Uncommitted
                        && other.parents.first() == Some(&parent)
                        && (other.added, other.removed) == (0, 0)
                })
                .count();
            let pad = z(FRAME_PAD) + nested as f32 * z(FRAME_STEP);
            // Drawn only while the worktree is selected, in the selection's
            // color: otherwise its dashed lead shows where it stands, and a
            // frame would crowd the commit.
            if is_selected {
                content = content.child(
                    div()
                        .absolute()
                        .left(px(start - style().dot / 2. - pad))
                        .top(px(y - style().dot / 2. - pad))
                        .w(px(end - start + style().dot + 2. * pad))
                        .h(px(style().dot + 2. * pad))
                        .rounded(px(z(4.)))
                        .border_2()
                        .border_color(theme.foreground)
                        .bg(theme.accent.opacity(0.2)),
                );
            }
            // The frame's edge, drawn or not, picks the worktree and opens its
            // menu; inside it, the commit keeps its own clicks.
            let target = worktree_target(graph, i);
            let (left, top) = (start - style().dot / 2. - pad, y - style().dot / 2. - pad);
            let (width, height) = (end - start + style().dot + 2. * pad, style().dot + 2. * pad);
            for (k, (x, y, w, h)) in [
                (left, top - z(2.), width, z(4.)),
                (left, top + height - z(2.), width, z(4.)),
                (left - z(2.), top, z(4.), height),
                (left + width - z(2.), top, z(4.), height),
            ]
            .into_iter()
            .enumerate()
            {
                let target = target.clone();
                content = content.child(
                    div()
                        .id(("frame-edge", i * 4 + k))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.click_node(i, event.modifiers().platform, cx)
                        }))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.hover_node(i, *hovered, cx)
                        }))
                        .on_mouse_down(MouseButton::Right, open_menu(target.clone(), cx)),
                );
            }
            continue;
        }
        // Commits are dots, or with bars a run of beads. Selected nodes get a ring.
        // Only a changed worktree is left here; a clean one was its frame.
        let hit = if worktree { symbol_step() } else { z(HIT) };
        // A selected dot keeps its size: the line under it says it is selected.
        let size = style().dot;
        let shape = if worktree {
            // Work not yet committed: a diamond, no shape a commit has, alone
            // in the room a clean worktree's frame takes. Selected, it is
            // underlined as a commit is.
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(symbol()))
                .child(diamond(color, symbol() - z(2.)))
        } else if end > start {
            let selection = is_selected.then_some(picked);
            let places = release_layout(graph, node).map(|(places, _)| places);
            beads(
                i,
                i * 1000,
                &node.commits,
                end - start,
                places.as_deref(),
                color,
                selection,
                theme,
                cx,
            )
        } else {
            // A commit is an upright ellipse, as each bead of a bar is.
            let width = (end - start + size).min(bead_width() * size / style().dot);
            div()
                .w(px(width))
                .h(px(size))
                .rounded(px(size / 2.))
                .bg(color)
                // A selected commit the commit list leaves out fades.
                .when(
                    is_selected
                        && !picked.is_empty()
                        && !node.commits.is_empty()
                        && !node
                            .commits
                            .iter()
                            .any(|commit| picked.contains(&commit.id)),
                    |shape| shape.opacity(0.3),
                )
        };
        // A selected commit, bar or worktree's changes is underlined in the
        // text's color, near black or, when dark, near white: a border on the dots,
        // or the accent, would vanish on lanes of a like colour.
        // Framed by a selected clean worktree, whose frame is drawn, the line
        // goes under the outermost frame, clear of it, as wide as the frame.
        // With only the branch's last commit picked, the line starts at the
        // last bead and runs on under the branch's labels, where they point.
        let mut label_line = None;
        if is_selected {
            let frames = layout
                .framed
                .iter()
                .filter(|&&w| graph.nodes[w].parents.first() == Some(&i))
                .filter(|w| selected.contains(w))
                .count();
            let half = match (worktree, frames) {
                (true, _) => symbol() / 2.,
                (false, 0) => style().dot / 2.,
                (false, n) => style().dot / 2. + z(FRAME_PAD) + (n - 1) as f32 * z(FRAME_STEP),
            };
            let tip = node.commits.last().map(|commit| &commit.id);
            let tip_in = picked.is_empty() || tip.is_some_and(|tip| picked.contains(tip));
            let tip_only = frames == 0
                && end > start
                && tip_in
                && !picked.is_empty()
                && node
                    .commits
                    .iter()
                    .filter(|c| picked.contains(&c.id))
                    .count()
                    == 1;
            let left = match tip_only {
                true => end - bead_width() / 2.,
                false => start - half,
            };
            let line = (left, y + half + z(3.), end + half - left);
            // A whole bar keeps its line to itself; a lone commit, or the
            // last one picked alone, shares it with the labels.
            let lone = tip_only || end == start && tip_in;
            match !worktree && lone && !node.refs.is_empty() {
                true => label_line = Some(line),
                false => content = content.child(underline(line, theme)),
            }
        }
        content =
            content.child(
                div()
                    .id(("node", i))
                    .absolute()
                    .left(px(start - hit / 2.))
                    .top(px(y - z(HIT) / 2.))
                    .w(px(end - start + hit))
                    .h(px(z(HIT)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_node(i, *hovered, cx)
                    }))
                    // A commit node's menu, and a double click, act on its
                    // newest commit.
                    .when_some(node.commits.last().filter(|_| !worktree), |dot, commit| {
                        let target = Target::Commit {
                            commit: commit.id.clone(),
                            message: match commit.body.is_empty() {
                                true => commit.summary.clone(),
                                false => format!("{}\n\n{}", commit.summary, commit.body),
                            },
                        };
                        dot.on_mouse_down(MouseButton::Right, open_menu(target.clone(), cx))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                match event.click_count() {
                                    2 => this.check_out_here(&target, cx),
                                    _ => this.click_node(i, event.modifiers().platform, cx),
                                }
                            }))
                    })
                    .when(worktree, |square| {
                        square.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.click_node(i, event.modifiers().platform, cx)
                        }))
                    })
                    .when(worktree, |square| {
                        let target = worktree_target(graph, i);
                        square.on_mouse_down(MouseButton::Right, open_menu(target.clone(), cx))
                    })
                    .child(shape),
            );
        if worktree {
            // A worktree on a row of its own carries its branch's label there.
            if let Some(name) = own_row_branch(graph, &layout.detached, i) {
                let target = label_target(graph, name, String::new());
                let tag = branch_tag(graph, name, name, color, true, theme);
                let tag = with_pair(tag, graph, name, &paired, theme);
                content = content.child(
                    div()
                        .absolute()
                        .left(px(end + symbol() / 2. + z(TAG_GAP)))
                        .top(px(y - z(TAG_HEIGHT) / 2.))
                        .flex()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(menu_label(tag, name, target, i, None, true, cx)),
                );
            }
            continue;
        }

        if node.refs.is_empty() {
            continue;
        }
        // Branches get outlined tags.
        // Branches whose worktree has a row of its own are labelled there.
        let elsewhere: Vec<&str> = graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, w)| w.kind == NodeKind::Uncommitted && w.parents.first() == Some(&i))
            .filter_map(|(w, _)| own_row_branch(graph, &layout.detached, w))
            .collect();
        let branches: Vec<AnyElement> = node
            .refs
            .iter()
            .filter(|name| !elsewhere.contains(&name.as_str()))
            .filter(|name| !beside_local(graph, node, name))
            .map(|name| {
                let commit = match &node.tip {
                    Revision::Commit(id) => id.clone(),
                    Revision::Worktree(_) => String::new(),
                };
                // A branch points at its group's last commit: its label
                // selects that commit, as the last bead does.
                let tip = (node.commits.len() > 1 && !commit.is_empty()).then(|| commit.clone());
                let target = label_target(graph, name, commit);
                // A branch checked out in a worktree is filled, as its tag in
                // the worktree list is.
                let checked_out = matches!(target, Target::Worktree { .. });
                let tag = branch_tag(graph, name, name, color, checked_out, theme);
                let tag = with_pair(tag, graph, name, &paired, theme);
                menu_label(tag, name, target, i, tip, true, cx)
            })
            .collect();
        let (tags_x, tags_y) = (tags_start(i, &xs), y - z(TAG_HEIGHT) / 2.);
        // From the commits on under the labels, as wide as they are.
        let label_line = match (label_line, branches.is_empty()) {
            (Some(line), true) => {
                content = content.child(underline(line, theme));
                None
            }
            (Some(line), false) => Some(
                underline((line.0 - tags_x, line.1 - tags_y, line.2), theme)
                    .w_auto()
                    .right_0(),
            ),
            (None, _) => None,
        };
        content = content.child(
            div()
                .absolute()
                .left(px(tags_x))
                .top(px(tags_y))
                .flex()
                .items_center()
                .gap(px(z(6.)))
                .whitespace_nowrap()
                .text_xs()
                .children(branches)
                .children(label_line),
        );
    }

    // What each merge into a release line brought: a short run of beads
    // under the line, the merge's node selected by a click, then the
    // commit picked.
    for &(i, run_y) in &layout.runs {
        let node = &graph.nodes[i];
        let Some((_, runs)) = release_layout(graph, node) else {
            continue;
        };
        let start = layout.nodes[i].0;
        let selection = selected.contains(&i).then_some(picked);
        for (r, run) in runs.iter().enumerate() {
            let Some(brought) = graph.merged_in.get(&node.commits[run.merge].id) else {
                continue;
            };
            let oldest_first: Vec<wtf_core::Commit> = brought.iter().rev().cloned().collect();
            let places: Option<Vec<f32>> = (oldest_first.len() <= RUN_BEADS).then(|| {
                (0..oldest_first.len())
                    .map(|k| k as f32 * style().bead_spacing)
                    .collect()
            });
            content = content.child(
                div()
                    .absolute()
                    .left(px(start + run.start - bead_width() / 2.))
                    .top(px(run_y - style().dot / 2.))
                    .child(beads(
                        i,
                        500_000_000 + (i * 1000 + r) * 8,
                        &oldest_first,
                        run.end - run.start,
                        places.as_deref(),
                        run_color(graph, i, r, theme),
                        selection,
                        theme,
                        cx,
                    )),
            );
        }
    }

    // The worktree list: checked-out branches get filled tags, as Sublime Merge
    // marks HEAD.
    for (w, worktree) in graph.nodes.iter().enumerate() {
        if worktree.kind != NodeKind::Uncommitted {
            continue;
        }
        let (_, _, y) = layout.nodes[w];
        let Some(x) = layout.list_x[w] else {
            continue;
        };
        let color = color(worktree);
        // Attention knows a worktree by its first ref, whatever the label says.
        // Branches have labels of their own at their commits; the list names
        // the worktrees by folder.
        let label = worktree_label(worktree, WorktreeNames::Folder);
        // How long since its last work, a commit or a change; one quiet for
        // long fades, unless it is the current one or the main worktree,
        // the repository's own folder, which is never done with.
        let now = crate::repo_view::now_seconds();
        let main = matches!(
            &worktree.tip,
            Revision::Worktree(path) if graph.main_worktree.as_deref() == Some(path.as_str())
        );
        let quiet = now - worktree.last_time > QUIET_AFTER && current != Some(w) && !main;
        let age = div()
            .id(("worktree-age", w))
            .ml(px(z(4.)))
            .text_color(theme.secondary)
            .child(crate::repo_view::short_age(worktree.last_time, now))
            .tooltip(crate::repo_view::time_tip(worktree.last_time));
        let branch = worktree.branch.as_deref().unwrap_or_default();
        let tags: Vec<AnyElement> = worktree
            .refs
            .first()
            .map(|name| {
                // The folder's name. Its branch's standing, the cloud, shows
                // on the branch's own label; a worktree left behind fades,
                // but never the main one.
                let left = !main && stale_note(graph, branch).is_some();
                let gone = left && remote_of(graph, branch) == Some(Remote::Gone);
                let tag = match left {
                    false => tag(&label, color, true, theme),
                    true => tag(&label, color.opacity(0.45), false, theme)
                        .italic()
                        .text_color(theme.secondary),
                }
                .when(gone, |tag| tag.line_through());
                menu_label(tag, name, worktree_target(graph, w), w, None, false, cx)
            })
            .into_iter()
            .collect();
        content =
            content.child(
                div()
                    .id(("worktree-tags", w))
                    .absolute()
                    .left(px(x))
                    .top(px(y - z(TAG_HEIGHT) / 2.))
                    .flex()
                    .items_center()
                    .gap(px(z(4.)))
                    .whitespace_nowrap()
                    .text_xs()
                    .cursor_pointer()
                    // The current worktree, where work goes, has a bar
                    // before its name, whatever the review shows; what the
                    // review shows is marked on the nodes themselves.
                    .children(
                        (current == Some(w))
                            .then(|| current_lines(theme))
                            .into_iter()
                            .flatten(),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.click_node(w, event.modifiers().platform, cx)
                    }))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_node(w, *hovered, cx)
                    }))
                    .when(quiet, |row| row.opacity(0.5))
                    .children(tags)
                    .child(age),
            );
    }

    // Each stash: a muted diamond, set-aside changes as a worktree's are,
    // and its label; a click shows it, a right click offers its menu.
    for (k, place) in layout.stashes.iter().enumerate() {
        // A tag: its label where its line ends, with the tag's menu.
        if place.tag {
            let target = Target::Tag {
                name: place.name.clone(),
                commit: graph.nodes[place.node]
                    .commits
                    .last()
                    .map(|commit| commit.id.clone())
                    .unwrap_or_default(),
            };
            let label = pill()
                .bg(theme.git_tag_background)
                .text_color(theme.git_tag_text)
                .child(place.name.clone());
            content = content.child(
                div()
                    .absolute()
                    .left(px(place.x))
                    .top(px(place.y - z(TAG_HEIGHT) / 2.))
                    .whitespace_nowrap()
                    .text_xs()
                    .child(with_menu(label, ("git-tag", k), target, cx)),
            );
            continue;
        }
        let Some(stash) = graph.stashes.iter().find(|stash| stash.name == place.name) else {
            continue;
        };
        let shown = shown_stash == Some(place.name.as_str());
        let size = style().dot + z(1.);
        let show = place.name.clone();
        content = content.child(
            div()
                .id(("stash-mark", k))
                .absolute()
                .left(px(place.x - size / 2.))
                .top(px(place.y - size / 2.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.show_stash(&show, cx)))
                .child(diamond(
                    if shown {
                        theme.foreground
                    } else {
                        theme.secondary
                    },
                    size,
                )),
        );
        let target = Target::Stash {
            name: place.name.clone(),
            id: stash.id.clone(),
        };
        let label = pill()
            .border_1()
            .border_color(if shown {
                theme.foreground
            } else {
                theme.secondary
            })
            .bg(if shown {
                theme.selection
            } else {
                theme.tag_background
            })
            .text_color(if shown {
                theme.foreground
            } else {
                theme.secondary
            })
            .italic()
            .child(place.name.clone());
        let show = place.name.clone();
        content = content.child(
            div()
                .id(("stash-label", k))
                .absolute()
                .left(px(place.x + symbol() / 2. + z(TAG_GAP)))
                .top(px(place.y - z(TAG_HEIGHT) / 2.))
                .whitespace_nowrap()
                .text_xs()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.show_stash(&show, cx)))
                .child(with_menu(label, ("stash", k), target, cx)),
        );
    }

    if let Some(oldest) = oldest.filter(|_| graph.older > 0) {
        let (_, _, y) = layout.nodes[oldest];
        content = content.child(
            div()
                .id("older-commits")
                .absolute()
                .left(px(z(PAD_X) - 8.))
                .top(px(y - z(TAG_HEIGHT) / 2.))
                .h(px(z(TAG_HEIGHT)))
                .flex()
                .items_center()
                .px(px(z(6.)))
                .rounded(px(z(4.)))
                .whitespace_nowrap()
                .text_xs()
                .text_color(theme.secondary)
                .cursor_pointer()
                .hover(|mark| mark.bg(theme.selection))
                .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))
                .map(|mark| match pull {
                    // Pulling: the mark fills as it nears loading.
                    Some(done) if done >= 1. => mark.text_color(theme.accent).child("Loading…"),
                    Some(done) => mark
                        .text_color(theme.foreground)
                        .bg(theme.selection.opacity(0.3 + 0.7 * done))
                        .child(format!("↤ {HISTORY_HINT}")),
                    None => mark.child(format!("⋯ {} older", graph.older)),
                }),
        );
    }

    let graph = div()
        .id("graph")
        .size_full()
        .overflow_scroll()
        .track_scroll(scroll)
        // A graph narrower than the view ends at its right edge, as wider ones
        // open scrolled there. The scroll area measures this row, so it is as
        // wide as the graph, or the view when that is wider; the auto margin
        // then pushes the graph right.
        .child(
            div()
                .flex()
                .w(px(layout.width + 2. * MARGIN))
                .min_w_full()
                .p(px(MARGIN))
                .child(
                    content
                        .flex_none()
                        .ml_auto()
                        .child(rails(bold, style().hover_line)),
                ),
        );
    Zoomed(graph.into_any_element()).into_any_element()
}

/// The lane whose row a node is drawn in: worktree squares after a lane's
/// last commit sit in that lane's row.
fn row_lane(graph: &WorkflowGraph, layout: &Layout, i: usize) -> usize {
    let node = &graph.nodes[i];
    match node.kind {
        NodeKind::Uncommitted if !layout.detached.contains(&i) => graph.nodes[node.parents[0]].lane,
        _ => node.lane,
    }
}

/// Draws rails over the whole graph area.
fn rails(edges: Vec<Edge>, width: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for edge in &edges {
                let (from, to) = (bounds.origin + edge.from, bounds.origin + edge.to);
                let mut path = match (edge.dashed, edge.current) {
                    (true, true) => {
                        PathBuilder::stroke(px(z(2.))).dash_array(&[px(z(8.)), px(z(4.))])
                    }
                    (true, false) => {
                        let width = if edge.strong { 2. } else { 1. };
                        PathBuilder::stroke(px(width)).dash_array(&[px(z(4.)), px(z(3.))])
                    }
                    (false, _) => PathBuilder::stroke(px(width)),
                };
                path.move_to(from);
                let bend = (to.x - from.x).clamp(px(0.), px(style().curve));
                if from.y == to.y {
                    path.line_to(to);
                } else if edge.merge {
                    let corner = point(to.x - bend, from.y);
                    path.line_to(corner);
                    s_curve(&mut path, corner, to);
                } else {
                    // A fork turns off its commit's rail, drops, and turns
                    // into its row; forks from one commit drop side by side,
                    // a rail apart.
                    let (dx, dy) = (to.x - from.x, (to.y - from.y).abs());
                    // The drop keeps its place, so forks stay a rail apart
                    // however near their rows; the turn into the row shrinks
                    // to fit.
                    let top = px(edge.top).min(dx).min(dy);
                    let bottom = px(style().curve).min(dx - top).min(dy - top).max(px(0.));
                    let down = if to.y > from.y { 1. } else { -1. };
                    let x = from.x + top;
                    path.curve_to(point(x, from.y + top * down), point(x, from.y));
                    path.line_to(point(x, to.y - bottom * down));
                    path.curve_to(point(x + bottom, to.y), point(x, to.y));
                    path.line_to(to);
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, edge.color);
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A node's commits as narrow ellipses close together over `length` pixels,
/// one per commit up to what fits.
/// Clicking a bead selects its commit, Cmd-click adds or removes it and
/// Shift-click picks the commits from the last one; when commits outnumber the beads,
/// each stands for the commit at its place along the node.
/// With `selection`, the node is selected: beads for the commits picked in
/// the commit list stand out and the others fade.
#[allow(clippy::too_many_arguments)]
fn beads(
    node: usize,
    ids: usize,
    commits: &[wtf_core::Commit],
    length: f32,
    places: Option<&[f32]>,
    color: Hsla,
    selection: Option<&[String]>,
    theme: &Theme,
    cx: &mut Context<RepoView>,
) -> gpui::Div {
    // Placed one by one, every commit is a bead where it is placed.
    let count = match places {
        Some(places) => places.len().min(commits.len()),
        None => bead_count(commits.len(), length),
    };
    // Newest last, as the node runs left to right.
    let ats: Vec<usize> = (0..count)
        .map(|k| match count {
            1 => 0,
            _ => ((k * (commits.len() - 1) + (count - 1) / 2) / (count - 1)).min(commits.len() - 1),
        })
        .collect();
    // A bead stands for the commits nearer to it than to its neighbours.
    let covers = |k: usize| {
        let low = if k == 0 {
            0
        } else {
            (ats[k - 1] + ats[k]) / 2 + 1
        };
        let high = if k + 1 == count {
            commits.len() - 1
        } else {
            (ats[k] + ats[k + 1]) / 2
        };
        &commits[low.min(high)..=high]
    };
    let step = if count > 1 {
        length / (count - 1) as f32
    } else {
        0.
    };
    let mut row = div()
        .relative()
        .w(px(length + bead_width()))
        .h(px(style().dot));
    for k in 0..count {
        let commit = commits[ats[k]].id.clone();
        let x = places.map_or(k as f32 * step, |places| places[k]);
        // Halfway to its neighbours, where they are placed one by one.
        let reach = match places {
            Some(places) => {
                let before = k.checked_sub(1).map(|j| x - places[j]);
                let after = places.get(k + 1).map(|next| next - x);
                before
                    .into_iter()
                    .chain(after)
                    .fold(f32::INFINITY, f32::min)
                    .min(style().bead_spacing * 2.)
                    .max(bead_width())
            }
            None => step.max(bead_width()),
        };
        // A right click on a bead offers the menu of its own commit, not
        // the bar's newest.
        let bead_commit = &commits[ats[k]];
        let menu = Target::Commit {
            commit: bead_commit.id.clone(),
            message: match bead_commit.body.is_empty() {
                true => bead_commit.summary.clone(),
                false => format!("{}\n\n{}", bead_commit.summary, bead_commit.body),
            },
        };
        let picked = selection
            .filter(|picked| !picked.is_empty())
            .map(|picked| covers(k).iter().any(|commit| picked.contains(&commit.id)));
        // Each bead's click area reaches halfway to its neighbours.
        row = row.child(
            div()
                .id(("bead", ids + k))
                .absolute()
                .left(px(x + bead_width() / 2. - reach / 2.))
                .w(px(reach))
                .h(px(z(HIT)))
                .top(px((style().dot - z(HIT)) / 2.))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Right, open_menu(menu.clone(), cx))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    let modifiers = event.modifiers();
                    // Cmd or Shift on a selected node's bead picks commits as
                    // in the commit list; elsewhere Cmd adds the node.
                    let picked = (modifiers.platform || modifiers.shift)
                        && this.pick_bead(node, &commit, modifiers, cx);
                    if modifiers.platform && !picked {
                        return;
                    }
                    cx.stop_propagation();
                    match event.click_count() {
                        2 => this.check_out_here(&menu, cx),
                        _ if picked => {}
                        _ => this.click_bead(node, commit.clone(), cx),
                    }
                })),
        );
        row = row.child(
            div()
                .absolute()
                .left(px(x))
                .w(px(bead_width()))
                .h(px(style().dot))
                .rounded(px(bead_width() / 2.))
                .bg(color)
                .map(|bead| match (selection, picked) {
                    // A picked commit stands taller in its own colour.
                    (_, Some(true)) => bead.top(px(z(-2.))).h(px(style().dot + z(4.))),
                    (_, Some(false)) => bead.opacity(0.3),
                    (Some(_), None) | (None, _) => bead,
                }),
        );
    }
    // More commits than beads: the middle of the bar says how many it holds,
    // over a gap, so the run does not read as one commit per bead.
    let hidden = commits.len().saturating_sub(count);
    if hidden > 0 && count >= 2 {
        let label = format!("{}", commits.len());
        let width = label.chars().count() as f32 * z(6.) + z(6.);
        row = row.child(
            div()
                .absolute()
                .left(px(length / 2. + bead_width() / 2. - width / 2.))
                .top(px(style().dot / 2. - z(7.)))
                .w(px(width))
                .h(px(z(14.)))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(z(7.)))
                .bg(theme.graph_background)
                .border_1()
                .border_color(color)
                .text_color(color)
                .text_size(px(z(9.)))
                .child(label),
        );
    }
    row
}

/// How far rails stop short of a bar's centre line, so they end at its
/// first and last beads instead of running over them; dots cover their ends.
fn bar_gap(start: f32, end: f32) -> f32 {
    if end > start {
        bead_width() / 2. + z(1.)
    } else {
        0.
    }
}

/// Beads never overlap: at most one per `style().bead_spacing` pixels.
fn bead_count(commits: usize, length: f32) -> usize {
    // A bar is placed as start and end, and its length taken back from
    // them comes out a hair short at some zooms: not a bead fewer.
    let fits = (length / style().bead_spacing + 0.01).floor() as usize + 1;
    commits.min(fits).max(2)
}

/// The node nearest node `from` the way an arrow `key` points, of nodes as
/// laid out: what lies off to the side counts three times what lies ahead,
/// so a row or lane is followed before others are reached. Left and right
/// go only to nodes wholly past `from`'s end that way: a bar that starts
/// further left but runs on past `from`'s start is beside it, not left of it.
/// Up and down count side to side as the gap between the spans, none where
/// they overlap, nearer middles first among those.
pub fn nearest(nodes: &[(f32, f32, f32)], from: (f32, f32, f32), key: &str) -> Option<usize> {
    let (from_start, from_end, y) = from;
    nodes
        .iter()
        .enumerate()
        .filter_map(|(i, &(start, end, row))| {
            let dy = row - y;
            let gap = (start - from_end).max(from_start - end).max(0.)
                + 0.01 * ((start + end) / 2. - (from_start + from_end) / 2.).abs();
            let (ahead, aside) = match key {
                "left" => (from_start - end, dy),
                "right" => (start - from_end, dy),
                "up" => (-dy, gap),
                "down" => (dy, gap),
                _ => return None,
            };
            let past = match key {
                "left" | "right" => ahead > 0.,
                _ => ahead > 1.,
            };
            past.then_some((i, ahead + 3. * aside.abs()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// A right-click listener opening `target`'s menu at the mouse.
fn open_menu(
    target: Target,
    cx: &mut Context<RepoView>,
) -> impl Fn(&MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
        cx.stop_propagation();
        this.open_context_menu(target.clone(), event.position, cx);
    })
}

/// A label that opens its right-click menu.
fn with_menu(
    label: gpui::Div,
    id: (&'static str, usize),
    target: Target,
    cx: &mut Context<RepoView>,
) -> AnyElement {
    label
        .id(id)
        .on_mouse_down(MouseButton::Right, open_menu(target.clone(), cx))
        .into_any_element()
}

/// A label with its menu on a right-click only. A left click, when the
/// label has nothing else to do on one (`select`), selects node `hover`, as
/// a click on the node does, or only its `tip` commit, and a double click
/// checks it out in the current worktree. Hovering it hovers that node too.
fn menu_label(
    tag: gpui::Div,
    name: &str,
    target: Target,
    hover: usize,
    tip: Option<String>,
    select: bool,
    cx: &mut Context<RepoView>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("label-{name}")))
        .flex()
        .items_center()
        .on_hover(
            cx.listener(move |this, hovered: &bool, _, cx| this.hover_node(hover, *hovered, cx)),
        )
        .on_mouse_down(MouseButton::Right, open_menu(target.clone(), cx))
        .when(select, |label| {
            label
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    // A branch checked out in a worktree goes to that
                    // worktree, as a click on the worktree's own label.
                    let worktree = match &target {
                        Target::Worktree { path, .. } => this.worktree_node(path),
                        _ => None,
                    };
                    match (event.click_count(), worktree) {
                        (2, _) => this.check_out_here(&target, cx),
                        (_, Some(w)) => this.click_node(w, event.modifiers().platform, cx),
                        _ => match (&tip, event.modifiers().platform) {
                            (Some(tip), false) => this.select_commit(hover, tip.clone(), cx),
                            _ => this.click_node(hover, event.modifiers().platform, cx),
                        },
                    }
                }))
        })
        .child(tag)
        .into_any_element()
}

/// The other half of a branch's pair: a local branch's remote one, or the
/// local branch tracking a remote one.
fn partner(graph: &WorkflowGraph, name: &str) -> Option<String> {
    let branch = graph.branches.iter().find(|branch| branch.name == name)?;
    match branch.remote {
        false => branch.upstream.clone(),
        true => graph
            .branches
            .iter()
            .find(|local| local.upstream.as_deref() == Some(name))
            .map(|local| local.name.clone()),
    }
}

/// A label in the hovered pair: ringed in the text's colour, and saying
/// where the other half is and how the two differ, under it, over what is
/// there, so nothing moves.
fn with_pair(
    label: gpui::Div,
    graph: &WorkflowGraph,
    name: &str,
    paired: &[String],
    theme: &Theme,
) -> gpui::Div {
    if !paired.iter().any(|paired| paired == name) {
        return label;
    }
    let ring = div()
        .absolute()
        .top(px(z(-3.)))
        .bottom(px(z(-3.)))
        .left(px(z(-3.)))
        .right(px(z(-3.)))
        .rounded(px(z(6.)))
        .border_2()
        .border_color(theme.foreground);
    let Some(other) = partner(graph, name) else {
        return label.relative().child(ring);
    };
    let local = match graph.branches.iter().any(|b| b.name == name && !b.remote) {
        true => name,
        false => other.as_str(),
    };
    let gone = !graph.branches.iter().any(|branch| branch.name == other);
    let state = graph
        .branches
        .iter()
        .find(|branch| branch.name == local && !gone)
        .map(|branch| match (branch.ahead, branch.behind) {
            (0, 0) => "same commit".to_string(),
            (ahead, 0) => format!("{ahead} ahead"),
            (0, behind) => format!("{behind} behind"),
            (ahead, behind) => format!("{ahead} ahead, {behind} behind"),
        })
        .unwrap_or_else(|| "gone from the remote".to_string());
    // Said once, under the local half, the remote one named.
    let note = (local == name).then(|| {
        div()
            .absolute()
            .top(px(z(TAG_HEIGHT) + 4.))
            .left_0()
            .px(px(z(6.)))
            .py(px(z(1.)))
            .rounded(px(z(4.)))
            .bg(theme.graph_background)
            .border_1()
            .border_color(theme.separator)
            .text_color(theme.foreground)
            .font_weight(gpui::FontWeight::NORMAL)
            .whitespace_nowrap()
            .child(format!("⇄ {other} · {state}"))
    });
    label.relative().child(ring).children(note)
}

/// The lines marking the current worktree's name in the list, in the text's color, above
/// and below a label and outside its room: the label keeps its place, and
/// nothing on its row, a commit's frame or a rail, runs into them.
fn current_lines(theme: &Theme) -> [gpui::Div; 2] {
    let line = || {
        div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(z(2.)))
            .rounded(px(z(1.)))
            .bg(theme.foreground)
    };
    [line().top(px(z(-4.))), line().bottom(px(z(-4.)))]
}

/// A label with the current worktree's lines above and below, when `on`.
/// The line under what is selected, at `left`, `top`, `width`, in the
/// text's color.
fn underline((left, top, width): (f32, f32, f32), theme: &Theme) -> gpui::Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(z(2.5)))
        .rounded(px(z(1.5)))
        .bg(theme.foreground)
}

/// A label's shape, as git tags, stashes and branches share it.
fn pill() -> gpui::Div {
    div()
        .flex_none()
        .h(px(z(TAG_HEIGHT)))
        .flex()
        .items_center()
        .px(px(z(5.)))
        .rounded(px(z(3.)))
}

fn tag(name: &str, color: Hsla, filled: bool, theme: &Theme) -> gpui::Div {
    pill()
        .pl(px(z(6.)))
        .border_l_4()
        .border_color(color)
        .map(|tag| match filled {
            true => tag
                .bg(color)
                .text_color(theme.tag_head_text)
                .font_weight(gpui::FontWeight::SEMIBOLD),
            false => tag.bg(theme.tag_background).text_color(theme.foreground),
        })
        .child(name.to_string())
}

struct Edge {
    from: Point<Pixels>,
    to: Point<Pixels>,
    /// From a merged branch into the merge commit.
    merge: bool,
    /// Among forks dropping the same way from one commit, how many reach
    /// further rows: each drops that many rails to the right, so forks run
    /// side by side, the furthest leftmost, and never cross.
    rank: usize,
    /// How far right of `from` a fork may drop: up to the labels after its
    /// commit, which would hide it.
    room: f32,
    /// How far right of `from` a fork drops, once ranked.
    top: f32,
    /// A worktree's lead to the worktree list.
    dashed: bool,
    /// The lead of a selected or hovered worktree, drawn heavier.
    strong: bool,
    /// The current worktree's lead: longer dashes, full color. Leads stay
    /// dashed, so solid always means history.
    current: bool,
    /// The branch the rail belongs to.
    lane: usize,
    color: Hsla,
}

/// The room between rails of forks dropping side by side.
const FORK_SPACING: f32 = 4.;

/// Ranks the forks that drop the same way from one commit: the one reaching
/// the furthest row first, so it drops leftmost and the nearer ones turn
/// into their rows without crossing it.
fn rank_forks(edges: &mut [Edge]) {
    let fork = |edge: &Edge| !edge.merge && !edge.dashed && edge.from.y != edge.to.y;
    let reach = |edge: &Edge| (edge.to.y - edge.from.y).abs();
    for i in 0..edges.len() {
        if !fork(&edges[i]) {
            continue;
        }
        let (from, down) = (edges[i].from, edges[i].to.y > edges[i].from.y);
        let siblings: Vec<&Edge> = edges
            .iter()
            .filter(|other| fork(other) && other.from == from && (other.to.y > from.y) == down)
            .collect();
        let rank = siblings
            .iter()
            .filter(|other| reach(other) > reach(&edges[i]))
            .count();
        // All of them drop before the commit's labels, which would hide them.
        let spacing = style().line + z(FORK_SPACING);
        let last = (siblings.len() - 1) as f32 * spacing;
        let first = (style().curve / 2.).min(edges[i].room - last).max(1.);
        edges[i].rank = rank;
        edges[i].top = first + rank as f32 * spacing;
    }
}

/// How far right of where a fork from `node` starts it may drop before
/// the labels after the node: no limit when it has none.
fn label_room(graph: &WorkflowGraph, node: usize, start: f32, end: f32) -> f32 {
    match labels_width(graph, &graph.nodes[node]) > 0. {
        true => style().dot / 2. + z(TAG_GAP) - bar_gap(start, end) - style().line,
        false => f32::INFINITY,
    }
}

/// A smooth step from `from` to `to`, horizontal at both ends.
fn s_curve(path: &mut PathBuilder, from: Point<Pixels>, to: Point<Pixels>) {
    let mid = point((from.x + to.x) / 2., (from.y + to.y) / 2.);
    path.curve_to(mid, point(mid.x, from.y));
    path.curve_to(to, point(mid.x, to.y));
}

#[cfg(test)]
mod tests {
    use wtf_core::{Commit, Revision};

    use super::*;

    fn node(lane: usize, parents: &[usize], commits: usize, time: i64) -> GraphNode {
        let commit = Commit {
            id: String::new(),
            short_id: String::new(),
            summary: String::new(),
            body: String::new(),
            author: String::new(),
            email: String::new(),
            time,
            parent: None,
        };
        GraphNode {
            key: String::new(),
            kind: NodeKind::Commits,
            lane,
            commits: vec![commit; commits],
            parents: parents.to_vec(),
            first_time: time,
            last_time: time + commits as i64 - 1,
            refs: Vec::new(),
            branch: None,
            tags: Vec::new(),
            stashes: Vec::new(),
            added: 0,
            removed: 0,
            base: None,
            tip: Revision::Commit(String::new()),
            channel: false,
        }
    }

    fn graph(nodes: Vec<GraphNode>) -> WorkflowGraph {
        let lane_count = nodes.iter().map(|node| node.lane + 1).max().unwrap_or(0);
        let graph = WorkflowGraph {
            nodes,
            lane_count,
            main_node: Some(0),
            branches: Vec::new(),
            main: String::new(),
            older: 0,
            tags: Vec::new(),
            stashes: Vec::new(),
            remotes: Vec::new(),
            main_worktree: None,
            on_main: Vec::new(),
            merged_in: Default::default(),
            channels: Vec::new(),
            idle_days: None,
        };
        WorkflowGraph {
            on_main: graph.main_history(),
            ..graph
        }
    }

    #[test]
    fn checking_a_branch_out_leaves_the_rows_where_they_were() {
        let branch = |lane: usize, time: i64, name: &str| {
            let mut node = node(lane, &[1], 3, time);
            node.refs = vec![name.to_string()];
            node
        };
        // A worktree shares its branch's lane, as the graph gives it.
        let rows = |on: usize| {
            let mut worktree = node(on - 1, &[on], 0, 30);
            worktree.kind = NodeKind::Uncommitted;
            worktree.branch = Some(["newer", "older"][on - 2].to_string());
            let graph = graph(vec![
                node(0, &[], 1, 0),
                node(0, &[0], 5, 1),
                branch(1, 20, "newer"),
                branch(2, 10, "older"),
                worktree,
            ]);
            let layout = layout(&graph, WorktreeOrder::LastCommit);
            (layout.nodes[2].2, layout.nodes[3].2)
        };
        assert_eq!(rows(2), rows(3));
    }

    #[test]
    fn arrows_go_to_the_nearest_node_that_way() {
        // Two on the main row, one on a row above, one far off it.
        let nodes = [
            (0., 10., 50.),
            (40., 50., 50.),
            (20., 30., 20.),
            (200., 210., 20.),
        ];
        assert_eq!(nearest(&nodes, nodes[0], "right"), Some(1), "along the row");
        assert_eq!(nearest(&nodes, nodes[1], "left"), Some(0));
        assert_eq!(
            nearest(&nodes, nodes[0], "up"),
            Some(2),
            "the nearer one above"
        );
        assert_eq!(nearest(&nodes, nodes[2], "down"), Some(0));
        assert_eq!(nearest(&nodes, nodes[0], "left"), None, "nothing that way");
    }

    #[test]
    fn commits_spread_evenly_along_their_bar() {
        let graph = graph(vec![node(0, &[], 3, 0), node(0, &[0], 1, 1)]);
        let nodes = [(10., 30., 0.), (50., 50., 0.)];
        assert_eq!(commit_x(&graph, &nodes, 0, 0), 10.);
        assert_eq!(commit_x(&graph, &nodes, 0, 1), 20.);
        assert_eq!(commit_x(&graph, &nodes, 0, 2), 30.);
        assert_eq!(commit_x(&graph, &nodes, 1, 0), 50., "a lone commit");
    }

    #[test]
    fn left_goes_past_a_bar_beside_to_the_one_forked_from() {
        // A long bar on the main row; two branches fork off its end, the
        // lower one longer, so its middle is left of the upper one's.
        let nodes = [(70., 290., 40.), (360., 480., 90.), (360., 440., 140.)];
        assert_eq!(nearest(&nodes, nodes[1], "left"), Some(0));
        assert_eq!(nearest(&nodes, nodes[2], "left"), Some(0));
    }

    #[test]
    fn up_and_down_go_from_branch_to_branch() {
        // An old commit and a long bar on the main row; a branch forks off
        // the bar's end, another below it.
        let nodes = [
            (85., 85., 35.),
            (160., 380., 35.),
            (450., 575., 82.),
            (450., 530., 130.),
        ];
        assert_eq!(nearest(&nodes, nodes[2], "up"), Some(1));
        assert_eq!(nearest(&nodes, nodes[2], "down"), Some(3));
        assert_eq!(nearest(&nodes, nodes[3], "up"), Some(2));
        // From the main bar's last commit, the branch forking right there.
        assert_eq!(nearest(&nodes, (380., 380., 35.), "down"), Some(2));
    }

    #[test]
    fn topology_places_children_a_column_after_parents() {
        let graph = graph(vec![
            node(0, &[], 1, 0),
            node(0, &[0], 1, 1),
            node(1, &[0], 1, 2),
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        assert_eq!(layout.nodes[0].0, PAD_X);
        assert_eq!(layout.nodes[1].0, PAD_X + style().column);
        assert_eq!(layout.nodes[2].0, PAD_X + style().column);
        assert!(
            layout.nodes[2].2 > layout.nodes[1].2,
            "the branch gets its own row"
        );
    }

    #[test]
    fn beads_grow_with_commit_count_up_to_a_cap() {
        let graph = graph(vec![node(0, &[], 4, 0), node(0, &[0], 2000, 1)]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let length = |i: usize| layout.nodes[i].1 - layout.nodes[i].0;
        assert_eq!(length(0), 3. * style().bead_spacing);
        assert_eq!(length(1), style().beads as f32 * style().bead_spacing);
    }

    #[test]
    fn worktree_on_a_merged_branch_stays_below_the_main_row() {
        let mut worktree = node(1, &[2], 1, 4);
        worktree.kind = NodeKind::Uncommitted;
        worktree.added = 1;
        let mut merged = node(1, &[0], 1, 2);
        merged.refs = vec!["merged".to_string()];
        let mut open = node(2, &[0], 1, 5);
        open.refs = vec!["open".to_string()];
        let mut open_worktree = node(2, &[5], 1, 5);
        open_worktree.kind = NodeKind::Uncommitted;
        // main: 0 → 1 → 3, merging 2, the branch the worktree is on; 5, an
        // open branch with a clean worktree, off 0 too.
        let mut graph = graph(vec![
            node(0, &[], 1, 0),
            node(0, &[0], 1, 1),
            merged,
            node(0, &[1, 2], 1, 3),
            worktree,
            open,
            open_worktree,
        ]);
        graph.main_node = Some(3);
        graph.on_main = graph.main_history();
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let y = |i: usize| layout.nodes[i].2;
        // Nothing crosses: the merged branch nearest the main row, its
        // worktree right under it, the open branch under both.
        assert!(y(0) < y(2), "the merged branch below the main row");
        assert!(y(2) < y(4), "the worktree under its branch");
        assert!(y(4) < y(5), "the open branch under both");
    }

    #[test]
    fn changed_worktree_off_the_middle_of_a_lane_gets_its_own_row() {
        let mut worktree = node(1, &[0], 1, 0);
        worktree.kind = NodeKind::Uncommitted;
        // Uncommitted changes need a place of their own.
        worktree.added = 1;
        let mut clean = worktree.clone();
        clean.added = 0;
        let graph_of =
            |worktree: GraphNode| graph(vec![node(0, &[], 1, 0), node(0, &[0], 1, 1), worktree]);
        // A clean one is the frame around its commit; with history after
        // the commit, its lead rises to a row of its own above, so it does
        // not run past the later commits as if it were on them.
        let framed = layout(&graph_of(clean), WorktreeOrder::LastCommit);
        assert!(framed.detached.is_empty() && framed.framed == [2]);
        assert!(framed.list_x[2].is_some());
        assert!(
            framed.nodes[2].2 < framed.nodes[0].2,
            "above its commit's row"
        );
        assert_eq!(framed.leads.len(), 1);
        assert!(framed.leads[0].0 > framed.nodes[0].1);
        assert_eq!(framed.leads[0].1, framed.nodes[2].2, "on its own row");

        let graph = graph_of(worktree);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        assert_eq!(layout.detached, [2]);
        assert_ne!(layout.nodes[2].2, layout.nodes[0].2);
        assert!(layout.nodes[2].0 > layout.nodes[0].1);
        assert!(
            layout.column > layout.nodes[1].1,
            "the list is right of the graph"
        );
    }

    #[test]
    fn worktree_labels_follow_the_naming_setting() {
        let mut worktree = node(1, &[0], 1, 0);
        worktree.kind = NodeKind::Uncommitted;
        worktree.tip = Revision::Worktree("/repo/.claude/worktrees/docs-review".to_string());
        worktree.branch = Some("worktree-docs-review".to_string());
        let label = worktree_label;
        assert_eq!(
            label(&worktree, WorktreeNames::FolderAndBranch),
            "docs-review · worktree-docs-review"
        );
        assert_eq!(
            label(&worktree, WorktreeNames::Branch),
            "worktree-docs-review"
        );
        assert_eq!(label(&worktree, WorktreeNames::Folder), "docs-review");

        worktree.branch = None;
        assert_eq!(
            label(&worktree, WorktreeNames::FolderAndBranch),
            "docs-review · detached"
        );
        assert_eq!(label(&worktree, WorktreeNames::Branch), "docs-review");
    }

    #[test]
    fn worktree_rows_sort_by_the_chosen_commit() {
        // Two branches with worktrees: one started first, the other ended last.
        let mut first = node(1, &[0], 2, 5);
        first.last_time = 30;
        let second = node(2, &[0], 1, 10);
        let mut nodes = vec![node(0, &[], 1, 0), first, second];
        for parent in [1, 2] {
            let mut worktree = node(parent, &[parent], 1, 0);
            worktree.kind = NodeKind::Uncommitted;
            // On a branch: a detached one would take a row of its own.
            worktree.branch = Some(format!("b{parent}"));
            nodes.push(worktree);
        }
        let graph = graph(nodes);
        let row = |order: WorktreeOrder, i: usize| layout(&graph, order).nodes[i].2;

        assert!(row(WorktreeOrder::LastCommit, 1) < row(WorktreeOrder::LastCommit, 2));
        assert!(row(WorktreeOrder::FirstCommit, 2) < row(WorktreeOrder::FirstCommit, 1));
    }

    #[test]
    fn worktree_rows_by_fork_point_do_not_cross() {
        // One branch forks off early and runs long, with the newest commit;
        // another forks later. The later one goes nearer the main row, so
        // the early one's way down passes under it, crossing nothing.
        let main = node(0, &[], 3, 0);
        let mut early = node(1, &[0], 1, 1);
        early.last_time = 50;
        let mut nodes = vec![main.clone(), early, main, node(2, &[2], 1, 20)];
        nodes[2].parents = vec![0];
        nodes[2].lane = 0;
        for parent in [1, 3] {
            let mut worktree = node(parent, &[parent], 1, 0);
            worktree.kind = NodeKind::Uncommitted;
            // On a branch: a detached one would take a row of its own.
            worktree.branch = Some(format!("b{parent}"));
            nodes.push(worktree);
        }
        let graph = graph(nodes);
        let layout = layout(&graph, WorktreeOrder::ForkPoint);
        assert!(
            layout.nodes[1].0 < layout.nodes[3].0,
            "the early one starts left"
        );
        assert!(
            layout.nodes[3].2 < layout.nodes[1].2,
            "the later one is nearer"
        );
        let by_time = layout_rows(&graph, WorktreeOrder::LastCommit);
        assert!(by_time[1] < by_time[3], "by time the newest is nearer");
    }

    fn layout_rows(graph: &WorkflowGraph, order: WorktreeOrder) -> Vec<f32> {
        layout(graph, order)
            .nodes
            .iter()
            .map(|node| node.2)
            .collect()
    }

    #[test]
    fn stacked_branches_step_down_a_row_each() {
        // main, then a, b on a and c on b, all in one graph lane.
        let mut nodes = vec![node(0, &[], 2, 0), node(1, &[0], 1, 1), node(1, &[1], 3, 2)];
        nodes.push(node(1, &[2], 3, 3));
        for (k, name) in ["a", "b", "c"].into_iter().enumerate() {
            nodes[k + 1].refs = vec![name.to_string()];
        }
        let mut graph = graph(nodes);
        graph.branches = ["a", "b", "c"]
            .into_iter()
            .map(|name| wtf_core::Branch {
                name: name.to_string(),
                ..Default::default()
            })
            .collect();
        let rows = layout_rows(&graph, WorktreeOrder::ForkPoint);
        assert!(
            rows[1] < rows[2] && rows[2] < rows[3],
            "each a row lower: {rows:?}"
        );
        let (lanes, from) = stair_lanes(&graph);
        assert_eq!(lanes[1], 1);
        assert_eq!(from[lanes[2]], Some(1));
        assert_eq!(from[lanes[3]], Some(lanes[2]));
    }

    #[test]
    fn what_merges_into_a_release_line_brought_runs_right_under_it() {
        // main, a release line of three commits whose second merged in
        // seven, and a fix forked from the line.
        let mut line = node(1, &[0], 3, 1);
        line.channel = true;
        for (k, commit) in line.commits.iter_mut().enumerate() {
            commit.id = format!("r{k}");
        }
        let mut fix = node(2, &[1], 2, 5);
        fix.refs = vec!["fix".to_string()];
        let mut graph = graph(vec![node(0, &[], 2, 0), line, fix]);
        let brought = graph.nodes[0].commits[0].clone();
        graph.merged_in.insert("r1".to_string(), vec![brought; 7]);
        let (places, runs) = release_layout(&graph, &graph.nodes[1]).unwrap();
        let spacing = style().bead_spacing;
        // The run takes five beads' room before its merge, past room for
        // the drop into it.
        let drop = style().curve;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].merge, 1);
        assert_eq!(runs[0].start, spacing + drop);
        assert_eq!(runs[0].end, 5. * spacing + drop);
        assert_eq!(
            places,
            [
                0.,
                5. * spacing + drop + style().curve,
                6. * spacing + drop + style().curve
            ]
        );
        let layout = layout(&graph, WorktreeOrder::ForkPoint);
        let (_, end, line_y) = layout.nodes[1];
        assert_eq!(end - layout.nodes[1].0, places[2], "the bar is as long");
        let [(run_node, run_y)] = layout.runs[..] else {
            panic!("one run row: {:?}", layout.runs);
        };
        assert_eq!(run_node, 1);
        assert_eq!(run_y, line_y + style().row_height, "right under the line");
        assert!(layout.nodes[2].2 > run_y, "the fix below the run");
    }

    #[test]
    fn a_release_line_opening_with_a_merge_is_entered_at_that_merge() {
        // main, and a release line whose first commit merged in one.
        let mut line = node(1, &[0], 1, 1);
        line.channel = true;
        line.commits[0].id = "r0".to_string();
        let mut graph = graph(vec![node(0, &[], 2, 0), line]);
        let brought = graph.nodes[0].commits[0].clone();
        graph.merged_in.insert("r0".to_string(), vec![brought]);
        // The run sits at the bar's start, the merge after it: the rail
        // from main runs on to the merge, not to the bar's start.
        assert_eq!(first_place(&graph, &graph.nodes[1]), style().curve);
        assert_eq!(first_place(&graph, &graph.nodes[0]), 0.);
    }

    #[test]
    fn changed_worktree_on_a_merged_branch_gets_its_own_row() {
        // A side branch merged into main, with a worktree still on its tip.
        let mut worktree = node(2, &[1], 1, 0);
        worktree.kind = NodeKind::Uncommitted;
        worktree.added = 1;
        let graph = graph(vec![
            node(0, &[], 1, 0),
            node(1, &[0], 1, 1),
            node(0, &[0, 1], 1, 2),
            worktree,
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        assert_eq!(layout.detached, [3]);
        assert_ne!(
            layout.nodes[3].2, layout.nodes[1].2,
            "off the merge rail's row"
        );
    }

    #[test]
    fn a_changed_worktree_stays_on_its_branch_when_another_forks_off_it() {
        // main, a branch with changes in its worktree, and a branch off its
        // tip: in a lane of its own, or stacked in the same one.
        for lane in [1, 2] {
            let mut tip = node(1, &[0], 4, 1);
            tip.refs = vec!["wip".to_string()];
            let mut fork = node(lane, &[1], 15, 5);
            fork.refs = vec!["fix".to_string()];
            let mut worktree = node(1, &[1], 0, 9);
            worktree.kind = NodeKind::Uncommitted;
            worktree.added = 1;
            worktree.refs = vec!["wip".to_string()];
            worktree.branch = Some("wip".to_string());
            worktree.tip = Revision::Worktree("/repo/wip".to_string());
            let mut graph = graph(vec![node(0, &[], 1, 0), tip, fork, worktree]);
            graph.branches = ["wip", "fix"]
                .into_iter()
                .map(|name| wtf_core::Branch {
                    name: name.to_string(),
                    ..Default::default()
                })
                .collect();
            let layout = layout(&graph, WorktreeOrder::LastCommit);

            assert!(layout.detached.is_empty());
            assert_eq!(layout.nodes[3].2, layout.nodes[1].2, "on its branch's row");
            assert!(layout.nodes[2].2 > layout.nodes[1].2, "the fork below");
            assert_eq!(overlaps(&graph, &layout), Vec::<String>::new());
        }
    }

    #[test]
    fn labels_push_the_next_node_on_their_branch() {
        let mut tagged = node(0, &[], 1, 0);
        tagged.refs = vec!["worktree-vliw-sequential-slots".to_string()];
        let graph = graph(vec![tagged, node(0, &[0], 1, 1), node(1, &[0], 1, 2)]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        let label_end =
            layout.nodes[0].1 + style().dot / 2. + TAG_GAP + labels_width(&graph, &graph.nodes[0]);
        assert!(
            layout.nodes[1].0 > label_end,
            "the next commit clears the label"
        );
        assert_eq!(
            layout.nodes[2].0,
            PAD_X + style().column,
            "a branch below is not pushed"
        );
    }

    /// The boxes of everything drawn but rails: nodes, squares, labels, list
    /// tags and leads, as (what, [left, top, right, bottom]).
    fn boxes(graph: &WorkflowGraph, layout: &Layout) -> Vec<(String, [f32; 4])> {
        let xs: Vec<(f32, f32)> = layout.nodes.iter().map(|n| (n.0, n.1)).collect();
        let mut boxes = Vec::new();
        let name = |node: &GraphNode| {
            node.refs
                .first()
                .cloned()
                .unwrap_or_else(|| crate::popups::short_hash(&node.key))
        };
        for (i, node) in graph.nodes.iter().enumerate() {
            let (start, end, y) = layout.nodes[i];
            if node.kind == NodeKind::Uncommitted {
                // Only worktrees in the list have a tag there.
                let Some(x) = layout.list_x[i] else {
                    continue;
                };
                // A framed worktree is drawn around its commit, not beside it.
                let s = symbol() / 2.;
                if !layout.framed.contains(&i) {
                    boxes.push((
                        format!("square {}", name(node)),
                        [start - s, y - s, end + s, y + s],
                    ));
                }
                let width =
                    label_width(&worktree_label(node, WorktreeNames::Folder)) - LABEL_SPACING;
                let t = TAG_HEIGHT / 2.;
                boxes.push((
                    format!("list tag {}", name(node)),
                    [x, y - t, x + width, y + t],
                ));
                continue;
            }
            let d = style().dot / 2.;
            boxes.push((
                format!("node {}", name(node)),
                [start - d, y - d, end + d, y + d],
            ));
            let width = labels_width(graph, node);
            if width > 0. {
                let x = tags_start(i, &xs);
                let t = TAG_HEIGHT / 2.;
                boxes.push((
                    format!("labels {}", name(node)),
                    [x, y - t, x + width - LABEL_SPACING, y + t],
                ));
            }
        }
        // A lead on a commit's row runs along its rail under the later
        // commits; what shows of it starts past the row's last box.
        for (from, y, group) in &layout.leads {
            let what = format!("lead {}", name(&graph.nodes[group[0]]));
            let start = boxes
                .iter()
                .filter(|(_, b)| (b[1] + b[3]) / 2. == *y)
                .map(|(_, b)| b[2])
                .fold(*from, f32::max);
            boxes.push((what, [start, y - 1., layout.column - 6., y + 1.]));
        }
        boxes
    }

    fn overlaps(graph: &WorkflowGraph, layout: &Layout) -> Vec<String> {
        let boxes = boxes(graph, layout);
        let mut found = Vec::new();
        for (k, (a, [l1, t1, r1, b1])) in boxes.iter().enumerate() {
            for (b, [l2, t2, r2, b2]) in &boxes[k + 1..] {
                if l1 < r2 && l2 < r1 && t1 < b2 && t2 < b1 {
                    found.push(format!("{a} × {b}"));
                }
            }
        }
        found
    }

    #[test]
    fn worktrees_on_one_commit_get_a_row_and_a_lead_each() {
        let mut tip = node(0, &[], 1, 0);
        tip.refs = vec!["feature-with-a-long-name".to_string()];
        tip.tags = vec!["v1.0".to_string()];
        let mut nodes = vec![tip];
        for name in ["first", "second"] {
            let mut worktree = node(0, &[0], 1, 0);
            worktree.kind = NodeKind::Uncommitted;
            // Changed, so each is a square; clean ones are frames.
            worktree.added = 1;
            worktree.refs = vec![name.to_string()];
            worktree.branch = Some(name.to_string());
            worktree.tip = Revision::Worktree(format!("/repo/{name}"));
            nodes.push(worktree);
        }
        let graph = graph(nodes);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        assert_eq!(layout.leads.len(), 2, "a lead for each row");
        assert_ne!(layout.nodes[1].2, layout.nodes[2].2);
        assert_eq!(overlaps(&graph, &layout), Vec::<String>::new());
    }

    /// Checks real repositories: `WTF_PROBE=/path/a,/path/b cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn no_overlaps_in_real_repositories() {
        let repos = std::env::var("WTF_PROBE").unwrap_or_default();
        let mut failures = Vec::new();
        for repo in repos.split(',').filter(|repo| !repo.is_empty()) {
            for (remotes, tags) in [(false, false), (true, true)] {
                let attention = wtf_core::Attention {
                    remotes,
                    tags,
                    ..Default::default()
                };
                let graph = match wtf_core::workflow_graph(repo, &attention, true, 0) {
                    Ok(graph) => graph,
                    Err(error) => {
                        println!("{repo} remotes={remotes}: cannot build the graph: {error}");
                        failures.push(error.to_string());
                        continue;
                    }
                };
                let layout = layout(&graph, WorktreeOrder::LastCommit);
                let found = overlaps(&graph, &layout);
                println!(
                    "{repo} remotes={remotes} tags={tags}: {} overlaps",
                    found.len()
                );
                for overlap in found.iter().take(20) {
                    println!("  {overlap}");
                }
                failures.extend(found);
            }
        }
        assert!(failures.is_empty());
    }

    #[test]
    fn a_branch_merged_into_a_side_line_sits_right_under_it() {
        // Main 0-1-2-3; a side line off 3 takes in a branch off 1 at 6; a
        // long branch off 2 runs on.
        let named = |mut node: GraphNode, name: &str| {
            node.refs = vec![name.to_string()];
            node
        };
        let graph = graph(vec![
            node(0, &[], 1, 0),
            node(0, &[0], 1, 1),
            node(0, &[1], 1, 2),
            named(node(0, &[2], 1, 3), "main"),
            node(1, &[3], 1, 4),
            node(3, &[1], 1, 5),
            named(node(1, &[4, 5], 1, 6), "setup"),
            named(node(2, &[2], 8, 7), "long"),
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let mut rows: Vec<f32> = layout.nodes.iter().map(|node| node.2).collect();
        rows.sort_by(f32::total_cmp);
        rows.dedup();
        let row = |i: usize| rows.iter().position(|&y| y == layout.nodes[i].2);
        assert!(row(0) < row(4), "the side line under main");
        assert_eq!(
            row(5),
            row(4).map(|row| row + 1),
            "the merged branch right under it"
        );
    }

    #[test]
    fn worktree_branches_go_with_them_when_nothing_else_grows_from_them() {
        let worktree = |parent: usize| GraphNode {
            kind: NodeKind::Uncommitted,
            branch: Some("wt".to_string()),
            ..node(1, &[parent], 0, 0)
        };
        // main: 0 → 1 → 3 (merge of 2); 2 is a merged branch, 4 an open one.
        let mut graph = graph(vec![
            node(0, &[], 1, 0),
            node(0, &[0], 1, 1),
            node(1, &[0], 1, 2),
            node(0, &[1, 2], 1, 3),
            node(2, &[1], 1, 4),
            worktree(2),
            worktree(4),
            worktree(3),
        ]);
        graph.main_node = Some(3);
        graph.on_main = graph.main_history();
        assert_eq!(leaf(&graph, 5), Some(true), "merged into main");
        assert_eq!(leaf(&graph, 6), Some(false), "unmerged, nothing after");
        assert_eq!(leaf(&graph, 7), None, "on the main branch's tip");
        graph.nodes.push(node(3, &[4], 1, 5));
        assert_eq!(leaf(&graph, 6), None, "another branch grows from it");
    }

    #[test]
    fn beads_never_overlap() {
        assert_eq!(bead_count(4, 3. * style().bead_spacing), 4);
        let capped = style().beads as f32 * style().bead_spacing;
        assert_eq!(bead_count(200, capped), style().beads + 1);
        assert_eq!(bead_count(50, 7.), 2, "both ends of a short span");
    }

    #[test]
    fn lanes_that_do_not_overlap_share_a_row() {
        // Main runs over five columns; one branch forks early, another late. The
        // late one comes first in lane order, as merged branches found newest
        // first do.
        let graph = graph(vec![
            node(0, &[], 1, 0),
            node(0, &[0], 1, 1),
            node(0, &[1], 1, 2),
            node(0, &[2], 1, 3),
            node(0, &[3], 1, 4),
            node(2, &[0], 1, 5),
            node(1, &[3], 1, 6),
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        assert_eq!(layout.nodes[5].2, layout.nodes[6].2);
        assert_ne!(layout.nodes[5].2, layout.nodes[0].2);
    }

    #[test]
    fn a_branch_merged_into_a_commit_shares_a_row_with_one_forking_from_it() {
        // Main 0-2-4; one branch from 0 merged at 2, another from 2 merged
        // at 4.
        let graph = graph(vec![
            node(0, &[], 1, 0),
            node(1, &[0], 1, 1),
            node(0, &[0, 1], 1, 2),
            node(2, &[2], 1, 3),
            node(0, &[2, 3], 1, 4),
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        assert_eq!(layout.nodes[1].2, layout.nodes[3].2);
        assert_ne!(layout.nodes[1].2, layout.nodes[0].2);
    }

    #[test]
    fn the_first_worktree_sits_after_its_commit_and_the_next_one_below() {
        let mut first = node(1, &[0], 1, 0);
        first.kind = NodeKind::Uncommitted;
        first.added = 1;
        let mut second = node(2, &[0], 1, 0);
        second.kind = NodeKind::Uncommitted;
        second.added = 1;
        let graph = graph(vec![node(0, &[], 3, 0), first, second]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        let (_, bar_end, y) = layout.nodes[0];
        assert_eq!(layout.nodes[1].2, y, "the first on the commit's row");
        assert!(layout.nodes[1].0 > bar_end);
        assert_eq!(layout.detached, [2]);
        assert!(layout.nodes[2].2 > y, "the next on a row of its own");
    }

    #[test]
    fn a_worktree_off_the_middle_of_a_lane_forks_up() {
        // A worktree on the first of two commits: work stands there, with
        // history after it.
        let mut worktree = node(1, &[0], 1, 0);
        worktree.kind = NodeKind::Uncommitted;
        worktree.added = 1;
        let graph = graph(vec![node(0, &[], 1, 0), node(0, &[0], 1, 1), worktree]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        assert_eq!(layout.detached, [2]);
        assert!(layout.nodes[2].2 < layout.nodes[0].2, "above the main row");
    }

    #[test]
    fn a_lane_inside_another_sits_nearer_the_main_row() {
        // Two branches off the same commit, merged back: the short one
        // first, the long one later. The short one goes nearer the main
        // row, so the long one's way back up crosses nothing.
        let nodes = vec![
            node(0, &[], 1, 0),
            node(1, &[0], 1, 1),    // the long branch
            node(2, &[0], 1, 2),    // the short branch
            node(0, &[0, 2], 1, 3), // the short one merged
            node(0, &[3, 1], 1, 4), // the long one merged
        ];
        let graph = graph(nodes);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        assert!(
            layout.nodes[2].2 < layout.nodes[1].2,
            "the short branch is nearer the main row"
        );
    }

    #[test]
    fn a_stash_on_a_branch_sits_one_row_above_it() {
        // main, and a branch off it whose tip has a stash: the stash takes a
        // row between the main row and the branch's, not one above main.
        let mut tip = node(1, &[0], 2, 1);
        tip.refs = vec!["rewrite".to_string()];
        tip.stashes = vec!["stash@{0}".to_string()];
        let graph = graph(vec![node(0, &[], 3, 0), tip]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let [stash] = &layout.stashes[..] else {
            panic!("one stash")
        };
        let main_y = layout.nodes[0].2;
        let branch_y = layout.nodes[1].2;
        assert!(main_y < stash.y && stash.y < branch_y, "between them");
        assert_eq!(branch_y - stash.y, style().row_height, "right above");
    }

    #[test]
    fn a_stash_sits_under_a_worktree_lead_above_the_main_row() {
        // A clean worktree on the first commit, its lead rising above; a
        // stash on the last. The stash, ending at its label, goes nearer the
        // main row, so its way up does not cross the worktree's lead.
        let mut tip = node(0, &[0], 1, 1);
        tip.stashes = vec!["stash@{0}".to_string()];
        let mut clean = node(1, &[0], 1, 0);
        clean.kind = NodeKind::Uncommitted;
        let graph = graph(vec![node(0, &[], 1, 0), tip, clean]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let [stash] = &layout.stashes[..] else {
            panic!("one stash")
        };
        let main_y = layout.nodes[0].2;
        let worktree_y = layout.nodes[2].2;
        assert!(worktree_y < main_y && stash.y < main_y, "both above");
        assert!(stash.y > worktree_y, "the stash nearer the main row");
    }

    #[test]
    fn a_tip_reads_commit_then_branch_then_its_work() {
        let mut tip = node(0, &[], 1, 0);
        tip.refs = vec!["master".to_string()];
        let mut worktree = node(1, &[0], 1, 0);
        worktree.kind = NodeKind::Uncommitted;
        worktree.added = 1;
        let graph = graph(vec![tip, worktree]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let labels_end = tags_start(
            0,
            &layout.nodes.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(),
        ) + labels_width(&graph, &graph.nodes[0]);
        assert!(layout.nodes[1].0 - symbol() / 2. >= labels_end - LABEL_SPACING);
        assert_eq!(layout.nodes[1].2, layout.nodes[0].2, "on the commit's row");
    }

    #[test]
    fn clean_worktrees_at_a_tip_are_frames_as_drawn() {
        let clean = |lane: usize| {
            let mut worktree = node(lane, &[0], 1, 0);
            worktree.kind = NodeKind::Uncommitted;
            worktree
        };
        let graph = graph(vec![node(0, &[], 3, 0), clean(1), clean(2)]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        assert!(layout.detached.is_empty());
        assert_eq!(layout.framed, [1, 2]);
    }

    #[test]
    fn tags_along_one_line_share_a_row() {
        let tagged = |parents: &[usize], time: i64, tag: &str| GraphNode {
            tags: vec![tag.to_string()],
            ..node(0, parents, 1, time)
        };
        let graph = graph(vec![
            tagged(&[], 0, "v0.0.1"),
            tagged(&[0], 1, "v0.0.2"),
            node(0, &[1], 1, 2),
        ]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);
        let [first, second] = &layout.stashes[..] else {
            panic!("two tags")
        };
        assert!(first.tag && second.tag);
        assert!(first.y < layout.nodes[0].2, "above the line");
        assert_eq!(first.y, second.y, "one row");
        assert!(second.x >= first.x + label_width("v0.0.1"), "apart");
    }

    #[test]
    fn stashes_fork_up_onto_rows_of_their_own() {
        let mut stashed = node(0, &[], 1, 0);
        stashed.stashes = vec!["stash@{0}".to_string()];
        let graph = graph(vec![stashed, node(0, &[0], 1, 1)]);
        let layout = layout(&graph, WorktreeOrder::LastCommit);

        let [place] = &layout.stashes[..] else {
            panic!("one stash")
        };
        let main_y = layout.nodes[0].2;
        assert_eq!(place.node, 0);
        assert!(place.y < main_y, "above the main row");
        assert!(place.x > layout.nodes[0].1, "after its commit");
        assert_eq!(layout.nodes[1].2, main_y, "history stays in its row");
    }

    #[test]
    fn a_rebased_branch_says_what_its_commits_are() {
        let rebased = |name: &str, upstream: &str, lost: u32| wtf_core::Branch {
            name: name.to_string(),
            upstream: Some(upstream.to_string()),
            ahead: 20,
            behind: 7 + lost,
            divergence: Some(wtf_core::Divergence {
                new: 0,
                rewritten: 7,
                from_main: 13,
                lost,
            }),
            ..Default::default()
        };
        let graph = WorkflowGraph {
            main: "master".to_string(),
            branches: vec![
                rebased("fix", "origin/fix", 0),
                rebased("late", "origin/late", 2),
                rebased("sync-strip", "origin/wip", 0),
            ],
            ..Default::default()
        };
        // The commits by what they are, not by hash: nothing new, none lost.
        assert_eq!(sync_badge(&graph, "fix").as_deref(), Some("↻7"));
        assert_eq!(
            sync_tip(&graph, "fix").as_deref(),
            Some(
                "Rebased onto master: 7 rewritten, 13 from master. \
                 A force-push loses nothing on origin/fix."
            )
        );
        // What only the remote has is what a force-push drops.
        assert_eq!(sync_badge(&graph, "late").as_deref(), Some("↻7 ↓2"));
        assert!(
            sync_tip(&graph, "late")
                .unwrap()
                .ends_with("drops 2 commits only origin/late has.")
        );
        // Tracking an upstream of another name, it pushes to its own.
        assert_eq!(
            sync_tip(&graph, "sync-strip").as_deref(),
            Some(
                "Rebased onto master: 7 rewritten, 13 from master. \
                 A push goes to origin/sync-strip; origin/wip stays as it is."
            )
        );
    }
}
