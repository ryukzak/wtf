use std::path::Path;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, DragMoveEvent, Entity, ExternalPaths,
    MouseButton, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div,
    point, prelude::*, px, size,
};

use crate::recent;
use crate::repo_view::RepoView;
use crate::theme::Theme;

actions!(
    wtf,
    [
        NewTab,
        CloseTab,
        CloseWindow,
        NextTab,
        PreviousTab,
        ReopenClosedTab,
        ClearRecent
    ]
);

/// Brings the tab at a place in the tab bar to the front; ⌘9 always the
/// last one, as in Safari.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = wtf, no_json)]
pub struct SelectTab {
    pub index: usize,
}

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = wtf, no_json)]
pub struct OpenPath {
    pub path: String,
}

pub const TAB_BAR_HEIGHT: f32 = 42.;
/// Tabs stand on the bar's bottom edge.
const TAB_HEIGHT: f32 = 34.;
/// Room on the left of the tab bar for the window's traffic lights.
const TRAFFIC_LIGHTS: f32 = 80.;
const MAX_TAB_WIDTH: f32 = 200.;

/// A window of repository tabs.
pub struct Workspace {
    tabs: Vec<Entity<RepoView>>,
    /// The window's one shell, which its tabs share: it goes to the shown
    /// tab's worktree.
    terminal: Entity<crate::terminal_view::TerminalView>,
    active: usize,
    /// Repositories of closed tabs, the last closed at the end.
    closed: Vec<String>,
    /// A press landed on a tab or button, not on the bar's empty part.
    tab_pressed: bool,
    /// While a tab is dragged: which, the tab it is over, and the gap
    /// between tabs it would go to, the gap before tab `n` being `n`.
    drop_at: Option<(usize, usize, usize)>,
    /// Whether the window was last set to hold still, so moves of the mouse
    /// need not tell macOS again.
    held_still: bool,
    /// The options of the Pull (`false`) or Push (`true`) button, open.
    sync_menu: Option<bool>,
    /// A menu closed by the press that began a click, so the click on its
    /// chevron does not open it again.
    sync_menu_closed: Option<(bool, std::time::Instant)>,
    /// The list of every tab and its worktrees, open; and when a click
    /// outside it last closed it, so the click on its button does not open
    /// it again.
    tabs_menu: bool,
    tabs_menu_closed: Option<std::time::Instant>,
}

/// How many closed tabs the window can reopen.
const MAX_CLOSED: usize = 20;

/// A tab being dragged to a new place in the tab bar.
struct DraggedTab {
    index: usize,
    title: String,
}

/// What follows the mouse while a tab is dragged, and a button's tooltip.
pub(crate) struct TabPreview(pub(crate) String);

impl Render for TabPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_xs()
            .shadow_md()
            .child(self.0.clone())
    }
}

/// Opens a window with a tab for each path, or one empty tab.
pub fn open_window(paths: Vec<String>, cx: &mut App) {
    let tabs = paths
        .into_iter()
        .map(|path| crate::session::Tab {
            path,
            panels: Vec::new(),
        })
        .collect();
    open_window_at(tabs, 0, None, cx);
}

/// Opens a window on `tabs`, with the `active` one in front, where
/// `place` says, or where a new window goes.
pub fn open_window_at(
    tabs: Vec<crate::session::Tab>,
    active: usize,
    place: Option<WindowBounds>,
    cx: &mut App,
) {
    // Each new window steps down and right from the last, as macOS cascades.
    let mut bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
    let step = px(28. * cx.windows().len() as f32);
    bounds.origin = point(bounds.origin.x + step, bounds.origin.y + step);
    let options = WindowOptions {
        window_bounds: Some(place.unwrap_or(WindowBounds::Windowed(bounds))),
        // The tab bar is drawn in the title bar, next to the traffic lights.
        titlebar: Some(TitlebarOptions {
            title: Some("wtf".into()),
            appears_transparent: true,
            // Level with the tab titles: the buttons are 14pt tall.
            traffic_light_position: Some(point(px(12.), px(TAB_BAR_HEIGHT - TAB_HEIGHT / 2. - 7.))),
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        cx.new(|cx| Workspace::new(tabs, active, window, cx))
    });
    if let Err(error) = opened {
        eprintln!("cannot open a window: {error}");
    }
}

impl Workspace {
    fn new(
        saved: Vec<crate::session::Tab>,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Moved or resized, the window is drawn again, which saves its place.
        cx.observe_window_bounds(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.activate(this.active, window, cx);
            } else if let Some(tab) = this.tabs.get(this.active) {
                tab.update(cx, |tab, _| tab.set_window_inactive());
            }
        })
        .detach();
        let dir = saved
            .get(active)
            .or(saved.first())
            .map(|tab| tab.path.clone())
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| "/".to_string());
        let terminal = cx.new(|cx| crate::terminal_view::TerminalView::new(dir, cx));
        cx.subscribe_in(
            &terminal,
            window,
            |this, _, moved: &crate::terminal_view::ShellMoved, window, cx| {
                this.shell_moved(&moved.0, window, cx)
            },
        )
        .detach();
        let mut tabs: Vec<Entity<RepoView>> = saved
            .into_iter()
            .map(|saved| {
                let tab = Self::new_tab(Some(saved.path), &terminal, window, cx);
                tab.update(cx, |tab, cx| tab.restore_panels(&saved.panels, cx));
                tab
            })
            .collect();
        if tabs.is_empty() {
            tabs.push(Self::new_tab(None, &terminal, window, cx));
        }
        let mut workspace = Self {
            tabs,
            terminal,
            active: 0,
            closed: Vec::new(),
            tab_pressed: false,
            drop_at: None,
            held_still: false,
            sync_menu: None,
            sync_menu_closed: None,
            tabs_menu: false,
            tabs_menu_closed: None,
        };
        workspace.activate(active, window, cx);
        workspace
    }

    fn new_tab(
        path: Option<String>,
        terminal: &Entity<crate::terminal_view::TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RepoView> {
        let terminal = terminal.clone();
        cx.new(|cx| {
            let mut view = RepoView::new(terminal, window, cx);
            if let Some(path) = path {
                view.open(path, cx);
            }
            view
        })
    }

    /// Shows a tab; only the active tab drives the menu bar and has focus.
    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        for (k, tab) in self.tabs.iter().enumerate() {
            let active = k == self.active;
            tab.update(cx, |tab, cx| tab.set_active(active, window, cx));
        }
        cx.notify();
    }

    /// Opens a repository: in the current tab when it is empty, in the tab
    /// that already shows it, or in a new tab.
    fn open_path(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let showing =
            |tab: &Entity<RepoView>, cx: &App| tab.read(cx).repo_path().map(str::to_string);
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| showing(tab, cx).as_deref() == Some(path.as_str()))
        {
            self.activate(index, window, cx);
        } else if showing(&self.tabs[self.active], cx).is_none() {
            self.tabs[self.active].update(cx, |tab, cx| tab.open(path, cx));
            self.activate(self.active, window, cx);
        } else {
            self.tabs
                .push(Self::new_tab(Some(path), &self.terminal, window, cx));
            self.activate(self.tabs.len() - 1, window, cx);
        }
    }

    /// The shell went to `dir`, by hand: the tab and worktree holding it are
    /// shown, the deepest when one holds another. A repository no tab holds
    /// opens in a new one; outside any, an empty tab shows, made if none.
    fn shell_moved(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::preferences::terminal_switch() {
            return;
        }
        // Typing goes on in the terminal, whichever tab shows now.
        let typing = self.terminal.read(cx).is_focused(window);
        self.show_folder(dir, window, cx);
        if typing {
            self.terminal.read(cx).focus(window);
        }
    }

    fn show_folder(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        let inside = |root: &str| {
            let root = root.trim_end_matches('/');
            dir == root || dir.starts_with(&format!("{root}/"))
        };
        let found = self
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(index, tab)| {
                let view = tab.read(cx);
                let repo = view.repo_path().map(str::to_string);
                let worktrees = view.worktrees().into_iter().map(|(path, _, _)| path);
                repo.into_iter()
                    .chain(worktrees)
                    .map(move |root| (index, root))
                    .collect::<Vec<_>>()
            })
            .filter(|(_, root)| inside(root))
            .max_by_key(|(index, root)| (root.trim_end_matches('/').len(), *index == self.active));
        let Some((index, root)) = found else {
            // Found by its `.git`, without asking git: a failed git command
            // would print in the terminal at every cd outside a repository.
            let root = std::path::Path::new(dir)
                .ancestors()
                .find(|folder| folder.join(".git").exists());
            match root {
                Some(root) => self.open_path(root.to_string_lossy().into_owned(), window, cx),
                None => match self
                    .tabs
                    .iter()
                    .position(|tab| tab.read(cx).repo_path().is_none())
                {
                    Some(empty) if empty != self.active => self.activate(empty, window, cx),
                    Some(_) => {}
                    None => self.add_empty_tab(window, cx),
                },
            }
            return;
        };
        if index != self.active {
            self.activate(index, window, cx);
        }
        let shown = self.tabs[index].read(cx).worktree();
        if shown.as_deref().map(|path| path.trim_end_matches('/'))
            != Some(root.trim_end_matches('/'))
        {
            self.tabs[index].update(cx, |tab, cx| tab.reveal_file(root, cx));
        }
    }

    fn add_empty_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs
            .push(Self::new_tab(None, &self.terminal, window, cx));
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Closes a tab; closing the last one closes the window.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            window.remove_window();
            return;
        }
        let tab = self.tabs.remove(index);
        if let Some(path) = tab.read(cx).repo_path() {
            self.closed.push(path.to_string());
            let extra = self.closed.len().saturating_sub(MAX_CLOSED);
            self.closed.drain(..extra);
        }
        let active = if self.active > index {
            self.active - 1
        } else {
            self.active
        };
        self.activate(active, window, cx);
    }

    /// Reopens the last closed tab; each further call goes back one more.
    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.closed.pop() {
            self.open_path(path, window, cx);
        }
    }

    /// Moves a tab to where another one is, keeping the same tab active.
    fn move_tab(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.tabs[self.active].clone();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        let index = self.tabs.iter().position(|tab| *tab == active).unwrap_or(0);
        self.activate(index, window, cx);
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        let next = match forward {
            true => (self.active + 1) % count,
            false => (self.active + count - 1) % count,
        };
        self.activate(next, window, cx);
    }

    fn tab_bar(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut bar = div()
            .id("tab-bar")
            .flex()
            .flex_none()
            .items_end()
            .h(px(TAB_BAR_HEIGHT))
            // Full screen hides the traffic lights, so tabs start at the edge.
            .pl(px(match window.is_fullscreen() {
                true => 8.,
                false => TRAFFIC_LIGHTS,
            }))
            .pr(px(8.))
            .bg(theme.graph_background)
            .border_b_1()
            .border_color(theme.separator)
            .text_size(px(13.))
            // The empty part of the bar moves the window, as a title bar does;
            // a press on a tab or button is theirs, so a tab can be dragged.
            // The window is movable only for that move: macOS would else
            // start moving it on a press anywhere in the bar, a tab's too,
            // before the tab hears of it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    if !std::mem::take(&mut this.tab_pressed) {
                        this.held_still = false;
                        set_window_movable(window, true);
                        drag_window(window);
                    }
                }),
            )
            .on_click(|event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            });
        for (index, tab) in self.tabs.iter().enumerate() {
            let view = tab.read(cx);
            let title = view.tab_title().unwrap_or_else(|| "New Tab".to_string());
            let active = index == self.active;
            let changing = view.changing();
            // A thin divider parts two inactive tabs, as in Safari.
            let divided = index > 0 && !active && index - 1 != self.active;
            let group = SharedString::from(format!("tab-{index}"));
            let dragged = DraggedTab {
                index,
                title: title.clone(),
            };
            let divider = self.divider(divided, self.drops_into(index, cx), theme);
            bar = bar.child(
                div()
                    .id(("tab", index))
                    .group(group.clone())
                    // Dragging a tab onto another moves it there.
                    .on_drag(dragged, |tab, _, _, cx| {
                        cx.new(|_| TabPreview(tab.title.clone()))
                    })
                    .on_drag_move(cx.listener(
                        move |this, event: &DragMoveEvent<DraggedTab>, _, cx| {
                            // A tab dropped on another goes right after it;
                            // the first tab's left half puts it first.
                            let position = event.event.position;
                            let at = event.bounds.contains(&position).then(|| {
                                let left = position.x < event.bounds.center().x;
                                match index == 0 && left {
                                    true => (event.drag(cx).index, index, 0),
                                    false => (event.drag(cx).index, index, index + 1),
                                }
                            });
                            let here = this.drop_at.is_some_and(|(_, over, _)| over == index);
                            if at.is_some() && at != this.drop_at {
                                this.drop_at = at;
                            } else if at.is_none() && here {
                                this.drop_at = None;
                            } else {
                                return;
                            }
                            cx.notify();
                        },
                    ))
                    .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                        let gap = match this.drop_at.take() {
                            Some((_, _, gap)) => gap,
                            None => index + 1,
                        };
                        let to = if gap > dragged.index { gap - 1 } else { gap };
                        this.move_tab(dragged.index, to, window, cx)
                    }))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .max_w(px(MAX_TAB_WIDTH))
                    .h(px(TAB_HEIGHT))
                    // Even on both sides, so the title is centred; the close
                    // button floats over the left side, taking no room.
                    .px(px(22.))
                    .rounded_t(px(6.))
                    .border_1()
                    .border_b_0()
                    .map(|tab| match active {
                        true => tab
                            .bg(theme.background)
                            .border_color(theme.separator)
                            .font_weight(gpui::FontWeight::MEDIUM),
                        false => tab
                            .border_color(gpui::transparent_black())
                            .text_color(theme.foreground.opacity(0.75))
                            .hover(|tab| tab.bg(theme.selection)),
                    })
                    .children(divider)
                    .cursor_pointer()
                    // The title bar would move the window with the tab; it holds
                    // still until the mouse comes up.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, _| {
                            this.tab_pressed = true;
                            set_window_movable(window, false);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate(index, window, cx);
                    }))
                    // The close button leads, as in Safari and Finder tabs.
                    .child(
                        div()
                            .id(("tab-close", index))
                            .absolute()
                            .left(px(5.))
                            .px(px(2.))
                            .rounded(px(3.))
                            .opacity(if active { 0.6 } else { 0. })
                            .group_hover(group, |close| close.opacity(1.))
                            .hover(|close| close.bg(theme.selection))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            }))
                            .child("×"),
                    )
                    .child(div().truncate().child(title))
                    // Work under way in the repository, as an agent's: a
                    // line along the tab's foot, to find it at a glance.
                    .when(changing, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .bottom(px(1.))
                                .left(px(16.))
                                .right(px(16.))
                                .h(px(2.5))
                                .rounded(px(1.25))
                                .bg(theme.accent),
                        )
                    }),
            );
        }
        let end = self.divider(false, self.drops_into(self.tabs.len(), cx), theme);
        bar.child(
            div()
                .id("tab-new")
                .relative()
                .children(end)
                .flex()
                .items_center()
                .h(px(TAB_HEIGHT))
                .px(px(8.))
                .text_color(theme.secondary)
                .rounded(px(4.))
                .hover(|new| new.bg(theme.selection))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.tab_pressed = true),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.add_empty_tab(window, cx);
                }))
                .child("+"),
        )
        .child(div().flex_1())
        .child({
            let repo = self.tabs[self.active].read(cx).repo_path().is_some();
            // Centred in the bar, whose tabs sit at its bottom; the picker
            // first, so a longer name moves no other button.
            div()
                .h_full()
                .flex()
                .items_center()
                .mr(px(8.))
                .child(self.tabs_button(theme, window, cx))
                .when(repo, |group| {
                    group
                        .child(self.sync_button(false, theme, cx))
                        .child(self.sync_button(true, theme, cx))
                        .child(self.fetch_button(theme, cx))
                        .children(self.submodule_button(theme, cx))
                })
        })
    }

    /// Whether a dragged tab would go into the gap before tab `gap`, where
    /// it would move.
    fn drops_into(&self, gap: usize, cx: &App) -> bool {
        self.drop_at.is_some_and(|(from, _, at)| {
            cx.has_active_drag() && at == gap && gap != from && gap != from + 1
        })
    }

    /// The line at a tab's left: a divider between inactive tabs, lit where
    /// a dragged tab would go.
    fn divider(&self, divided: bool, lit: bool, theme: &Theme) -> Option<gpui::Div> {
        (divided || lit).then(|| {
            let line = div().absolute();
            match lit {
                // Centred on the divider, and taller and thicker than it.
                true => line
                    .left(px(-1.5))
                    .top(px(4.))
                    .bottom(px(4.))
                    .w(px(4.))
                    .rounded(px(2.))
                    .bg(theme.accent),
                false => line
                    .left_0()
                    .top(px(9.))
                    .bottom(px(9.))
                    .border_l_1()
                    .border_color(theme.separator),
            }
        })
    }

    /// Fetches every remote now, as the background fetches do; the graph
    /// then marks branches whose remote is gone. It deletes nothing.
    fn fetch_button(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.tabs[self.active].read(cx);
        let running = view.fetching();
        let last = view
            .fetched_at()
            .map(|at| crate::repo_view::ago(at, crate::repo_view::now_seconds()));
        div()
            .id("fetch-run")
            .flex()
            .items_center()
            .gap(px(4.))
            .ml(px(6.))
            .px(px(8.))
            .h(px(24.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .cursor_pointer()
            .hover(|button| button.bg(theme.selection))
            .when(running, |button| button.text_color(theme.secondary))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.tab_pressed = true;
                    set_window_movable(window, false);
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.sync_menu = None;
                this.tabs[this.active].update(cx, |view, cx| view.fetch_now(cx));
            }))
            // ↻ is of the arrows of Pull and Push; while fetching, the
            // working mark in its place keeps the button's size.
            .child(match running {
                true => crate::repo_view::working_mark(
                    "fetch-working",
                    crate::preferences::ui_size(),
                    theme,
                )
                .into_any_element(),
                false => div().child("↻").into_any_element(),
            })
            .tooltip(move |_, cx| {
                let text = match &last {
                    Some(age) => format!("Fetch all remotes · last {age}"),
                    None => "Fetch all remotes".to_string(),
                };
                cx.new(|_| TabPreview(text)).into()
            })
    }

    /// Initializes and updates the submodules, in a repository with any:
    /// how many are not checked out as recorded shows on it.
    fn submodule_button(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        use wtf_core::SubmoduleSync;
        let view = self.tabs[self.active].read(cx);
        let states = view.submodule_states();
        if states.is_empty() {
            return None;
        }
        let running = view.updating_submodules();
        let behind: Vec<String> = states
            .iter()
            .filter(|(_, state)| *state != SubmoduleSync::Current)
            .map(|(path, state)| match state {
                SubmoduleSync::Missing => format!("{path}: not checked out"),
                SubmoduleSync::Moved => format!("{path}: at another commit"),
                SubmoduleSync::Conflict => format!("{path}: in conflict"),
                SubmoduleSync::Current => String::new(),
            })
            .collect();
        let count = behind.len();
        let total = states.len();
        Some(
            div()
                .id("submodules-run")
                .flex()
                .items_center()
                .gap(px(4.))
                .ml(px(6.))
                .px(px(8.))
                .h(px(24.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.separator)
                .bg(theme.background)
                .cursor_pointer()
                .hover(|button| button.bg(theme.selection))
                .when(running, |button| button.text_color(theme.secondary))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, _| {
                        this.tab_pressed = true;
                        set_window_movable(window, false);
                    }),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.sync_menu = None;
                    this.tabs[this.active].update(cx, |view, cx| view.update_submodules(cx));
                }))
                .child(match running {
                    true => crate::repo_view::working_mark(
                        "submodules-working",
                        crate::preferences::ui_size(),
                        theme,
                    )
                    .into_any_element(),
                    false => div().child("⧉").into_any_element(),
                })
                .when(count > 0 && !running, |button| {
                    button.child(count.to_string())
                })
                .tooltip(move |_, cx| {
                    let mut text = "git submodule update --init --recursive".to_string();
                    match count {
                        0 => text.push_str(&format!(
                            "\n{} checked out as recorded",
                            match total {
                                1 => "The submodule is".to_string(),
                                n => format!("All {n} submodules are"),
                            }
                        )),
                        _ => {
                            for line in &behind {
                                text.push('\n');
                                text.push_str(line);
                            }
                        }
                    }
                    cx.new(|_| TabPreview(text.clone())).into()
                }),
        )
    }

    /// The Pull or Push button: its main part runs the chosen option, its
    /// chevron lists the options to choose from. Counts show what waits.
    fn sync_button(&self, push: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.tabs[self.active].read(cx);
        let (ahead, behind) = view.sync_counts();
        let running = view.syncing() == Some(push);
        let (arrow, count) = match push {
            true => ("↑", ahead),
            false => ("↓", behind),
        };
        let option = crate::preferences::sync_option(push, view.repo_path().unwrap_or_default());
        let options = crate::sync::options(push);
        let label = options
            .get(option)
            .map(|option| crate::sync::label(push, option))
            .unwrap_or_default();
        let open = self.sync_menu == Some(push);
        let part = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .h_full()
                .cursor_pointer()
                .hover(|part| part.bg(theme.selection))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, _| {
                        this.tab_pressed = true;
                        set_window_movable(window, false);
                    }),
                )
        };
        div()
            .flex()
            .items_center()
            .ml(px(6.))
            .h(px(24.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .overflow_hidden()
            .child(
                part(if push { "push-run" } else { "pull-run" })
                    .gap(px(4.))
                    .px(px(8.))
                    .when(running, |part| part.text_color(theme.secondary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.sync_menu = None;
                        this.tabs[this.active].update(cx, |view, cx| view.sync(push, option, cx));
                    }))
                    .child(arrow)
                    .when(count > 0, |part| part.child(count.to_string()))
                    .when(running, |part| part.child("…"))
                    .tooltip(move |_, cx| cx.new(|_| TabPreview(format!("git {label}"))).into()),
            )
            .child(div().w(px(1.)).h_full().bg(theme.separator))
            .child(
                part(if push { "push-options" } else { "pull-options" })
                    .px(px(5.))
                    .when(open, |part| part.bg(theme.selection))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let just_closed = this.sync_menu_closed.take().is_some_and(|(menu, at)| {
                            menu == push && at.elapsed() < std::time::Duration::from_millis(500)
                        });
                        this.sync_menu = match (this.sync_menu, just_closed) {
                            (Some(shown), _) if shown == push => None,
                            (_, true) => None,
                            _ => Some(push),
                        };
                        cx.notify();
                    }))
                    .child(crate::repo_view::chevron(
                        true,
                        theme.secondary,
                        (crate::preferences::ui_size() * 0.75).round(),
                    )),
            )
    }

    /// The options of the open Pull or Push menu: each runs at once; the one
    /// marked is what the button runs, as the project's settings choose.
    fn sync_menu(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let push = self.sync_menu?;
        let options = crate::sync::options(push);
        let repo = self.tabs[self.active]
            .read(cx)
            .repo_path()
            .unwrap_or_default();
        let chosen = crate::preferences::sync_option(push, repo);
        let rows = options.iter().enumerate().map(|(k, option)| {
            div()
                .id(("sync-option", k))
                .flex()
                .items_center()
                .gap(px(24.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|row| row.bg(theme.selection))
                .when(k == chosen, |row| row.bg(theme.selection.opacity(0.5)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sync_menu = None;
                    this.tabs[this.active].update(cx, |view, cx| view.sync(push, k, cx));
                }))
                .child(div().flex_none().child(crate::sync::label(push, option)))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .italic()
                        .text_color(theme.secondary)
                        .child(option.about),
                )
        });
        // With more than one remote, the Push menu picks where it goes.
        let view = self.tabs[self.active].read(cx);
        let remotes = match push {
            true => view
                .remotes()
                .iter()
                .map(|remote| remote.name.clone())
                .collect(),
            false => Vec::new(),
        };
        let target = view.push_remote();
        let to = (remotes.len() > 1).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .pt(px(4.))
                .pb(px(6.))
                .mb(px(2.))
                .border_b_1()
                .border_color(theme.separator)
                .child(div().text_color(theme.secondary).child("Push to"))
                .children(remotes.into_iter().map(|remote| {
                    let picked = remote == target;
                    div()
                        .id(SharedString::from(format!("push-to-{remote}")))
                        .px(px(8.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(match picked {
                            true => theme.accent,
                            false => theme.separator,
                        })
                        .when(picked, |chip| chip.bg(theme.selection))
                        .cursor_pointer()
                        .hover(|chip| chip.bg(theme.selection))
                        .child(remote.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let remote = remote.clone();
                            this.tabs[this.active]
                                .update(cx, |view, cx| view.set_push_remote(remote, cx));
                        }))
                }))
        });
        let width = f32::from(window.viewport_size().width);
        let panel = div()
            .id("sync-menu")
            .occlude()
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                this.sync_menu = None;
                this.sync_menu_closed = Some((push, std::time::Instant::now()));
                cx.notify();
            }))
            .children(to)
            .children(rows);
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Corner::TopRight)
                    .position(point(px(width - 8.), px(TAB_BAR_HEIGHT)))
                    .child(panel),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

impl Workspace {
    /// The button before Pull and Push: the branch of the worktree they and
    /// the commands act on, its folder in the tooltip; a click lists every
    /// tab and its worktrees.
    fn tabs_button(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = self.tabs[self.active].read(cx);
        let worktree = view.worktree().map(|path| folder_name(&path));
        let branch = view.worktree_branch();
        let button = div()
            .id("tabs-menu-button")
            .flex()
            .items_center()
            .gap(px(6.))
            .ml(px(6.))
            .px(px(8.))
            .h(px(24.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .when(self.tabs_menu, |button| button.bg(theme.selection))
            .hover(|button| button.bg(theme.selection))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.tab_pressed = true),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                let just_closed = this
                    .tabs_menu_closed
                    .take()
                    .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500));
                this.tabs_menu = !this.tabs_menu && !just_closed;
                cx.notify();
            }))
            .children(branch)
            .child(crate::repo_view::chevron(
                true,
                theme.secondary,
                (crate::preferences::ui_size() * 0.75).round(),
            ))
            .when_some(worktree, |button, folder| {
                button.tooltip(move |_, cx| {
                    let text = format!("Worktree {folder}");
                    cx.new(|_| TabPreview(text)).into()
                })
            });
        // The list drops from under the button's left edge.
        div().relative().child(button).children(
            self.tabs_menu(theme, window, cx)
                .map(|menu| div().absolute().top(px(26.)).left(px(6.)).child(menu)),
        )
    }

    /// Every tab of the window by name, from A to Z, each row its main
    /// worktree, with the tab's other worktrees under it, all with their
    /// branches: a click shows the tab and selects the worktree. The one
    /// the button names is marked.
    fn tabs_menu(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.tabs_menu {
            return None;
        }
        let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
        // Each tab with its main worktree's path and branch, which its row
        // stands for, and its other worktrees.
        #[allow(clippy::type_complexity)]
        let mut tabs: Vec<(
            usize,
            String,
            Option<(String, Option<String>, bool)>,
            Vec<(String, Option<String>, bool)>,
        )> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let view = tab.read(cx);
                let title = view.tab_title().unwrap_or_else(|| "New Tab".to_string());
                let repo = view.repo_path().unwrap_or_default();
                let (main, mut linked): (Vec<_>, Vec<_>) = view
                    .worktrees()
                    .into_iter()
                    .partition(|(path, _, _)| same(path, repo));
                linked.sort_by_key(|(path, _, _)| folder_name(path).to_lowercase());
                (index, title, main.into_iter().next(), linked)
            })
            .collect();
        tabs.sort_by_key(|(_, title, _, _)| title.to_lowercase());
        let current = self.tabs[self.active].read(cx).worktree();
        let is_current = |path: &str| current.as_deref().is_some_and(|c| same(c, path));
        let tag = |branch: Option<String>| {
            div()
                .flex_none()
                .px(px(5.))
                .rounded(px(3.))
                .bg(theme.tag_background)
                .text_xs()
                .font_weight(gpui::FontWeight::NORMAL)
                .child(branch.unwrap_or_else(|| "detached".to_string()))
        };
        // A name, with a dot when the worktree has uncommitted changes.
        let name = |text: String, dirty: bool| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().min_w_0().truncate().child(text))
                .when(dirty, |name| {
                    name.child(
                        div()
                            .flex_none()
                            .size(px(7.))
                            .rounded_full()
                            .bg(theme.accent),
                    )
                })
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, title, main, linked) in tabs {
            let active = index == self.active;
            // The tab's row is its main worktree: marked unless another is.
            let marked = active && !linked.iter().any(|(path, _, _)| is_current(path));
            let dirty = main.as_ref().is_some_and(|(_, _, dirty)| *dirty);
            let (main, branch) = match main {
                Some((path, branch, _)) => (Some(path), Some(branch)),
                None => (None, None),
            };
            rows.push(
                div()
                    .id(("tabs-menu-tab", index))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(4.))
                    .mt(px(2.))
                    .rounded(px(4.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.selection))
                    .when(marked, |row| row.bg(theme.selection.opacity(0.5)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.tabs_menu = false;
                        this.activate(index, window, cx);
                        if let Some(path) = main.clone() {
                            this.tabs[index].update(cx, |tab, cx| tab.reveal_file(path, cx));
                        }
                    }))
                    .child(name(title, dirty))
                    .children(branch.map(tag))
                    .into_any_element(),
            );
            for (k, (path, branch, dirty)) in linked.into_iter().enumerate() {
                let marked = active && is_current(&path);
                let reveal = path.clone();
                rows.push(
                    div()
                        .id(SharedString::from(format!("tabs-menu-{index}-{k}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .pl(px(24.))
                        .pr(px(10.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|row| row.bg(theme.selection))
                        .when(marked, |row| row.bg(theme.selection.opacity(0.5)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.tabs_menu = false;
                            this.activate(index, window, cx);
                            let path = reveal.clone();
                            this.tabs[index].update(cx, |tab, cx| tab.reveal_file(path, cx));
                        }))
                        .child(name(folder_name(&path), dirty))
                        .child(tag(branch))
                        .into_any_element(),
                );
            }
        }
        let height = f32::from(window.viewport_size().height);
        let panel = div()
            .id("tabs-menu")
            .occlude()
            .flex()
            .flex_col()
            .min_w(px(260.))
            .max_w(px(480.))
            .max_h(px((height - TAB_BAR_HEIGHT - 24.).max(120.)))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tabs_menu = false;
                this.tabs_menu_closed = Some(std::time::Instant::now());
                cx.notify();
            }))
            .children(rows);
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Corner::TopLeft)
                    .snap_to_window()
                    .child(panel),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

/// Moves the window with the mouse from the press under way, as a title
/// bar does: GPUI's own `start_window_move` does nothing on macOS.
// objc's macros check a `cargo-clippy` feature this crate does not declare.
#[allow(unexpected_cfgs)]
fn drag_window(window: &Window) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
        let view = handle.ns_view.as_ptr() as *mut Object;
        // SAFETY: on the main thread, in the handling of a mouse press,
        // with the window's live content view; the event is the press.
        unsafe {
            let ns_window: *mut Object = msg_send![view, window];
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let event: *mut Object = msg_send![app, currentEvent];
            if !ns_window.is_null() && !event.is_null() {
                let () = msg_send![ns_window, performWindowDragWithEvent: event];
            }
        }
    }
}

/// Lets the title bar move the window, or not: AppKit moves it on any drag
/// that starts there, tabs included.
// objc's macros check a `cargo-clippy` feature this crate does not declare.
#[allow(unexpected_cfgs)]
fn set_window_movable(window: &Window, movable: bool) {
    use objc::{msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
        let view = handle.ns_view.as_ptr() as *mut Object;
        // SAFETY: the view is the window's live content view, on the main
        // thread, and both messages exist on every macOS version.
        unsafe {
            let ns_window: *mut Object = msg_send![view, window];
            if !ns_window.is_null() {
                let movable = movable as objc::runtime::BOOL;
                let () = msg_send![ns_window, setMovable: movable];
            }
        }
    }
}

/// What a path to open is kept as: the top of its repository, else the
/// path in full, so `.`, a file inside or a link name it the same, in recent
/// tabs and the session, from any folder.
pub fn repository_path(path: &str) -> String {
    wtf_core::repository_root(path)
        .or_else(|| {
            Some(
                std::fs::canonicalize(path)
                    .ok()?
                    .to_string_lossy()
                    .into_owned(),
            )
        })
        .unwrap_or_else(|| path.to_string())
}

/// Opens paths the system hands the app, such as folders dropped on its Dock
/// icon: in the window that has it open already, else in the front window,
/// or in a new one when there is none. The window comes to the front, on
/// whichever Space it is.
///
/// A path inside a repository, such as a file, opens the tab of the
/// repository with a worktree there, as one opened from another worktree
/// has, and shows it: the worktree selected, the file picked among its
/// changes or opened in a snapshot.
pub fn open_paths(paths: Vec<String>, cx: &mut App) {
    let mut reveals: Vec<(String, String)> = Vec::new();
    let roots: Vec<String> = paths
        .iter()
        .map(|path| {
            let root = repository_path(path);
            let full = std::fs::canonicalize(path)
                .map(|full| full.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.clone());
            // A tab showing the worktree already, else one of its own.
            let tab = repo_views(cx)
                .into_iter()
                .filter_map(|tab| {
                    let tab = tab.read(cx);
                    let repo = tab.repo_path()?.to_string();
                    (repo == root || tab.has_worktree(&root)).then_some(repo)
                })
                .min_by_key(|repo| *repo != root)
                .unwrap_or(root.clone());
            // A worktree opened in another's tab is selected there too.
            if full.trim_end_matches('/') != root.trim_end_matches('/') || tab != root {
                reveals.push((tab.clone(), full));
            }
            tab
        })
        .collect();
    let front = cx.active_window().or_else(|| cx.windows().first().copied());
    let mut missing = Vec::new();
    for path in roots {
        let showing = cx.windows().into_iter().find(|window| {
            window.downcast::<Workspace>().is_some_and(|workspace| {
                workspace.read(cx).is_ok_and(|workspace| {
                    workspace
                        .tabs
                        .iter()
                        .any(|tab| tab.read(cx).repo_path() == Some(path.as_str()))
                })
            })
        });
        let opened = showing.or(front).is_some_and(|window| {
            window
                .update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(OpenPath { path: path.clone() }), cx);
                    window.activate_window();
                })
                .is_ok()
        });
        if !opened {
            missing.push(path);
        }
    }
    if !missing.is_empty() {
        open_window(missing, cx);
    }
    // Once the tabs are open.
    if !reveals.is_empty() {
        cx.defer(move |cx| {
            for (repo, path) in reveals {
                let tab = repo_views(cx)
                    .into_iter()
                    .find(|tab| tab.read(cx).repo_path() == Some(repo.as_str()));
                if let Some(tab) = tab {
                    tab.update(cx, |tab, cx| tab.reveal_file(path, cx));
                }
            }
        });
    }
}

/// The repository tabs of every window, the front window's shown one first.
pub fn repo_views(cx: &App) -> Vec<Entity<RepoView>> {
    let front = cx.active_window();
    let mut windows = cx.windows();
    windows.sort_by_key(|window| Some(*window) != front);
    let mut views = Vec::new();
    for window in windows {
        let Some(workspace) = window.downcast::<Workspace>() else {
            continue;
        };
        if let Ok(workspace) = workspace.read(cx) {
            views.extend(workspace.tabs.get(workspace.active).cloned());
            views.extend(
                (0..workspace.tabs.len())
                    .filter(|&k| k != workspace.active)
                    .map(|k| workspace.tabs[k].clone()),
            );
        }
    }
    views
}

/// The repository the front window shows, when it is a window of tabs.
pub fn front_repo(cx: &App) -> Option<String> {
    let workspace = cx.active_window()?.downcast::<Workspace>()?;
    let workspace = workspace.read(cx).ok()?;
    let tab = workspace.tabs.get(workspace.active)?;
    tab.read(cx).repo_path().map(str::to_string)
}

/// The tab showing `repo`, in whichever window.
pub fn repo_view(repo: &str, cx: &App) -> Option<Entity<RepoView>> {
    repo_views(cx)
        .into_iter()
        .find(|view| view.read(cx).repo_path() == Some(repo))
}

/// A local path from a `file://` URL, with percent escapes decoded.
pub fn path_from_url(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok());
        match (
            bytes[i],
            hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                i += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    Some(path.trim_end_matches('/').to_string())
}

/// The last folder of a path, as tabs, worktrees and menus name it.
pub fn folder_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or(path.to_string(), |name| name.to_string_lossy().into_owned())
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Text and controls scale with the interface size from Settings.
        window.set_rem_size(px(crate::preferences::ui_size()));
        let theme = Theme::for_appearance(window.appearance());
        let active = self.tabs[self.active].clone();
        // Remembers the tabs, to open them again when wtf next starts.
        let mut front = 0;
        let mut tabs = Vec::new();
        for (k, tab) in self.tabs.iter().enumerate() {
            if let Some(path) = tab.read(cx).repo_path() {
                if k == self.active {
                    front = tabs.len();
                }
                tabs.push(crate::session::Tab {
                    path: path.to_string(),
                    panels: tab.read(cx).open_panels(cx),
                });
            }
        }
        let saved = crate::session::Saved {
            active: front,
            tabs,
            bounds: Some(window.window_bounds()),
        };
        crate::session::remember(window.window_handle().window_id(), saved, cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(crate::preferences::ui_font())
            // Held still again after a move: a press on a tab drags the tab.
            // A move takes the mouse's release itself, so the next motion
            // sees to it too.
            .on_mouse_up(MouseButton::Left, |_, window, _| {
                set_window_movable(window, false)
            })
            // Not while a button is down: that is the move getting under way.
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| {
                    if !this.held_still && event.pressed_button.is_none() {
                        this.held_still = true;
                        set_window_movable(window, false);
                    }
                }),
            )
            .on_action(cx.listener(|this, action: &OpenPath, window, cx| {
                this.open_path(action.path.clone(), window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.add_empty_tab(window, cx)))
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| {
                    this.close_tab(this.active, window, cx)
                }),
            )
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step(true, window, cx)))
            .on_action(cx.listener(|this, action: &SelectTab, window, cx| {
                let index = match action.index {
                    8 => this.tabs.len() - 1,
                    index => index,
                };
                if index < this.tabs.len() {
                    this.activate(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &PreviousTab, window, cx| this.step(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ClearRecent, window, cx| {
                recent::clear();
                this.activate(this.active, window, cx);
            }))
            // Dropped folders open like ⌘O: in this tab when empty, else in a new one.
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_2().border_color(theme.accent)
            })
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                for path in dropped.paths() {
                    let path = path.to_string_lossy();
                    let root = repository_path(&path);
                    this.open_path(root, window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                let tabs_menu = std::mem::take(&mut this.tabs_menu);
                if this.sync_menu.take().is_some() || tabs_menu {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(self.tab_bar(&theme, window, cx))
            .child(div().flex_1().min_h_0().child(active))
            .children(self.sync_menu(&theme, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_paths_from_file_urls() {
        assert_eq!(
            path_from_url("file:///Users/me/My%20Repo/").as_deref(),
            Some("/Users/me/My Repo")
        );
        assert_eq!(path_from_url("https://example.com"), None);
    }
}
