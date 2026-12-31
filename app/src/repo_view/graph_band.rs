//! The graph band at the top and scrolling back through history.

use super::*;

/// An ↑ or ↓ step of the arrows, retraced when the opposite one follows:
/// whether down, whether between commits, with ⌥, and from where to where,
/// each a node and the commit picked in it.
pub(super) struct UpDown {
    down: bool,
    commits: bool,
    from: (usize, Option<String>),
    to: (usize, Option<String>),
}

/// Which edge a worktree row runs past, and where a click there goes: the
/// node its work starts at, or where its name sits in the list.
#[derive(Clone, Copy)]
enum Edge {
    Left(usize),
    Right(f32),
}

/// How tall the chips at the graph's edges are.
/// How tall the arrows at the graph's edges, to a worktree or its row's
/// ends out of view, are.
const AWAY_CHIP: f32 = 24.;
/// How near the right edge a worktree's name starts and still counts as out
/// of view.
const EDGE_ROOM: f32 = 24.;
/// How much of the worktree list scrolling to it shows.
const LIST_ROOM: f32 = 220.;

/// The graph band: how the graph is scrolled, laid out and hovered, and
/// how far back through history it reaches.
#[derive(Default)]
pub(super) struct GraphBand {
    pub scroll: ScrollHandle,
    /// The graph's width when last drawn, to keep the view still as it changes.
    pub width: Cell<f32>,
    /// How wide the graph's view was when last drawn.
    pub view_width: Cell<f32>,
    /// How far the graph moved ahead of a change in its view's width, as
    /// with a panel opening: what is left to move once the width shows.
    pub shifted: Cell<f32>,
    /// The graph's layout as last made, and what it was made from besides
    /// the graph, which drops it when it changes.
    pub layout: RefCell<Option<(LayoutKey, Rc<graph_view::Layout>)>>,
    /// A drag of the graph: where the mouse went down and the scroll then.
    pub drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// Set when a repository opens, until the graph is first laid out.
    pub scroll_to_end: Cell<bool>,
    /// The graph is scrolled away from its oldest and newest work, or has
    /// older commits to load, as last drawn.
    pub away: Cell<(bool, bool)>,
    /// Where the button back to the worktree in review points, when shown.
    pub worktree_arrow: Cell<Option<&'static str>>,
    /// Once the whole history is in, the graph scrolls to its first commit.
    pub scroll_to_start: Cell<bool>,
    /// How many commits before the graph's oldest node to bring in, grown
    /// by scrolling to its left edge; and whether more are on the way.
    pub history: usize,
    pub loading_older: bool,
    /// How far the graph has been pulled past its left edge, while a pull
    /// is on, and whether the last scroll left it at that edge.
    pub pull: Cell<Option<f32>>,
    pub at_left_edge: bool,
    /// A node selected from outside the graph, to scroll into view.
    pub reveal: Cell<Option<usize>>,
    pub hovered_node: Option<usize>,
    /// The ↑ and ↓ steps that led to the selection, the last one last.
    pub up_down: Vec<UpDown>,
    /// The worktree whose edge chevron the pointer is over, and whether on
    /// the left.
    pub edge_hovered: Option<(usize, bool)>,
}

/// Nodes as the arrow keys see them: a clean worktree is the frame around
/// its commit, not where its row puts it, so arrows pass it by, to the
/// commits around.
fn arrow_nodes(layout: &graph_view::Layout) -> Vec<(f32, f32, f32)> {
    let mut nodes = layout.nodes.clone();
    for &w in &layout.framed {
        nodes[w] = (f32::NAN, f32::NAN, f32::NAN);
    }
    nodes
}

impl RepoView {
    /// Saves the graph, as the band shows it now, to a PNG the user names.
    pub(super) fn save_graph_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.band.scroll.bounds();
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        // The picture is taken now, before the save panel covers anything.
        let png = crate::window_image::png(window, bounds);
        let name = crate::window_image::file_name(self.repo_path.as_deref());
        let path = cx.prompt_for_new_path(&crate::window_image::default_dir(), Some(&name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let result = png.and_then(|png| {
                std::fs::write(&path, png).map_err(|error| format!("{}: {error}", path.display()))
            });
            if let Err(error) = result {
                cx.update(|window, cx| {
                    let title = "Cannot save the graph image";
                    drop(window.prompt(PromptLevel::Critical, title, Some(&error), &["OK"], cx));
                })
                .ok();
            }
        })
        .detach();
    }

    /// Whether the graph shows the First and Latest buttons.
    pub(super) fn graph_away_now(&self) -> (bool, bool) {
        let full_width = self.band.width.get() + 2. * graph_view::MARGIN;
        let view = f32::from(self.band.scroll.bounds().size.width);
        let scrolled = -f32::from(self.band.scroll.offset().x);
        let shown = view > 0. && !self.graph.nodes.is_empty();
        // First at the left edge, while older commits are still to load;
        // Latest only when the newest work is more than two views away.
        (
            shown && scrolled <= 2. && self.graph.older > 0,
            shown && full_width - view - scrolled > 2. * view,
        )
    }

    /// An arrow key: the bar it points to from the selected one, as the
    /// graph is drawn, picked whole: the nearest that way, bars on its row
    /// or lane first. With nothing selected, it starts from the current
    /// worktree or the main branch. False when there is nothing that way.
    pub(super) fn step_node(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let layout = self.graph_layout();
        let from = self.arrow_start();
        let Some(&at) = from.and_then(|from| layout.nodes.get(from)) else {
            return false;
        };
        match graph_view::nearest(&arrow_nodes(&layout), at, key) {
            Some(next) if Some(next) != from => {
                self.select_and_reveal(next, cx);
                true
            }
            // At the left edge, older commits come in, as scrolling on past
            // it brings them; the next press goes on into them.
            None if key == "left" && self.graph.older > 0 => {
                self.load_older(cx);
                false
            }
            _ => false,
        }
    }

    /// The commit picked alone in the selected node: waiting for its
    /// node's commits, or picked in the list.
    fn picked_commit(&self) -> Option<String> {
        self.pending_commit
            .clone()
            .or_else(|| match self.narrowed[..] {
                [i] => self.commits.get(i).map(|commit| commit.id.clone()),
                _ => None,
            })
    }

    /// ↑ or ↓, between bars, or between commits with ⌥: back where the
    /// last step came from when it went the other way, so ↑ then ↓
    /// returns; else on to the nearest that way.
    pub(super) fn step_up_down(&mut self, down: bool, commits: bool, cx: &mut Context<Self>) {
        let spot = self.arrow_start().map(|node| (node, self.picked_commit()));
        let back = self.band.up_down.pop_if(|step| {
            Some(&step.to) == spot.as_ref() && step.commits == commits && step.down != down
        });
        // Still there, unless the graph changed since.
        let back = back.map(|step| step.from).filter(|(node, commit)| {
            self.graph.nodes.get(*node).is_some_and(|node| {
                commit
                    .as_ref()
                    .is_none_or(|id| node.commits.iter().any(|c| c.id == *id))
            })
        });
        if let Some((node, commit)) = back {
            match commit {
                Some(commit) => self.select_commit(node, commit, cx),
                None => self.select_and_reveal(node, cx),
            }
            cx.notify();
            return;
        }
        // Moved from elsewhere since, the steps lead back no more.
        if self
            .band
            .up_down
            .last()
            .is_some_and(|step| Some(&step.to) != spot.as_ref())
        {
            self.band.up_down.clear();
        }
        let key = if down { "down" } else { "up" };
        let moved = match commits {
            true => self.step_commit_across(key, cx),
            false => self.step_node(key, cx),
        };
        let to = self.arrow_start().map(|node| (node, self.picked_commit()));
        if moved && let (Some(from), Some(to)) = (spot, to) {
            self.band.up_down.push(UpDown {
                down,
                commits,
                from,
                to,
            });
        }
    }

    /// The node arrow keys move from: the last one selected, else the
    /// current worktree or the main branch.
    fn arrow_start(&self) -> Option<usize> {
        self.selected_nodes
            .last()
            .copied()
            .or_else(|| self.current_worktree())
            .or(self.graph.main_node)
    }

    /// ⌥↑ and ⌥↓: in the nearest bar above or below, the commit nearest the
    /// one picked, or the middle of the bar selected, as the graph is drawn.
    /// False when there is nothing that way.
    pub(super) fn step_commit_across(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let layout = self.graph_layout();
        let Some(from) = self.arrow_start() else {
            return false;
        };
        let Some(&(start, end, y)) = layout.nodes.get(from) else {
            return false;
        };
        let picked = self.picked_commit();
        let picked_x = picked
            .and_then(|id| {
                let commits = &self.graph.nodes[from].commits;
                commits.iter().position(|commit| commit.id == id)
            })
            .map(|k| graph_view::commit_x(&self.graph, &layout.nodes, from, k));
        let at = picked_x.map_or((start, end, y), |x| (x, x, y));
        let Some(next) = graph_view::nearest(&arrow_nodes(&layout), at, key) else {
            return false;
        };
        let x = picked_x.unwrap_or((start + end) / 2.);
        let commits = &self.graph.nodes[next].commits;
        let off = |k: usize| (graph_view::commit_x(&self.graph, &layout.nodes, next, k) - x).abs();
        match (0..commits.len()).min_by(|&a, &b| off(a).total_cmp(&off(b))) {
            Some(k) => self.select_commit(next, commits[k].id.clone(), cx),
            None => self.select_and_reveal(next, cx),
        }
        cx.notify();
        true
    }

    /// The branch selected, as its label's target: one node's last commit
    /// picked alone, or a lone commit, with a branch at it; a local branch
    /// before a remote one.
    pub(super) fn selected_branch(&self) -> Option<Target> {
        let [node] = self.selected_nodes[..] else {
            return None;
        };
        let node = &self.graph.nodes[node];
        let tip = node.commits.last()?;
        let picked = self.picked_commit();
        let branch = match picked {
            Some(id) => id == tip.id,
            None => node.commits.len() == 1,
        };
        if !branch || node.kind == wtf_core::NodeKind::Uncommitted {
            return None;
        }
        let remote = |name: &String| {
            self.graph
                .branches
                .iter()
                .any(|branch| branch.name == *name && branch.remote)
        };
        let name = node
            .refs
            .iter()
            .find(|name| !remote(name))
            .or(node.refs.first())?;
        Some(graph_view::label_target(&self.graph, name, tip.id.clone()))
    }

    /// ⌥← and ⌥→: the selected node's commits one by one, older or
    /// `newer`, as clicks on its beads pick them. Past either end of its
    /// run, the next node that way, at its nearer end.
    pub(super) fn step_commit(&mut self, newer: bool, cx: &mut Context<Self>) {
        let key = if newer { "right" } else { "left" };
        let [node] = self.selected_nodes[..] else {
            self.step_node(key, cx);
            return;
        };
        // Oldest first, as the beads run.
        let ids: Vec<String> = self.graph.nodes[node]
            .commits
            .iter()
            .map(|commit| commit.id.clone())
            .collect();
        let current = self.picked_commit();
        let at = current.and_then(|id| ids.iter().position(|c| *c == id));
        let next = match (at, newer) {
            // A lone commit is its node already.
            (None, _) if ids.len() <= 1 => None,
            (None, true) => Some(0),
            (None, false) => Some(ids.len() - 1),
            (Some(at), true) => (at + 1 < ids.len()).then_some(at + 1),
            (Some(at), false) => at.checked_sub(1),
        };
        if let Some(i) = next {
            self.select_commit(node, ids[i].clone(), cx);
            return;
        }
        if self.step_node(key, cx)
            && let [next] = self.selected_nodes[..]
        {
            let commits = &self.graph.nodes[next].commits;
            let end = if newer {
                commits.first()
            } else {
                commits.last()
            };
            if let Some(commit) = end {
                self.select_commit(next, commit.id.clone(), cx);
            }
        }
        cx.notify();
    }

    /// The current worktree's node: the last one selected, else the one
    /// this tab opened.
    pub(super) fn current_worktree(&self) -> Option<usize> {
        let path = self.command_path()?;
        let path = path.trim_end_matches('/');
        self.graph.nodes.iter().position(
            |node| matches!(&node.tip, Revision::Worktree(p) if p.trim_end_matches('/') == path),
        )
    }

    /// The current worktree, when the graph is scrolled away from it, and
    /// the arrow pointing to it.
    pub(super) fn worktree_away(
        &self,
        layout: &graph_view::Layout,
    ) -> Option<(usize, &'static str)> {
        let w = self.current_worktree()?;
        let (start, end, y) = *layout.nodes.get(w)?;
        let pad = graph_view::MARGIN;
        let (start, end, y) = (start + pad, end + pad, y + pad);
        let view = self.band.scroll.bounds().size;
        let (width, height) = (f32::from(view.width), f32::from(view.height));
        if width <= 0. {
            return None;
        }
        let offset = self.band.scroll.offset();
        let (left, top) = (-f32::from(offset.x), -f32::from(offset.y));
        // Above or below first, aslant when off to a side as well: a row
        // in view has its edge chevrons already.
        let side = if end < left {
            -1
        } else if start > left + width {
            1
        } else {
            0
        };
        let arrow = match (y < top, y > top + height, side) {
            (true, _, -1) => "↖",
            (true, _, 1) => "↗",
            (true, _, _) => "↑",
            (_, true, -1) => "↙",
            (_, true, 1) => "↘",
            (_, true, _) => "↓",
            (_, _, -1) => "←",
            (_, _, 1) => "→",
            _ => return None,
        };
        Some((w, arrow))
    }

    /// The current, selected or hovered worktrees' rows in view whose ends
    /// are out of it: on the left, where
    /// the work lies past the view's left edge, with the node it starts at;
    /// on the right, where the worktree's name in the list lies past the
    /// right edge, with where the name is.
    fn rows_out_of_view(&self, layout: &graph_view::Layout) -> Vec<(usize, f32, Edge)> {
        let view = self.band.scroll.bounds().size;
        let (width, height) = (f32::from(view.width), f32::from(view.height));
        if width <= 0. {
            return Vec::new();
        }
        let offset = self.band.scroll.offset();
        let (left, top) = (-f32::from(offset.x), -f32::from(offset.y));
        let pad = graph_view::MARGIN;
        // Only for the worktree in hand: the current one, one selected, or
        // one the pointer is on.
        let current = self.current_worktree();
        let wanted = |w: usize| {
            current == Some(w)
                || self.selected_nodes.contains(&w)
                || self.band.hovered_node == Some(w)
        };
        let mut rows = Vec::new();
        for (_, y, group) in &layout.leads {
            let Some(&w) = group.iter().find(|&&w| wanted(w)) else {
                continue;
            };
            let y = y + pad - top;
            // Whole, or not at all: a chip cut by the band's edge reads as
            // something else.
            if y < AWAY_CHIP / 2. || y > height - AWAY_CHIP / 2. {
                continue;
            }
            // Its mark, and the labels before it, all out of view.
            if layout.nodes[w].1 + pad < left {
                rows.push((w, y, Edge::Left(self.work_start(w))));
            }
            if let Some(x) = layout.list_x[w].filter(|x| x + pad > left + width - EDGE_ROOM) {
                rows.push((w, y, Edge::Right(x)));
            }
        }
        rows
    }

    /// Where a worktree's own work starts: back from its commit along its
    /// lane, short of the main line and release lines.
    fn work_start(&self, worktree: usize) -> usize {
        let nodes = &self.graph.nodes;
        let lane = nodes[worktree].lane;
        let mut at = nodes[worktree].parents.first().copied().unwrap_or(worktree);
        while let Some(&parent) = nodes[at].parents.first() {
            let node = &nodes[parent];
            let main = self.graph.on_main.get(parent).copied().unwrap_or(false);
            if node.lane != lane || main || node.channel {
                break;
            }
            at = parent;
        }
        at
    }

    /// At the view's edges, on each worktree row whose ends are out of
    /// view, a chevron over the graph pointing the way; while the pointer is
    /// over it, or over the worktree, it names the branch. A click goes
    /// there: to the work's start on the left, to the worktree's name on the
    /// right.
    fn edge_arrows(
        &self,
        layout: &graph_view::Layout,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.rows_out_of_view(layout)
            .into_iter()
            .map(|(w, y, edge)| {
                let node = &self.graph.nodes[w];
                let color = theme.lanes[node.lane % theme.lanes.len()];
                let left = matches!(edge, Edge::Left(_));
                let key = (w, left);
                let open = self.band.edge_hovered == Some(key) || self.band.hovered_node == Some(w);
                let name = match left {
                    true => node
                        .branch
                        .clone()
                        .unwrap_or_else(|| graph_view::worktree_label(node, self.worktree_names)),
                    // The worktree's folder: its branch has a label of its
                    // own on the row.
                    false => graph_view::worktree_label(node, graph_view::WorktreeNames::Folder),
                };
                let chevron = pointing(if left { "←" } else { "→" }, gpui::white());
                // The branch's standing, as its label shows it.
                let notes = match left {
                    true => node.branch.as_deref().and_then(|branch| {
                        graph_view::remote_notes(&self.graph, branch, gpui::white(), theme)
                    }),
                    false => None,
                };
                let text = open.then(|| div().flex().items_center().child(name).children(notes));
                div()
                    .id(("edge-arrow", w * 2 + usize::from(left)))
                    .absolute()
                    .map(|chip| match left {
                        true => chip.left(px(4.)),
                        false => chip.right(px(4.)),
                    })
                    .top(px(y - AWAY_CHIP / 2.))
                    .h(px(AWAY_CHIP))
                    .min_w(px(AWAY_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .rounded(px(AWAY_CHIP / 2.))
                    .bg(color)
                    .border_2()
                    .border_color(theme.graph_background)
                    .shadow_md()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(gpui::white())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(open, |chip| chip.px(px(8.)))
                    .map(|chip| match left {
                        true => chip.child(chevron).children(text),
                        false => chip.children(text).child(chevron),
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.band.edge_hovered = match hovered {
                            true => Some(key),
                            false => this.band.edge_hovered.filter(|&at| at != key),
                        };
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_scroll_wheel(cx.listener(Self::scroll_graph))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.band.edge_hovered = None;
                        match edge {
                            Edge::Left(start) => this.band.reveal.set(Some(start)),
                            Edge::Right(x) => this.scroll_to_list(x),
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// Scrolls the graph so the worktree list, at `x`, comes into view at
    /// the right, its names readable.
    fn scroll_to_list(&self, x: f32) {
        let view = f32::from(self.band.scroll.bounds().size.width);
        let max = f32::from(self.band.scroll.max_offset().width);
        let target = (x + graph_view::MARGIN + LIST_ROOM - view).clamp(0., max);
        let offset = self.band.scroll.offset();
        self.band.scroll.set_offset(point(px(-target), offset.y));
    }

    /// The arrow to the current worktree, out of view: at the edge it lies
    /// past, level with it, quiet until the pointer is over it, then with
    /// its name.
    fn worktree_arrow(
        &self,
        w: usize,
        arrow: &'static str,
        layout: &graph_view::Layout,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = &self.graph.nodes[w];
        let color = theme.lanes[node.lane % theme.lanes.len()];
        let name = graph_view::worktree_label(node, self.worktree_names);
        let key = (w, false);
        let open = self.band.edge_hovered == Some(key) || self.band.hovered_node == Some(w);
        let (_, end, y) = layout.nodes[w];
        let pad = graph_view::MARGIN;
        let view = self.band.scroll.bounds().size;
        let (width, height) = (f32::from(view.width), f32::from(view.height));
        let offset = self.band.scroll.offset();
        // Where it is, in the view, held inside the view's edges.
        let x = (end + pad + f32::from(offset.x)).clamp(12., (width - 12.).max(12.));
        let y = (y + pad + f32::from(offset.y)).clamp(12., (height - 12.).max(12.));
        let icon = || pointing(arrow, gpui::white());
        let text = open.then(|| div().child(name));
        // A filled disc in the worktree's color, its chevron white; with
        // the name beside it while the pointer is on it.
        let chip = div()
            .id("graph-worktree")
            .absolute()
            .h(px(AWAY_CHIP))
            .min_w(px(AWAY_CHIP))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .rounded(px(AWAY_CHIP / 2.))
            .bg(color)
            .border_2()
            .border_color(theme.graph_background)
            .shadow_md()
            .whitespace_nowrap()
            .cursor_pointer()
            .text_xs()
            .text_color(gpui::white())
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .when(open, |chip| chip.px(px(8.)))
            .map(|chip| match arrow {
                "→" | "↗" | "↘" => chip.children(text).child(icon()),
                _ => chip.child(icon()).children(text),
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.band.edge_hovered = match hovered {
                    true => Some(key),
                    false => this.band.edge_hovered.filter(|&at| at != key),
                };
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(cx.listener(Self::scroll_graph))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.band.edge_hovered = None;
                this.band.reveal.set(Some(w));
                cx.notify();
            }));
        let half = AWAY_CHIP / 2.;
        match arrow {
            "←" => chip.left(px(4.)).top(px(y - half)),
            "→" => chip.right(px(4.)).top(px(y - half)),
            // Up or down, it grows away from the nearer side edge; aslant,
            // it sits in its corner.
            "↑" | "↖" | "↗" => chip.top(px(4.)),
            _ => chip.bottom(px(4.)),
        }
        .map(|chip| match arrow {
            "←" | "→" => chip,
            "↖" | "↙" => chip.left(px(4.)),
            "↗" | "↘" => chip.right(px(4.)),
            _ if x > width / 2. => chip.right(px(width - x - half)),
            _ => chip.left(px(x - half)),
        })
        .into_any_element()
    }

    /// Scrolls the graph from a button floating over it, as if the button
    /// were not there.
    fn scroll_graph(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = event.delta.pixel_delta(px(20.));
        let offset = self.band.scroll.offset();
        let max = self.band.scroll.max_offset();
        let x = (offset.x + delta.x).clamp(-max.width, px(0.));
        let y = (offset.y + delta.y).clamp(-max.height, px(0.));
        self.band.scroll.set_offset(point(x, y));
        cx.stop_propagation();
        cx.notify();
    }

    /// Loads the whole history of the main branch and scrolls to its first
    /// commit.
    fn go_to_first_commit(&mut self, cx: &mut Context<Self>) {
        self.band.scroll_to_start.set(true);
        if self.graph.older > 0 && !self.band.loading_older {
            self.band.loading_older = true;
            self.band.history += self.graph.older;
            self.start_refresh(cx);
        }
        cx.notify();
    }

    /// Brings older commits into the graph, a step further back each time.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.band.loading_older || self.graph.older == 0 {
            return;
        }
        self.band.loading_older = true;
        self.band.history += HISTORY_STEP;
        self.start_refresh(cx);
        cx.notify();
    }

    /// Whether the repository has no commits yet: its graph holds nothing
    /// but its worktree.
    pub(super) fn no_commits(&self) -> bool {
        !self.graph.nodes.is_empty()
            && self.graph.nodes.iter().all(|node| node.parents.is_empty())
            && self.graph.main_node.is_none()
    }

    /// The graph's layout, made again only when the graph or what shapes it
    /// changes, not on every frame.
    pub(super) fn graph_layout(&self) -> Rc<graph_view::Layout> {
        let key = LayoutKey {
            order: self.worktree_order,
            style: preferences::graph(),
            zoom: graph_view::zoom().to_bits(),
            idle_days: self.graph.idle_days,
            sync_badges: preferences::sync_badges(),
            hour: now_seconds() / 3_600,
        };
        let mut cache = self.band.layout.borrow_mut();
        if let Some((cached, layout)) = cache.as_ref()
            && *cached == key
        {
            return layout.clone();
        }
        // A repository without commits has a worktree on nothing, which the
        // graph cannot draw: it lays out empty.
        let layout = match self.no_commits() {
            true => graph_view::layout(&WorkflowGraph::default(), self.worktree_order),
            false => graph_view::layout(&self.graph, self.worktree_order),
        };
        let layout = Rc::new(layout);
        *cache = Some((key, layout.clone()));
        layout
    }

    pub(super) fn graph_band(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(error) = &self.graph_error {
            return placeholder("Cannot read the repository", Some(error.clone()), theme);
        }
        if self.no_commits() {
            let next = "Stage your changes and commit them below to make the first one.";
            return div()
                .flex_none()
                .h(px(self.panel_sizes.graph.unwrap_or(MIN_PANEL_HEIGHT)))
                .border_b_1()
                .border_color(theme.separator)
                .child(placeholder("No commits yet", Some(next.to_string()), theme))
                .into_any_element();
        }
        let layout = self.graph_layout();
        // When the graph grows or shrinks, as attention changes, the view keeps
        // its distance from the newest work on the right instead of jumping.
        let previous = self.band.width.replace(layout.width);
        if previous > 0. && previous != layout.width {
            let offset = self.band.scroll.offset();
            let x = offset.x - px(layout.width - previous);
            self.band.scroll.set_offset(point(x.min(px(0.)), offset.y));
        }
        // When the view narrows or widens, as a side panel opens or closes,
        // the graph keeps its right edge where it was: what was at the right
        // stays in view, and the rest moves over.
        let view_width = f32::from(self.band.scroll.bounds().size.width);
        let was = self.band.view_width.replace(view_width);
        if was > 0. && view_width > 0. && was != view_width {
            let offset = self.band.scroll.offset();
            // The scroll range is still the old view's: narrower, it grows.
            let max = self.band.scroll.max_offset().width + px((was - view_width).max(0.));
            let moved = self.band.shifted.replace(0.);
            let x = (offset.x - px(was - view_width - moved)).clamp(-max, px(0.));
            self.band.scroll.set_offset(point(x, offset.y));
            // The view's new width is known only once drawn: draw again.
            cx.notify();
        }
        // A node selected from the commit list or Go To scrolls into view
        // when it is out of it; one picked in the graph already is in view.
        let view = self.band.scroll.bounds().size;
        // A repository opens with the graph scrolled to its newest work, its
        // top and right a little in from the band's edges; the margin past
        // them is there to scroll into.
        if view.width > px(0.)
            && !self.graph.nodes.is_empty()
            && self.band.scroll_to_end.replace(false)
        {
            let hidden = graph_view::MARGIN - GRAPH_EDGE;
            let width = layout.width + 2. * graph_view::MARGIN;
            let x = (width - f32::from(view.width) - hidden).max(0.);
            let height = layout.height + 2. * graph_view::MARGIN;
            let y = hidden.min((height - f32::from(view.height)).max(0.));
            self.band.scroll.set_offset(point(px(-x), px(-y)));
        }
        if let Some((start, end, y)) = self
            .band
            .reveal
            .get()
            .filter(|_| view.width > px(0.))
            .and_then(|node| {
                self.band.reveal.set(None);
                layout.nodes.get(node).copied()
            })
        {
            // In the scrolled content, the graph sits inside its margin.
            let pad = graph_view::MARGIN;
            let (start, end, y) = (start + pad, end + pad, y + pad);
            let (full_width, full_height) = (layout.width + 2. * pad, layout.height + 2. * pad);
            let (width, height) = (f32::from(view.width), f32::from(view.height));
            let offset = self.band.scroll.offset();
            let (left, top) = (-f32::from(offset.x), -f32::from(offset.y));
            let margin = 24.;
            let x = match start < left + margin || end > left + width - margin {
                true => ((start + end - width) / 2.).clamp(0., (full_width - width).max(0.)),
                false => left,
            };
            let y = match y < top + margin || y > top + height - margin {
                true => (y - height / 2.).clamp(0., (full_height - height).max(0.)),
                false => top,
            };
            self.band.scroll.set_offset(point(px(-x), px(-y)));
        }
        // As tall as the graph, up to a share of the window; then it scrolls.
        let most = f32::from(window.viewport_size().height) * MAX_GRAPH_SHARE;
        let height = self.panel_sizes.graph.unwrap_or(
            (layout.height + 2. * GRAPH_EDGE)
                .clamp(MIN_PANEL_HEIGHT.min(most), most.max(MIN_PANEL_HEIGHT)),
        );
        // Scrolled away from either end, a button goes there.
        if self.graph.older == 0
            && !self.band.loading_older
            && self.band.scroll_to_start.replace(false)
        {
            let offset = self.band.scroll.offset();
            self.band.scroll.set_offset(point(px(0.), offset.y));
        }
        let (first, away) = self.graph_away_now();
        self.band.away.set((first, away));
        let edges = self.edge_arrows(&layout, theme, cx);
        // On a row in view, the worktree has its edge chevrons already; the
        // arrow to it is for when its row is above or below the view.
        let worktree = self
            .worktree_away(&layout)
            .filter(|&(_, arrow)| arrow != "←" && arrow != "→");
        self.band
            .worktree_arrow
            .set(worktree.map(|(_, arrow)| arrow));
        // Scrolled away from the current worktree, an arrow at the edge on
        // its way points to it, as the leads' arrows do; a click goes there.
        let worktree_away =
            worktree.map(|(w, arrow)| self.worktree_arrow(w, arrow, &layout, theme, cx));
        let away = away && worktree_away.is_none();
        // Cmd and the wheel zoom the graph about the pointer, taken before
        // the graph scrolls with it.
        let scroll = self.band.scroll.clone();
        let view = cx.entity().downgrade();
        let zoom_wheel = gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Capture
                        || !event.modifiers.platform
                        || !bounds.contains(&event.position)
                    {
                        return;
                    }
                    cx.stop_propagation();
                    let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
                    let old = graph_view::zoom();
                    graph_view::set_zoom(old * (delta * 0.005).exp());
                    let k = graph_view::zoom() / old;
                    // The point under the pointer stays there; the margin
                    // around the graph keeps its size.
                    let pad = graph_view::MARGIN;
                    let view_origin = scroll.bounds().origin;
                    let offset = scroll.offset();
                    let at = |pointer: Pixels, origin: Pixels, offset: Pixels| {
                        let local = f32::from(pointer - origin);
                        let content = local - f32::from(offset);
                        px((local - (pad + (content - pad) * k)).min(0.))
                    };
                    scroll.set_offset(point(
                        at(event.position.x, view_origin.x, offset.x),
                        at(event.position.y, view_origin.y, offset.y),
                    ));
                    view.update(cx, |_, cx| cx.notify()).ok();
                });
            },
        )
        .absolute()
        .size_full();
        // A commit stepped to shows as picked at once, before its node's
        // commits load, so its whole node does not flash selected.
        let picked: Vec<String> = match &self.pending_commit {
            Some(id) => vec![id.clone()],
            None => self
                .narrowed
                .iter()
                .filter_map(|&i| self.commits.get(i))
                .map(|commit| commit.id.clone())
                .collect(),
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(height))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .bg(theme.graph_background)
                    .on_scroll_wheel(cx.listener(Self::pull_older))
                    // A press on nothing in particular grabs the graph to drag.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            // The arrow keys then move about the graph.
                            this.focus.focus(window);
                            if this.band.hovered_node.is_none() {
                                this.band.drag = Some((event.position, this.band.scroll.offset()));
                                cx.notify();
                            }
                        }),
                    )
                    .when(self.band.drag.is_some(), |graph| {
                        graph.cursor(CursorStyle::ClosedHand)
                    })
                    .relative()
                    .child(zoom_wheel)
                    .child(div().flex_1().min_w_0().h_full().child(graph_view::render(
                        &self.graph,
                        &layout,
                        graph_view::Marks {
                            selected: &self.selected_nodes,
                            picked: &picked,
                            pull: match self.band.loading_older {
                                true => Some(1.),
                                false => self.band.pull.get().map(|pull| pull / PULL_DISTANCE),
                            },
                            hovered: self.band.hovered_node,
                            stash: self.stash_view.as_ref().map(|stash| stash.name.as_str()),
                            current: self.current_worktree(),
                        },
                        &self.band.scroll,
                        theme,
                        cx,
                    )))
                    .children(edges)
                    .children(worktree_away)
                    .when(away, |graph| {
                        graph.child(
                            graph_button("graph-latest", "Latest →", theme)
                                .right(px(10.))
                                .on_scroll_wheel(cx.listener(Self::scroll_graph))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.band.scroll_to_end.set(true);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(first, |graph| {
                        let label = match self.band.loading_older && self.band.scroll_to_start.get()
                        {
                            true => "Loading history…",
                            false => "← First commit",
                        };
                        graph.child(
                            graph_button("graph-first", label, theme)
                                .left(px(10.))
                                .on_scroll_wheel(cx.listener(Self::scroll_graph))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.go_to_first_commit(cx)),
                                ),
                        )
                    }),
            )
            .child(border_handle("graph-border", theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = Some(Border::Graph);
                    cx.stop_propagation();
                }),
            ))
            .into_any_element()
    }
}

/// A chevron pointing the way `arrow` does, ←, →, ↑ or ↓, drawn the same
/// whichever way, on its box's centre.
fn pointing(arrow: &'static str, color: gpui::Hsla) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let c = bounds.center();
            let (half, depth) = (bounds.size.width * 0.4, bounds.size.width * 0.22);
            // Its tip and two ends, as for →, turned the way it points.
            let angle: f32 = match arrow {
                "↘" => 45.,
                "↓" => 90.,
                "↙" => 135.,
                "←" => 180.,
                "↖" => 225.,
                "↑" => 270.,
                "↗" => 315.,
                _ => 0.,
            };
            let (sin, cos) = angle.to_radians().sin_cos();
            let turn = |along: Pixels, across: Pixels| {
                point(
                    c.x + along * cos - across * sin,
                    c.y + along * sin + across * cos,
                )
            };
            let mut path = gpui::PathBuilder::stroke(px(2.));
            path.move_to(turn(-depth, -half));
            path.line_to(turn(depth, px(0.)));
            path.line_to(turn(-depth, half));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .size(px(12.))
}
