use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, ClipboardItem, Context, CursorStyle, Entity,
    FocusHandle, HighlightStyle, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathPromptOptions, Pixels, Point, PromptLevel, ScrollHandle, ScrollStrategy,
    SharedString, Stateful, StyledText, Task, UniformListScrollHandle, Window, actions, anchored,
    canvas, deferred, div, point, prelude::*, px, rems, uniform_list,
};
use wtf_core::{
    Attention, ChangedFile, Commit, CoreError, DiffMode, FileDiff, Revision, Scope, WorkflowGraph,
};

use crate::console_view;
use crate::diff_view;
use crate::goto;
use crate::graph_view::{self, WorktreeNames, WorktreeOrder};
use crate::menus::{
    self, AllAuthors, MenuState, ResetBranches, SetScope, SetTimeWindow, SetWorktreeNames,
    SetWorktreeOrder, ToggleAttentionPanel, ToggleAuthor, ToggleBranch, ToggleRemotes, ToggleTags,
};
use crate::palette;
use crate::popups::{self, Command, Target};
use crate::preferences;
use crate::recent;
use crate::syntax;
use crate::terminal_view::TerminalView;
use crate::theme::Theme;
use crate::workspace::{self, OpenPath};

mod attention_panel;
mod commit_box;
mod find;
mod graph_band;
mod header;
mod lists;
mod overlays;
mod plan_panel;
mod previews;
mod search;
mod stack;
mod staging;
mod sync_strip;
mod text_select;
mod time;
mod trees;
mod widgets;

use attention_panel::*;
use header::*;
use plan_panel::*;
use previews::*;
use time::*;
use trees::*;
use widgets::*;

pub use time::{ago, now_seconds, short_age, time_tip};
pub use widgets::{chevron, working_mark};

const CONTEXT_ROWS: usize = 3;
/// How many skipped diff rows a click on a gap shows.
const REVEAL_ROWS: usize = 10;
const REFRESH: Duration = Duration::from_secs(2);
/// How often the tab in front refreshes while its window is not: often
/// enough to follow agents at work from another screen.
const BACKGROUND_REFRESH: Duration = Duration::from_secs(10);
/// A refresh waits at least this many times as long as the last one took,
/// so a large repository never keeps git busy all the time.
const REFRESH_SHARE: u32 = 3;
/// How old a graph unchanged in git gets before it is built again anyway,
/// for its ages and time windows.
const REBUILD_AFTER: Duration = Duration::from_secs(60);
/// How long a stash asked for in the terminal is waited for.
const STASH_WAIT: Duration = Duration::from_secs(120);
/// How often every tab, shown or not, looks for work under way in it.
const ACTIVITY_POLL: Duration = Duration::from_secs(5);
/// How far apart a tab not shown looks at its worktrees' changes, at
/// most, after a long while with none.
const ACTIVITY_MAX_WAIT: Duration = Duration::from_secs(60);
/// The same for the tab shown: an edit shows within this.
const STATUS_MAX_WAIT: Duration = Duration::from_secs(10);
/// How long after the last change a tab still shows work under way.
const ACTIVITY_SPAN: Duration = Duration::from_secs(180);
/// The most of the window's height the graph takes by itself; dragged, it
/// takes what it is given.
const MAX_GRAPH_SHARE: f32 = 0.25;
/// Room between the graph and its band's edges as it opens; its margin
/// beyond them is there to scroll into.
const GRAPH_EDGE: f32 = 8.;
const DOCK_HEIGHT: f32 = 260.;
const MIN_PANEL_HEIGHT: f32 = 60.;
/// Room left for the commit, file and diff panes when panels grow.
const MIN_MAIN_HEIGHT: f32 = 200.;
const MIN_COLUMN_WIDTH: f32 = 120.;
const MIN_DIFF_WIDTH: f32 = 300.;
/// How many more commits each scroll to the graph's left edge brings in.
const HISTORY_STEP: usize = 100;
/// The commit message's line height, in rems.
const MESSAGE_LINE: f32 = 1.25;
/// How long staging stays put before the model writes a commit message.
const SUGGEST_DELAY: Duration = Duration::from_millis(600);
/// How far to scroll on past the graph's left edge to bring them.
const PULL_DISTANCE: f32 = 160.;
/// The Go To picker's width and how many results it lists.
const GOTO_WIDTH: f32 = 600.;
const GOTO_ROWS: usize = 14;
const PROMPT_WIDTH: f32 = 420.;
const ATTENTION_PANEL_WIDTH: f32 = 240.;
const MIN_SIDEBAR_WIDTH: f32 = 180.;
const MAX_SIDEBAR_WIDTH: f32 = 500.;
/// The closed sidebar: a strip holding its toggle.
/// Room for the strip's boxes and a margin on either side of them.
const SIDEBAR_STRIP_WIDTH: f32 = 34.;
/// The all-files view falls back to one file at a time above this; a
/// worktree's staging view then shows its files one by one.
const MAX_STACKED_FILES: usize = 100;
/// The commit header's padding and line height, in rems; the summary bar
/// repeats its first line just as it is drawn there.
const HEADER_PADDING: f32 = 8.;
const HEADER_LINE: f32 = 1.25;

actions!(
    wtf,
    [
        OpenRepository,
        StructuralDiff,
        TextDiff,
        ToggleCombineCommits,
        ToggleConsole,
        ToggleRefreshCommands,
        ToggleSidePanel,
        GoTo,
        CommandPalette,
        Prune,
        Fetch,
        Find,
        FindNext,
        FindPrevious,
        ManageRemotes,
        PruneRemotes,
        UpdateSubmodules,
        StashChanges,
        CreateBranch,
        UndoRewrite,
        OpenWorktreeWith,
        ToggleSnapshot,
        Minimize,
        Zoom,
        SaveGraphImage,
    ]
);

/// Looks at worktrees' changes with `git status` less often while nothing
/// changes, from `min` apart up to `max`; the git state, read from files
/// for nothing, is looked at every time, and a change in it looks again
/// at once and starts over from `min`.
struct Backoff {
    min: Duration,
    max: Duration,
    wait: Duration,
    /// The git state and the changes as last looked at, and when.
    stamp: Option<u64>,
    activity: Option<u64>,
    at: Option<std::time::Instant>,
}

impl Backoff {
    fn new(min: Duration, max: Duration) -> Self {
        Self {
            min,
            max,
            wait: min,
            stamp: None,
            activity: None,
            at: None,
        }
    }

    /// Forgets what was seen: the next look is a full one.
    fn reset(&mut self) {
        *self = Self::new(self.min, self.max);
    }

    /// Whether the changes are to be looked at again, given the git state.
    fn due(&self, stamp: u64) -> bool {
        self.stamp != Some(stamp) || self.at.is_none_or(|at| at.elapsed() >= self.wait)
    }

    /// Notes a full look; whether the changes moved since the last one.
    fn record(&mut self, stamp: u64, activity: u64) -> bool {
        let changed = self.activity.is_some_and(|last| last != activity);
        let moved = changed || self.stamp.is_some_and(|last| last != stamp);
        self.wait = match moved {
            true => self.min,
            false => (self.wait * 2).min(self.max),
        };
        (self.stamp, self.activity, self.at) =
            (Some(stamp), Some(activity), Some(std::time::Instant::now()));
        changed
    }
}

/// What the graph is built from: the repository's git state, its
/// worktrees' changes, and what attention and the view ask of it.
#[derive(PartialEq)]
struct RefreshKey {
    state: u64,
    activity: u64,
    settings: (Attention, bool, usize, Option<String>),
}

/// What a file's history was read for.
#[derive(Clone, PartialEq)]
struct HistoryKey {
    /// The folder git runs in: the repository, or the worktree shown.
    dir: String,
    /// The newest commit of the line the history is read along.
    tip: String,
    /// The state shown.
    at: String,
    file: String,
}

/// The repository as it is after the selection, shown in Snapshot mode:
/// every file, and the one open.
#[derive(Default)]
struct Snapshot {
    /// The state listed, its files, sorted, and a state being listed.
    revision: Option<Revision>,
    files: Vec<String>,
    /// Which of them are submodules.
    submodules: HashSet<String>,
    loading: Option<Revision>,
    /// The file open, and its text as last read: at which state, and
    /// whether it is there.
    path: Option<String>,
    text: Option<(Revision, String, Result<String, String>)>,
    text_loading: Option<(Revision, String)>,
    /// A worktree's files changed on disk: read them again.
    stale: bool,
    /// What the search field holds; the lines of text it found, for which
    /// query and state, and the query and state searched now.
    search: crate::text_field::Field,
    found: Option<(String, Revision, Vec<wtf_core::Found>)>,
    searching: Option<(String, Revision)>,
    /// A line found and opened: shown marked, scrolled to once read.
    found_line: Option<(String, u32)>,
    only_changed: bool,
    /// Folders open in the tree: by a click, or on the way to a file opened.
    /// Only a click closes one.
    open_folders: HashSet<String>,
    /// The commits that changed the open file along the selected line, newest
    /// first, for what they were read (folder, line tip, state, file), and
    /// which of them the shown state stands at.
    history: Option<(HistoryKey, Vec<String>, Option<usize>)>,
    history_loading: Option<HistoryKey>,
    /// A commit stepped to that the graph does not reach yet.
    pending: Option<String>,
    /// The commits the header last showed, kept while the next ones load.
    header: RefCell<Vec<Commit>>,
    /// The change marks and tints last shown, kept while the next ones load.
    marks: RefCell<HashMap<String, String>>,
    tints: RefCell<Option<(String, Rc<HashSet<u32>>)>>,
    /// Code colors of the open text, for the appearance they were made for.
    colors: RefCell<Option<(bool, Rc<syntax::Colors>)>>,
    /// The open text's lines as drawn, those too long cut: made once a
    /// text is read, not every frame.
    lines: RefCell<Option<Rc<Vec<String>>>>,
}

/// The diff pane: how it shows diffs, and the open file's diff when files
/// show one at a time.
struct DiffPane {
    /// The open file's diff, when files show one at a time.
    diff: Option<FileDiff>,
    task: Option<Task<()>>,
    loading: bool,
    scroll: UniformListScrollHandle,
    mode: DiffMode,
    /// Long diff lines wrap; otherwise they run on and scroll sideways.
    wrap: WrapMode,
    /// Diffs in one column or split, as chosen by hand; `None` to go by
    /// the room there is.
    unified: Option<bool>,
    /// What the room called for when last drawn: a change drops a choice.
    one_column_by_room: Cell<Option<bool>>,
    /// Whether diffs show in one column now, by choice or for want of room.
    one_column: Cell<bool>,
    /// How far the diff's code is scrolled sideways, and how far it can go.
    x: Cell<f32>,
    max_x: Cell<f32>,
    /// The room for code a side has, and a character's width: where lines
    /// run past the edge.
    scroll_room: Cell<(f32, f32)>,
    /// The diff's width when last drawn, and the characters a side then
    /// holds, which the wrapped all-files view is laid out at.
    width: Cell<(f32, f32)>,
    wrap_cols: Option<usize>,
}

impl Default for DiffPane {
    fn default() -> Self {
        Self {
            diff: None,
            task: None,
            loading: false,
            scroll: UniformListScrollHandle::new(),
            mode: DiffMode::Text,
            wrap: WrapMode::Auto,
            unified: None,
            one_column_by_room: Cell::new(None),
            one_column: Cell::new(false),
            x: Cell::new(0.),
            max_x: Cell::new(0.),
            scroll_room: Cell::new((0., 0.)),
            width: Cell::new((-1., -1.)),
            wrap_cols: None,
        }
    }
}

/// The Snapshot's reads under way.
#[derive(Default)]
struct SnapshotTasks {
    /// Its files.
    files: Option<Task<()>>,
    /// The open file's text.
    text: Option<Task<()>>,
    /// The commits that changed the open file.
    history: Option<Task<()>>,
    /// The lines of text a search finds.
    search: Option<Task<()>>,
}

/// The Snapshot's file tree as drawn: its files, its folders with whether
/// a file in each changed, the folders closed, and its rows.
#[derive(Default)]
struct SnapshotTree {
    entries: Vec<ChangedFile>,
    folders: HashMap<String, bool>,
    closed: HashSet<String>,
    rows: Vec<TreeRow>,
}

/// A row of the file list.
#[derive(Debug, PartialEq)]
enum TreeRow {
    /// Unstaged or staged files, with how many.
    Section(bool, usize),
    /// A folder; chains of folders holding only one folder show as one.
    Dir {
        key: String,
        label: String,
        depth: usize,
    },
    File {
        index: usize,
        name: String,
        depth: usize,
    },
}

const FILE_ROW_HEIGHT: f32 = 22.;

/// The commit box of a worktree: its message, and the model's part in it.
#[derive(Default)]
struct CommitDraft {
    /// The worktree the draft belongs to.
    worktree: Option<String>,
    message: String,
    /// Where the message's cursor is, as a byte offset; `None` at its end.
    message_cursor: Option<usize>,
    /// The message as last laid out, to place the cursor by a click and
    /// move it between lines.
    message_layout: RefCell<Option<gpui::TextLayout>>,
    /// The other end of the message's selection, when there is one.
    message_anchor: Option<usize>,
    /// A press in the message is dragging out a selection.
    message_dragging: bool,
    /// The next message the model writes is a new wording, asked for with
    /// its mark.
    rewrite: bool,
    /// Earlier and undone messages, for ⌘Z and ⇧⌘Z, and whether the last
    /// change was a typed letter, which the next one joins.
    message_undo: Vec<String>,
    message_redo: Vec<String>,
    typing_run: bool,
    /// The commit rewrites the worktree's latest commit instead.
    amend: bool,
    /// The commit skips the commit hooks: `--no-verify`.
    no_verify: bool,
    /// The model is writing a message for an empty box, and whether a
    /// commit waits for it.
    writing_message: bool,
    commit_when_written: bool,
    /// The message the model last put in the box, which it may replace as
    /// staging goes on until the user edits it; what was staged then; and
    /// the wait before writing the next one.
    suggested: Option<String>,
    suggest_key: Option<String>,
    suggest_task: Option<Task<()>>,
}

/// Work with the remotes, and the submodules they fill: under way, and
/// what it last did.
#[derive(Default)]
struct Remotes {
    /// A fetch of the remotes under way.
    fetch_task: Option<Task<()>>,
    /// A pull or push under way: whether it is a push, its git arguments,
    /// when it started, and its task.
    sync_task: Option<(bool, &'static [&'static str], std::time::Instant, Task<()>)>,
    /// The remote picked in the Push menu; `None` for where the branch
    /// tracks.
    push_remote: Option<String>,
    /// When the remotes were last fetched.
    fetched_at: Option<i64>,
    /// The submodules of the worktree commands run in, each with whether
    /// it is checked out as recorded; read with every refresh.
    submodule_states: Vec<wtf_core::Submodule>,
    /// A submodule job under way, when it started, and its task.
    submodule_task: Option<(SubmoduleJob, std::time::Instant, Task<()>)>,
    /// A fetch or prune of one remote under way, by its name, or of every
    /// remote with `None`; and its task.
    remote_task: Option<(Option<String>, Task<()>)>,
    /// Why the last fetch or prune of a remote failed, by its name, or of
    /// every remote with `None`, for Settings to say.
    remote_failure: Option<(Option<String>, String)>,
}

/// A row of the all-files view.
enum StackItem {
    /// Staged or unstaged files, with how many.
    Section(bool, usize),
    Header(usize),
    /// A file's diff row, and which of its lines when wrapped.
    Row {
        file: usize,
        row: usize,
        part: usize,
    },
    /// A hunk of a worktree file: its first row and the row after its last.
    Hunk {
        file: usize,
        start: usize,
        end: usize,
    },
    /// Rows `start..end` of a file skipped between, before or after its
    /// hunks.
    Gap {
        file: usize,
        start: usize,
        end: usize,
    },
    Note(String),
    /// A binary file's sizes, in place of its rows: which of its
    /// `diff_view::binary_rows()` rows.
    Binary(usize, usize),
    /// A Markdown file's preview, in place of its rows: which of its lines.
    Preview(usize, usize),
    /// The row a section's, file's or hunk's header reaches up into: headers are
    /// two rows tall.
    HeaderPad,
}

/// A panel border being dragged.
#[derive(Clone, Copy)]
enum Border {
    Graph,
    Dock,
    Sidebar,
    Commits,
    /// The commit header over a snapshot's file.
    SnapshotHeader,
    /// The commit header over a diff.
    CommitHeader,
}

/// How long diff lines show.
#[derive(Clone, Copy, PartialEq)]
enum WrapMode {
    /// Every file's wrap.
    Wrap,
    /// Those of the files Settings always wrap, such as Markdown, wrap;
    /// others run on and scroll sideways.
    Auto,
    /// None wrap: all run on.
    NoWrap,
}

/// The panels the strip at the right edge opens, one at a time.
#[derive(Clone, Copy, PartialEq)]
enum SidePanel {
    Attention,
    /// The changed files as a tree: a table of contents for the changes, or
    /// the file a snapshot shows.
    Files,
    /// Changes to history, worked out before they are applied: the
    /// Rewrite tab.
    Plan,
}

/// A row of a branch tree: a folder of branch names, or a branch.
#[derive(Debug, PartialEq)]
enum NameRow {
    /// `path` ends with `/`; chains of folders holding only one folder show
    /// as one row.
    Folder {
        path: String,
        label: String,
        depth: usize,
    },
    Leaf {
        index: usize,
        name: String,
        depth: usize,
    },
}

/// A group of branches in the attention sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Worktrees,
    Local,
    Remote,
    Tags,
    Stashes,
}

/// A dropdown of the attention sidebar.
#[derive(Clone, Copy)]
enum Dropdown {
    Window,
    Authors,
    /// What the strip had no room for: its pairs of modes past the first
    /// so many, and Submodules, Push and Pull when they did not fit either.
    Modes(header::StripRoom),
}

/// The Go To picker or the command palette, when open.
struct Goto {
    query: crate::text_field::Field,
    /// The highlighted result.
    highlighted: usize,
    /// It lists commands: the command palette.
    palette: bool,
}

/// Lines being picked by dragging.
struct LineDrag {
    file: usize,
    /// The line the drag runs from.
    anchor: usize,
    /// The lines picked before it that stay.
    before: Vec<usize>,
    /// It has left its first line.
    moved: bool,
}

/// A small panel asking for one line of text.
struct Prompt {
    kind: PromptKind,
    field: crate::text_field::Field,
}

enum PromptKind {
    /// The new name of a branch.
    Rename(String),
    /// A command to open a worktree's path with.
    OpenWith(String),
    /// Where to put a worktree for an existing branch.
    WorktreeFor(String),
    /// The name of a new branch at a commit, with a worktree when asked.
    NewBranch { commit: String, worktree: bool },
    /// The branch of a new worktree for a stash, at the commit it was made on.
    StashWorktree { stash: String, base: String },
}

/// Code colors are cached by path, appearance and all-files entry.
type ColorKey = (String, bool, Option<usize>);

/// What a graph's layout depends on besides the graph.
#[derive(PartialEq)]
struct LayoutKey {
    order: WorktreeOrder,
    style: preferences::GraphStyle,
    /// The graph's zoom, as bits.
    zoom: u32,
    /// The settings that change label widths.
    idle_days: Option<u32>,
    sync_badges: bool,
    /// The hour, as branches' idle days grow.
    hour: i64,
}

/// A worktree, or a branch no worktree has, the context menu's commits can
/// be cherry-picked into.
#[derive(Debug, Clone)]
pub(super) struct PickPlace {
    pub place: popups::Place,
    /// The worktree's path; none for a branch, named by the place.
    pub path: Option<String>,
    /// How it would go, such as "clean"; none while it is worked out.
    pub hint: Option<String>,
}

/// How many branches "Cherry-pick into Branch…" offers.
const PICK_BRANCHES: usize = 12;

pub struct RepoView {
    /// Keeps menu actions reaching the view when nothing else has focus.
    focus: FocusHandle,
    /// The tab shown in its window.
    active: bool,
    repo_path: Option<String>,
    graph: WorkflowGraph,
    graph_error: Option<String>,
    /// Linear runs of commits share a node.
    combine_commits: bool,
    attention: Attention,
    band: graph_band::GraphBand,
    /// The attention panel's list, and whether it is yet to scroll to the
    /// stash shown, as one just made is.
    attention_scroll: ScrollHandle,
    reveal_attention_stash: Cell<bool>,
    /// What the menu bar was last built from.
    menus_for: Option<MenuState>,
    worktree_names: WorktreeNames,
    worktree_order: WorktreeOrder,
    context_menu: Option<(Target, Point<Pixels>)>,
    /// The context menu's folded run open beside it.
    context_submenu: Option<usize>,
    prompt: Option<Prompt>,
    prompt_focus: FocusHandle,
    /// A worktree removal that would lose work, asking first.
    force_removal: Option<overlays::ForceRemoval>,
    /// Worktrees being removed, in the background.
    removals: Vec<overlays::Removal>,
    force_focus: FocusHandle,
    /// The prompt's caret shows; it blinks while the prompt is open.
    caret_on: bool,
    blink_task: Option<Task<()>>,
    prune: overlays::Prune,
    goto: Option<Goto>,
    /// The Stash picker, open on a worktree: its path and the highlighted
    /// row, the first one running the stash.
    stash_picker: Option<(String, usize)>,
    /// The flags the Stash picker has on, by their place in its list.
    stash_flags: [bool; popups::STASH_FLAGS.len()],
    stash_focus: FocusHandle,
    goto_focus: FocusHandle,
    /// Snapshot mode: the review shows whole files as they are after the
    /// selection, the Files panel the whole tree.
    snapshot_mode: bool,
    snapshot: Snapshot,
    snapshot_tasks: SnapshotTasks,
    snapshot_scroll: UniformListScrollHandle,
    /// The Snapshot file's rows as drawn: each a line's bytes, many to a
    /// line that wraps.
    snapshot_rows: RefCell<Rc<Vec<SnapshotRow>>>,
    /// How far the Snapshot file's code is scrolled sideways, and how far
    /// it can go, while its lines run on.
    snapshot_x: Cell<f32>,
    snapshot_max_x: Cell<f32>,
    /// A line to scroll the Snapshot file to once its rows are laid out:
    /// to the top, so far into it, or to the middle.
    snapshot_goto: Cell<Option<(usize, Option<f32>)>>,
    /// The Settings' files that wrap on Auto, as last read.
    wrap_rule: wtf_core::TextDiff,
    snapshot_search_focus: FocusHandle,
    /// Find over the review, ⌘F, and its field's focus.
    find: find::Find,
    find_focus: FocusHandle,
    /// The commit list's, for ↑ and ↓ through it and its ⌘A.
    commit_list_focus: FocusHandle,
    /// Whether the commit list had the keys when the tab was left.
    list_had_keys: bool,
    /// The last commands used to open a worktree, newest first.
    open_with: Vec<String>,
    /// Shell commands run from the palette, newest first.
    shell_commands: Vec<String>,
    /// What the palette ran lately, newest first, its commands and the
    /// app's alike: `sh` or `app`, a tab, then the command or its name.
    palette_recent: Vec<String>,
    /// What Go To picked lately, newest first: a repository's path, a
    /// unit separator, then the place as `goto::recent_key` writes it.
    goto_recent: Vec<String>,
    /// File names a Tab in the palette left to choose from.
    completions: Vec<String>,
    /// The open side panel, and the one ⌘R opens.
    side_panel: Option<SidePanel>,
    last_panel: SidePanel,
    attention_search: crate::text_field::Field,
    attention_search_focus: FocusHandle,
    collapsed_sections: HashSet<Section>,
    dropdown: Option<(Dropdown, Point<Pixels>)>,
    /// What shows is a branch the graph cannot draw, so a new graph keeps it.
    outside_graph: bool,
    /// The stash shown, read-only, in the staging view's sections.
    stash_view: Option<wtf_core::Stash>,
    /// A stash to scroll the graph to once a rebuild shows its marker.
    reveal_stash: bool,
    /// A branch shown from Go To, selected once the graph draws it.
    reveal_branch: Option<String>,
    /// A file handed to the app from outside, as `wtf path/to/file` does,
    /// by its full path, waiting for the graph to show its worktree.
    reveal_file: Option<String>,
    /// That file, in its worktree, to pick once the changes load.
    pending_file: Option<String>,
    /// Code colors of the diffs shown, by file, appearance and view.
    syntax: RefCell<HashMap<ColorKey, Rc<syntax::Colors>>>,
    /// Colors being made, and how many times the made ones were dropped:
    /// colors made for diffs replaced since are not kept.
    syntax_making: RefCell<HashSet<ColorKey>>,
    syntax_generation: Cell<u64>,

    selected_nodes: Vec<usize>,
    /// The diff of the selected nodes, `None` when they are not on one line.
    range: Option<(Option<String>, Revision)>,
    commits: Vec<Commit>,
    /// Commits the diff is narrowed to; empty for the whole selection.
    narrowed: Vec<usize>,
    /// Where Shift-click ranges in the commit list start.
    commit_anchor: Option<usize>,
    files: Vec<ChangedFile>,
    selected_file: Option<usize>,
    diff_pane: DiffPane,
    /// Markdown files show as they read, not as their source.
    /// Files switched to show as they read, or as written, by path; the
    /// rest go by the project's setting.
    previewed: HashMap<String, bool>,
    /// The project's setting as the stack was last laid out by.
    preview_default: bool,
    /// Each file the all-files view previews, by its index: Markdown read
    /// into blocks, JSON into a tree.
    previews: HashMap<usize, Rc<Preview>>,
    /// JSON trees' objects and arrays folded or opened by hand, by tree and
    /// pointer.
    json_folds: HashMap<String, bool>,
    /// How tall each preview drew last, by its file's path: it takes as
    /// many rows of the list.
    preview_heights: Rc<RefCell<HashMap<String, f32>>>,
    /// The Snapshot's preview scrolls on its own.
    preview_scroll: gpui::ScrollHandle,
    /// Files whose lines wrap whatever is chosen, by their place in `files`.
    wrapped_files: Vec<bool>,
    /// Rows of files' diffs shown by hand beyond the context of changes, by
    /// path, until the selection changes.
    revealed_rows: HashMap<String, Vec<std::ops::Range<usize>>>,
    stack: stack::Stack,
    /// For a selected worktree, where staged files start in `files`.
    worktree_split: Option<usize>,
    /// Submodules of the worktree in review changed only inside.
    submodules_inside: Vec<String>,
    /// The staged worktree has a cherry-pick stopped in it.
    picking: bool,
    /// Where the context menu's commits can be cherry-picked, with what
    /// each would do once worked out.
    pick_places: Vec<PickPlace>,
    /// Branches no worktree has, for "Cherry-pick into Branch…".
    pick_branches: Vec<PickPlace>,
    /// Counts menus opened, so a forecast for one gone is dropped.
    pick_generation: usize,
    /// Changes to history being prepared in the Rewrite tab.
    plan: Option<PlanView>,
    /// The middle's editor of a plan's code and messages.
    plan_focus: FocusHandle,
    /// Works the plan out again once typing pauses.
    plan_typing: Option<Task<()>>,
    /// A notice of a change done at once, and its timer.
    toast: Option<Toast>,
    toast_task: Option<Task<()>>,
    /// How to take back the last change to history, done at once or
    /// applied, while nothing else has moved its branch.
    last_undo: Option<wtf_core::plan::Undo>,
    /// Diff rows picked for staging, all in one file.
    line_selection: Option<(usize, Vec<usize>)>,
    line_anchor: Option<usize>,
    line_drag: Option<LineDrag>,
    /// Code selected as text, to copy, and whether a drag is selecting it.
    text_selection: Option<text_select::TextSelection>,
    selecting_text: bool,
    /// Text selected in the Snapshot file: which file, from where to where.
    snapshot_selection: Option<(String, text_select::TextAt, text_select::TextAt)>,
    selecting_snapshot: bool,
    /// The next changes to load keep the diff's scroll: the selection only
    /// grew under the reader.
    keep_place: bool,
    /// The selection being made stands in for a saved one still to come.
    fallback: bool,
    /// How a job ended, beside the strip's button that started it, and
    /// its timer.
    notice: Option<(String, overlays::Anchor)>,
    notice_task: Option<Task<()>>,
    /// A pull git refused, the branch and its remote having diverged: the
    /// card beside Pull asks whether to rebase or merge.
    pull_question: bool,
    /// The commit box: what is typed in it and the model's part in it.
    draft: CommitDraft,
    /// The drafts of worktrees not selected, kept for their return.
    drafts: HashMap<String, CommitDraft>,
    commit_focus: FocusHandle,
    /// A commit picked in the graph, to select once its node's commits load.
    pending_commit: Option<String>,
    commit_list_state: gpui::ListState,
    /// The rows the commit list was last drawn with.
    commit_rows: RefCell<Vec<lists::LineRow>>,
    /// The selection the commit list last scrolled to.
    commit_list_selection: RefCell<Vec<usize>>,
    /// The line the commit list last showed, by its top node's key: on
    /// another, the list starts at its top again.
    commit_list_line: RefCell<Option<String>>,
    /// A listed commit to scroll to once the list is drawn.
    scroll_to_commit: Cell<Option<usize>>,
    /// The key of the node the commit list's line starts at.
    thread: Option<String>,
    /// Bars of the commit list folded or opened by hand, by node key.
    folds: HashMap<String, bool>,
    /// The bars whose summaries are wanted, top down, and whether one is
    /// being made: they are made one at a time.
    summary_wanted: RefCell<Vec<usize>>,
    bar_summary_running: bool,
    message_scroll: ScrollHandle,
    /// A commit message being edited: the commit, the worktree whose latest
    /// commit it is, and the text so far.
    rewording: Option<(String, String, crate::text_field::Field)>,
    /// Text picked in a commit's message: the commit, where the pick started
    /// and where it ends, and whether a drag is extending it.
    message_selection: Option<(String, usize, usize)>,
    /// Summaries of selections of several commits, by their commits: `None`
    /// while the model writes one.
    summaries: HashMap<String, Option<Result<wtf_core::Summary, String>>>,
    /// Summaries asked for again, shown until the new ones come.
    replaced_summaries: HashMap<String, wtf_core::Summary>,
    /// The commits' own subjects show under a summary.
    show_subjects: bool,
    selecting_message: bool,
    message_focus: FocusHandle,
    /// The commit whose hash was just copied, shown so for a moment.
    copied: Option<String>,
    reword_focus: FocusHandle,
    /// Paths of files folded to their headers in the all-files view.
    folded: HashSet<String>,
    /// With more files than [`MAX_STACKED_FILES`] they all start folded:
    /// these are the ones opened since.
    unfolded: HashSet<String>,
    /// The unstaged and staged sections, folded to their titles.
    folded_sections: [bool; 2],
    /// Folders folded in the file list, by section and path.
    collapsed_dirs: HashSet<String>,
    /// Folders folded in the sidebar's branch tree, by `local:` or `remote:`
    /// and path.
    collapsed_branch_dirs: HashSet<String>,
    /// The commit header's height, as last laid out; the diff starts below it.
    header_height: f32,
    /// How tall the side strip was last drawn, to know what fits in it.
    strip_height: Cell<f32>,
    /// How wide the commit header was last drawn.
    header_width: f32,
    /// What a diff changes, by its range: files, lines added and removed.
    totals: Option<(DiffRange, (usize, u64, u64))>,
    totals_task: Option<Task<()>>,
    error_message: Option<String>,

    /// The window is the one in front; with `active`, how often to refresh.
    window_active: bool,
    /// The selection saved when the repository was last open, by node keys,
    /// for its first graph to show again.
    restore_keys: Vec<String>,
    /// The worktree and the commit picked when the repository was last
    /// open, to come back with its selection.
    restore_worktree: Option<String>,
    restore_pick: Option<String>,
    /// The selection as last saved, so it is written only as it changes.
    saved_view: String,
    /// The worktree work goes to: the last one selected, the tab's own until
    /// one is. Pull, Push, the palette and Stash act on it; selecting commits
    /// to look at them leaves it.
    current_worktree: Option<String>,
    /// A stash asked for in the terminal: the newest stash before it, and
    /// when it was asked for.
    awaiting_stash: Option<(Option<String>, std::time::Instant)>,
    /// Every command the app runs in the terminal, whatever Settings say.
    show_all_commands: bool,
    log_seq: u64,
    /// The window's one terminal, shared by its tabs.
    terminal: Entity<TerminalView>,
    /// The panels' sizes, as dragged.
    panel_sizes: crate::panels::Sizes,
    /// Where a drag of a commit header's edge began, with its height then.
    header_drag: Option<(f32, f32)>,
    dragging: Option<Border>,

    // Replacing a task drops, and so cancels, the previous one.
    refresh_task: Option<Task<()>>,
    /// Watches for work under way, for the tab to show it.
    activity_task: Option<Task<()>>,
    /// When files, commits or checkouts last changed in the repository.
    changed_at: Option<std::time::Instant>,
    remotes: Remotes,
    /// The Pull (`false`) or Push (`true`) options menu open in the strip,
    /// and which closed last and when, so the click that closed it by
    /// leaving does not open it again.
    sync_menu: Option<bool>,
    sync_menu_closed: Option<(bool, std::time::Instant)>,
    /// A branch checked out nowhere being brought up to where it tracks:
    /// its name, when it started, and its task.
    branch_pull: Option<(String, std::time::Instant, Task<()>)>,
    /// Redraws the activity panel while a pull, push, fetch or submodule
    /// update runs, for its time and moving bar.
    activity_tick: Option<Task<()>>,
    /// The Submodules menu is open.
    submodule_menu: bool,
    /// When the Submodules menu closed on a click outside it, so a click
    /// on its chevron then does not open it again.
    submodule_menu_closed: Option<std::time::Instant>,
    /// Why the last submodule job failed, until one succeeds.
    submodule_failure: Option<SubmoduleFailure>,
    commits_task: Option<Task<()>>,
    files_task: Option<Task<()>>,
}

/// What a submodule job does.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SubmoduleJob {
    /// Checks out the commit recorded: in one submodule, by its path, or
    /// in every one with `None`.
    Update(Option<String>),
    /// Moves every submodule to its branch's tip and stages the moves.
    Tips,
    /// Copies the urls from `.gitmodules` into the config.
    Sync,
    /// Fetches everything of one submodule, then updates it.
    Fetch(String),
    /// Records the commit checked out in one submodule.
    Record(String),
}

/// Why a submodule job failed: on which submodule, when git said; whether
/// its remote lacks the commit recorded; and git's own words.
#[derive(Debug, Clone)]
pub(super) struct SubmoduleFailure {
    pub path: Option<String>,
    pub missing: bool,
    pub git: String,
}

fn message(error: CoreError) -> String {
    let CoreError::Failed { message } = error;
    message
}

/// Git refused a pull as the branch and its remote have diverged: plain
/// `pull` with no `pull.rebase` set, or `pull --ff-only`.
fn diverged(error: &str) -> bool {
    error.contains("divergent branches") || error.contains("Not possible to fast-forward")
}

impl RepoView {
    pub fn new(
        terminal: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let focus = cx.focus_handle();
        focus.focus(window);
        // Panels open at the sizes they were last dragged to.
        let panel_sizes = crate::panels::load(crate::panels::Sizes {
            sidebar: ATTENTION_PANEL_WIDTH,
            dock: DOCK_HEIGHT,
            graph: None,
            commits: 300.,
            snapshot_header: None,
            commit_header: None,
        });
        Self {
            focus,
            active: false,
            repo_path: None,
            graph: WorkflowGraph::default(),
            graph_error: None,
            combine_commits: true,
            attention: Attention::default(),
            band: graph_band::GraphBand {
                scroll_to_end: Cell::new(true),
                ..Default::default()
            },
            attention_scroll: ScrollHandle::new(),
            reveal_attention_stash: Cell::new(false),
            menus_for: None,
            worktree_names: WorktreeNames::FolderAndBranch,
            worktree_order: WorktreeOrder::ForkPoint,
            context_menu: None,
            context_submenu: None,
            prompt: None,
            prompt_focus: cx.focus_handle(),
            force_removal: None,
            removals: Vec::new(),
            force_focus: cx.focus_handle(),
            caret_on: true,
            blink_task: None,
            goto: None,
            stash_picker: None,
            stash_flags: [true, false, false],
            stash_focus: cx.focus_handle(),
            goto_focus: cx.focus_handle(),
            snapshot_mode: false,
            snapshot: Snapshot::default(),
            snapshot_tasks: SnapshotTasks::default(),
            snapshot_scroll: UniformListScrollHandle::new(),
            snapshot_rows: RefCell::new(Rc::new(Vec::new())),
            snapshot_x: Cell::new(0.),
            snapshot_max_x: Cell::new(0.),
            snapshot_goto: Cell::new(None),
            wrap_rule: wtf_core::TextDiff::default(),
            snapshot_search_focus: cx.focus_handle(),
            find: Default::default(),
            find_focus: cx.focus_handle(),
            commit_list_focus: cx.focus_handle(),
            list_had_keys: false,
            prune: overlays::Prune::new(cx),
            open_with: popups::load_recent("open-with"),
            shell_commands: popups::load_recent("commands"),
            palette_recent: popups::load_recent("palette-recent"),
            goto_recent: crate::recent::load_list("goto-recent"),
            completions: Vec::new(),
            side_panel: None,
            last_panel: SidePanel::Attention,
            attention_search: Default::default(),
            attention_search_focus: cx.focus_handle(),
            collapsed_sections: HashSet::new(),
            dropdown: None,
            outside_graph: false,
            stash_view: None,
            reveal_stash: false,
            reveal_branch: None,
            reveal_file: None,
            pending_file: None,
            syntax: RefCell::new(HashMap::new()),
            syntax_making: RefCell::new(HashSet::new()),
            syntax_generation: Cell::new(0),
            selected_nodes: Vec::new(),
            range: None,
            commits: Vec::new(),
            narrowed: Vec::new(),
            commit_anchor: None,
            files: Vec::new(),
            selected_file: None,
            diff_pane: DiffPane::default(),
            previewed: HashMap::new(),
            preview_default: false,
            previews: HashMap::new(),
            json_folds: HashMap::new(),
            preview_heights: Rc::default(),
            preview_scroll: gpui::ScrollHandle::new(),
            wrapped_files: Vec::new(),
            revealed_rows: HashMap::new(),
            stack: stack::Stack::default(),
            worktree_split: None,
            submodules_inside: Vec::new(),
            picking: false,
            pick_places: Vec::new(),
            pick_branches: Vec::new(),
            pick_generation: 0,
            plan: None,
            plan_focus: cx.focus_handle(),
            plan_typing: None,
            toast: None,
            toast_task: None,
            last_undo: None,
            line_selection: None,
            line_anchor: None,
            line_drag: None,
            text_selection: None,
            selecting_text: false,
            snapshot_selection: None,
            selecting_snapshot: false,
            keep_place: false,
            fallback: false,
            notice: None,
            notice_task: None,
            pull_question: false,
            draft: CommitDraft::default(),
            drafts: HashMap::new(),
            commit_focus: cx.focus_handle(),
            pending_commit: None,
            commit_list_state: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.)),
            commit_rows: RefCell::new(Vec::new()),
            commit_list_selection: RefCell::new(Vec::new()),
            commit_list_line: RefCell::new(None),
            scroll_to_commit: Cell::new(None),
            thread: None,
            folds: HashMap::new(),
            summary_wanted: RefCell::new(Vec::new()),
            bar_summary_running: false,
            message_scroll: ScrollHandle::new(),
            rewording: None,
            message_selection: None,
            summaries: HashMap::new(),
            replaced_summaries: HashMap::new(),
            show_subjects: false,
            selecting_message: false,
            message_focus: cx.focus_handle(),
            copied: None,
            reword_focus: cx.focus_handle(),
            folded: HashSet::new(),
            unfolded: HashSet::new(),
            folded_sections: [false; 2],
            collapsed_dirs: HashSet::new(),
            collapsed_branch_dirs: HashSet::new(),
            header_height: 0.,
            header_width: 0.,
            strip_height: Cell::new(0.),
            totals: None,
            totals_task: None,
            error_message: None,
            show_all_commands: false,
            window_active: true,
            restore_keys: Vec::new(),
            restore_worktree: None,
            restore_pick: None,
            saved_view: String::new(),
            current_worktree: None,
            awaiting_stash: None,
            log_seq: 0,
            terminal,
            panel_sizes,
            header_drag: None,
            dragging: None,
            refresh_task: None,
            activity_task: None,
            changed_at: None,
            remotes: Remotes::default(),
            activity_tick: None,
            branch_pull: None,
            sync_menu: None,
            sync_menu_closed: None,
            submodule_menu: false,
            submodule_menu_closed: None,
            submodule_failure: None,
            commits_task: None,
            files_task: None,
        }
    }

    pub fn repo_path(&self) -> Option<&str> {
        self.repo_path.as_deref()
    }

    /// The worktree Pull, Push and the commands act on: the one selected,
    /// or the tab's own.
    pub fn worktree(&self) -> Option<String> {
        self.command_path()
    }

    /// That worktree's branch, or its commit's short hash when detached.
    pub fn worktree_branch(&self) -> Option<String> {
        let path = self.command_path()?;
        let node = self.graph.nodes.iter().find(|node| {
            matches!(&node.tip, Revision::Worktree(p) if p.trim_end_matches('/') == path.trim_end_matches('/'))
        })?;
        node.branch.clone().or_else(|| {
            let parent = &self.graph.nodes[*node.parents.first()?];
            Some(parent.commits.last()?.short_id.clone())
        })
    }

    /// Notes that a stash is on its way, made in the terminal: the next graph
    /// with a newer stash shows it, as picking it in the attention panel does.
    pub(super) fn expect_stash(&mut self) {
        let newest = self.graph.stashes.first().map(|stash| stash.id.clone());
        self.awaiting_stash = Some((newest, std::time::Instant::now()));
    }

    /// The current worktree's path, when one was chosen and the graph still
    /// has it; `None` for the tab's own.
    /// The node of the worktree at `path`.
    pub fn worktree_node(&self, path: &str) -> Option<usize> {
        let path = path.trim_end_matches('/');
        self.graph.nodes.iter().position(
            |node| matches!(&node.tip, Revision::Worktree(p) if p.trim_end_matches('/') == path),
        )
    }

    pub(super) fn current_worktree_path(&self) -> Option<&str> {
        let path = self.current_worktree.as_deref()?;
        let tab = self.repo_path.as_deref().map(|p| p.trim_end_matches('/'));
        let alive = self.graph.nodes.iter().any(|node| {
            matches!(&node.tip, Revision::Worktree(p) if p.trim_end_matches('/') == path.trim_end_matches('/'))
        });
        (alive && tab != Some(path.trim_end_matches('/'))).then_some(path)
    }

    /// The tab's title: its repository.
    pub fn tab_title(&self) -> Option<String> {
        self.repo_name()
    }

    /// Files, commits or checkouts changed in the repository lately, as
    /// while an agent works in it, and not seen since.
    pub fn changing(&self) -> bool {
        self.changed_at
            .is_some_and(|at| at.elapsed() < ACTIVITY_SPAN)
    }

    /// The tab is in front in the window in front: what changes in it is
    /// seen as it happens.
    fn seen(&self) -> bool {
        self.active && self.window_active
    }

    /// Looks for work under way every few seconds, whether the tab is
    /// shown or not; the first look only notes where things stand.
    fn watch_activity(&mut self, path: String, cx: &mut Context<Self>) {
        self.changed_at = None;
        self.activity_task = Some(cx.spawn(async move |this, cx| {
            let mut seen = Backoff::new(ACTIVITY_POLL, ACTIVITY_MAX_WAIT);
            loop {
                // What changes in the tab shown is seen there: nothing to
                // look for, and the next look away starts afresh.
                if this.update(cx, |this, _| this.seen()).unwrap_or(false) {
                    seen.reset();
                    cx.background_executor().timer(ACTIVITY_POLL).await;
                    continue;
                }
                let repo = path.clone();
                let stamp = cx
                    .background_executor()
                    .spawn(async move { wtf_core::state_stamp(&repo) })
                    .await;
                let mut changed = false;
                if seen.due(stamp) {
                    let repo = path.clone();
                    let now = cx
                        .background_executor()
                        .spawn(async move { wtf_core::activity(&repo) })
                        .await;
                    changed = seen.record(stamp, now);
                }
                let alive = this.update(cx, |this, cx| {
                    let was = this.changing();
                    if changed && !this.seen() {
                        this.changed_at = Some(std::time::Instant::now());
                    }
                    if this.changing() != was {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(ACTIVITY_POLL).await;
            }
        }));
    }

    pub fn repo_name(&self) -> Option<String> {
        self.repo_path.as_deref().map(workspace::folder_name)
    }

    /// The workspace shows one tab at a time; the active one takes focus and
    /// the menu bar.
    /// Shows or hides the tab. Only the tab shown refreshes, so one coming
    /// to the front catches up at once.
    pub fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        let was_refreshing = self.active && self.window_active;
        let was_active = self.active;
        // The list keeps the keys it had when its tab or window was left.
        let list = self.commit_list_focus.is_focused(window);
        if !active {
            self.list_had_keys = list;
        }
        self.active = active;
        self.window_active = window.is_window_active();
        // Seen, the tab no longer marks what changed while away.
        if self.seen() {
            self.changed_at = None;
        }
        if active {
            // The terminal goes on from here: what ran while away is not
            // printed.
            self.log_seq = wtf_core::log_seq();
            match list || (!was_active && self.list_had_keys) {
                true => self.commit_list_focus.focus(window),
                false => self.focus.focus(window),
            }
            self.menus_for = None;
            self.update_menus(cx);
            if !was_refreshing {
                self.start_refresh(cx);
            }
        }
    }

    /// The window went to the back: the tab refreshes less often.
    pub fn set_window_inactive(&mut self) {
        self.window_active = false;
    }

    /// How long to wait for the next refresh; `None` stops refreshing, for a
    /// tab not shown.
    fn refresh_interval(&self) -> Option<Duration> {
        match (self.active, self.window_active) {
            (false, _) => None,
            (true, true) => Some(REFRESH),
            (true, false) => Some(BACKGROUND_REFRESH),
        }
    }

    pub fn open(&mut self, path: String, cx: &mut Context<Self>) {
        self.repo_path = Some(path.clone());
        self.graph = WorkflowGraph::default();
        self.band.layout.take();
        self.band.scroll_to_end.set(true);
        self.band.history = 0;
        self.graph_error = None;
        // Older commands are skipped.
        self.log_seq = wtf_core::log_seq();
        self.selected_nodes.clear();
        self.range = None;
        self.narrowed.clear();
        self.commit_anchor = None;
        self.commits.clear();
        self.files.clear();
        self.select_file(None, cx);
        self.attention = Attention::load(&path);
        let saved = recent::repo_fields(SELECTIONS, &path);
        self.restore_worktree = saved
            .iter()
            .find_map(|field| field.strip_prefix(SAVED_WORKTREE).map(str::to_string));
        self.restore_pick = saved
            .iter()
            .find_map(|field| field.strip_prefix(SAVED_PICK).map(str::to_string));
        self.restore_keys = saved
            .into_iter()
            .filter(|field| !field.starts_with(SAVED_WORKTREE) && !field.starts_with(SAVED_PICK))
            .collect();
        self.saved_view.clear();
        (self.folded, self.unfolded) = saved_folds(&path);
        self.current_worktree = None;
        recent::remember(&path);
        self.update_menus(cx);
        self.start_refresh(cx);
        self.watch_activity(path, cx);
        cx.notify();
    }

    /// Rebuilds the graph now and then every few seconds while the tab is
    /// shown; unchanged graphs are ignored, and nothing is redrawn for them.
    fn start_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.repo_path.clone() else {
            return;
        };
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            // What the graph was last built from, and when: unchanged, the
            // graph is not built again until it is a while old.
            let mut built: Option<(RefreshKey, std::time::Instant)> = None;
            let mut changes = Backoff::new(REFRESH, STATUS_MAX_WAIT);
            loop {
                let settings = this.update(cx, |this, _| {
                    (
                        this.attention.clone(),
                        this.combine_commits,
                        this.band.history,
                        this.command_path(),
                    )
                });
                let Ok((attention, combine, history, command_path)) = settings else {
                    break;
                };
                let started = std::time::Instant::now();
                let key = {
                    let repo = path.clone();
                    let state = cx
                        .background_executor()
                        .spawn(async move { wtf_core::state_stamp(&repo) })
                        .await;
                    if changes.due(state) {
                        let repo = path.clone();
                        let activity = cx
                            .background_executor()
                            .spawn(async move { wtf_core::activity(&repo) })
                            .await;
                        changes.record(state, activity);
                    }
                    RefreshKey {
                        state,
                        activity: changes.activity.unwrap_or_default(),
                        settings: (attention.clone(), combine, history, command_path.clone()),
                    }
                };
                let unchanged = built
                    .as_ref()
                    .is_some_and(|(last, at)| *last == key && at.elapsed() < REBUILD_AFTER);
                if unchanged {
                    let interval = this.update(cx, |this, cx| {
                        this.fetch_when_due(cx);
                        this.sync_log(cx);
                        this.refresh_interval()
                    });
                    let Ok(Some(interval)) = interval else {
                        break;
                    };
                    let took = started.elapsed();
                    cx.background_executor()
                        .timer(interval.max(took * REFRESH_SHARE))
                        .await;
                    continue;
                }
                built = Some((key, std::time::Instant::now()));
                let path = path.clone();
                let (result, submodules) = cx
                    .background_executor()
                    .spawn(async move {
                        let graph = wtf_core::workflow_graph(&path, &attention, combine, history);
                        let submodules = command_path
                            .map(|path| wtf_core::submodules(&path))
                            .unwrap_or_default();
                        (graph, submodules)
                    })
                    .await;
                let took = started.elapsed();
                let interval = this.update(cx, |this, cx| {
                    this.remotes.submodule_states = submodules;
                    this.apply_graph(result, cx);
                    if !this.graph.nodes.is_empty() {
                        this.apply_reveal_file(cx);
                    }
                    this.fetch_when_due(cx);
                    // The terminal prints the refresh's commands itself; the
                    // view is not redrawn for them.
                    this.sync_log(cx);
                    this.refresh_interval()
                });
                let Ok(Some(interval)) = interval else {
                    break;
                };
                cx.background_executor()
                    .timer(interval.max(took * REFRESH_SHARE))
                    .await;
            }
        }));
    }

    /// Fetches in the background as often as the project's settings ask,
    /// first when the repository opens.
    fn fetch_when_due(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path.as_deref() else {
            return;
        };
        let minutes = preferences::fetch_minutes(repo);
        if minutes == 0 || self.remotes.fetch_task.is_some() {
            return;
        }
        let due = self
            .remotes
            .fetched_at
            .is_none_or(|at| now_seconds() - at >= i64::from(minutes) * 60);
        if due {
            self.fetch(true, cx);
        }
    }

    /// Fetches every remote, then rebuilds the graph to show what came;
    /// it drops branches deleted there unless the project says not to.
    fn fetch(&mut self, background: bool, cx: &mut Context<Self>) {
        // A fetch under way already brings what another would.
        let Some(path) = self
            .repo_path
            .clone()
            .filter(|_| self.remotes.fetch_task.is_none())
        else {
            return;
        };
        let prune = preferences::fetch_prune(&path);
        let load = cx
            .background_executor()
            .spawn(async move { wtf_core::fetch(&path, prune, background) });
        self.remotes.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                this.remotes.fetch_task = None;
                this.remotes.fetched_at = Some(now_seconds());
                // A background fetch that failed is only logged, in red in
                // the terminal: it is tried again soon. One the user asked
                // for says why.
                if let (false, Err(error)) = (background, result) {
                    this.error_message = Some(message(error));
                }
                this.start_refresh(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Runs a Pull or Push option in the worktree commands run in, then
    /// rebuilds the graph to show what moved.
    pub fn sync(&mut self, push: bool, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(option) = crate::sync::options(push).get(option) {
            self.run_sync(push, option.args, window, cx);
        }
    }

    /// Runs `git` with `args` for a pull, or `git push` with them. A pull
    /// that stops as the branch and its remote have diverged asks whether
    /// to rebase or merge, and pulls again so.
    fn run_sync(
        &mut self,
        push: bool,
        args: &'static [&'static str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.command_path() else {
            return;
        };
        if self.remotes.sync_task.is_some() {
            return;
        }
        self.pull_question = false;
        let to = self.remotes.push_remote.clone();
        let started = std::time::Instant::now();
        let run = cx.background_executor().spawn(async move {
            match push {
                true => wtf_core::push(&path, to.as_deref(), args).map(|()| None),
                // How many commits came: the upstream as it moved.
                false => {
                    let before = wtf_core::resolve(&path, "@{upstream}");
                    wtf_core::pull(&path, args)?;
                    let after = wtf_core::resolve(&path, "@{upstream}");
                    Ok(match (before, after) {
                        (Some(before), Some(after)) => {
                            Some(wtf_core::commits_between(&path, &before, &after))
                        }
                        _ => None,
                    })
                }
            }
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            this.update_in(cx, |this, _, cx| {
                this.remotes.sync_task = None;
                let took = overlays::took(started);
                let (done, failed) = overlays::sync_words(push, args);
                let text = match &result {
                    Ok(Some(0)) => format!("{done}: already up to date"),
                    Ok(Some(n)) => {
                        format!("{done} {n} commit{}{took}", if *n == 1 { "" } else { "s" })
                    }
                    Ok(None) => format!("{done}{took}"),
                    Err(_) => format!("{failed}{took}"),
                };
                this.announce_job(
                    format!("{} {text}", if result.is_ok() { "✓" } else { "✗" }),
                    result.is_ok(),
                    cx,
                );
                if result.is_ok() {
                    let anchor = match push {
                        true => overlays::Anchor::Push,
                        false => overlays::Anchor::Pull,
                    };
                    this.show_notice(text, anchor, cx);
                }
                // A pull fetches its remote on the way: the next background
                // fetch waits from now.
                if !push {
                    this.remotes.fetched_at = Some(now_seconds());
                }
                match result.map_err(message) {
                    Err(error) if !push && diverged(&error) => this.pull_question = true,
                    // The user asked for it, so a failure shows in the review
                    // area, as Git said it.
                    Err(error) => this.error_message = Some(error),
                    Ok(_) => {}
                }
                this.start_refresh(cx);
                cx.notify();
            })
            .ok();
        });
        self.remotes.sync_task = Some((push, args, started, task));
        let (doing, _) = overlays::sync_doing(push, args);
        self.announce_job(format!("▸ {doing}"), true, cx);
        self.tick_activities(cx);
        cx.notify();
    }

    /// Whether the submodule at `path` is being updated, alone or with
    /// every other.
    pub(super) fn updating_submodule(&self, path: &str) -> bool {
        matches!(
            &self.remotes.submodule_task,
            Some((SubmoduleJob::Update(only), ..)) if only.as_deref().is_none_or(|only| only == path)
        )
    }

    /// The submodule at `path` is not checked out at the commit the
    /// worktree records, so Update has something to do.
    pub(super) fn submodule_behind(&self, path: &str) -> bool {
        self.remotes.submodule_states.iter().any(|submodule| {
            submodule.path == path && submodule.state != wtf_core::SubmoduleSync::Current
        })
    }

    /// Fast-forwards `name`, a branch checked out nowhere, to `upstream`,
    /// the remote branch it tracks, fetching it fresh; then reads the
    /// graph again. One at a time.
    pub(super) fn pull_branch(&mut self, name: String, upstream: String, cx: &mut Context<Self>) {
        let Some(repo) = self
            .repo_path
            .clone()
            .filter(|_| self.branch_pull.is_none())
        else {
            return;
        };
        let started = std::time::Instant::now();
        let run = cx.background_executor().spawn({
            let name = name.clone();
            async move {
                let before = wtf_core::resolve(&repo, &name);
                wtf_core::fast_forward(&repo, &name, &upstream)?;
                let after = wtf_core::resolve(&repo, &name);
                Ok::<_, wtf_core::CoreError>(match (before, after) {
                    (Some(before), Some(after)) => {
                        wtf_core::commits_between(&repo, &before, &after)
                    }
                    _ => 0,
                })
            }
        });
        let task = cx.spawn({
            let name = name.clone();
            async move |this, cx| {
                let result = run.await;
                this.update(cx, |this, cx| {
                    this.branch_pull = None;
                    let took = overlays::took(started);
                    match result {
                        Ok(count) => {
                            let text = match count {
                                0 => format!("{name}: already up to date"),
                                n => format!(
                                    "Pulled {n} commit{} into {name}{took}",
                                    if n == 1 { "" } else { "s" }
                                ),
                            };
                            this.announce_job(format!("✓ {text}"), true, cx);
                            this.show_notice(text, overlays::Anchor::Pull, cx);
                        }
                        Err(error) => {
                            this.announce_job(format!("✗ Pulling {name} failed{took}"), false, cx);
                            this.error_message = Some(message(error));
                        }
                    }
                    this.start_refresh(cx);
                    cx.notify();
                })
                .ok();
            }
        });
        self.announce_job(format!("▸ Pulling {name}"), true, cx);
        self.branch_pull = Some((name, started, task));
        self.tick_activities(cx);
        cx.notify();
    }

    /// Initializes and checks out every submodule, and theirs, at the
    /// commits recorded, in the worktree commands run in; then reads the
    /// repository again.
    pub fn update_submodules(&mut self, cx: &mut Context<Self>) {
        self.update_submodule(None, cx);
    }

    /// Updates the submodule at `only`, or every one with `None`.
    pub(super) fn update_submodule(&mut self, only: Option<String>, cx: &mut Context<Self>) {
        self.submodule_job(SubmoduleJob::Update(only), cx);
    }

    /// Runs `job` in the background, one at a time, in the worktree
    /// commands run in; then reads the repository again. A failure shows
    /// on the submodule it happened in, in the Submodules menu.
    pub(super) fn submodule_job(&mut self, job: SubmoduleJob, cx: &mut Context<Self>) {
        let Some(path) = self
            .command_path()
            .filter(|_| self.remotes.submodule_task.is_none())
        else {
            return;
        };
        self.submodule_menu = false;
        let started = std::time::Instant::now();
        let run = cx.background_executor().spawn({
            let job = job.clone();
            async move {
                match job {
                    SubmoduleJob::Update(only) => {
                        let paths: Vec<String> = only.into_iter().collect();
                        wtf_core::update_submodules(&path, &paths)
                    }
                    SubmoduleJob::Tips => wtf_core::update_submodules_to_tips(&path),
                    SubmoduleJob::Sync => wtf_core::sync_submodule_urls(&path),
                    SubmoduleJob::Fetch(sub) => wtf_core::fetch_submodule(&path, &sub),
                    SubmoduleJob::Record(sub) => wtf_core::record_submodule(&path, &sub),
                }
            }
        });
        let words = submodule_words(&job);
        let task = cx.spawn({
            let words = words.clone();
            async move |this, cx| {
                let result = run.await;
                this.update(cx, |this, cx| {
                    this.remotes.submodule_task = None;
                    let took = overlays::took(started);
                    match result {
                        Ok(()) => {
                            this.submodule_failure = None;
                            let text = format!("✓ {}{took}", words.1);
                            this.announce_job(text.clone(), true, cx);
                            this.show_notice(text, overlays::Anchor::Submodules, cx);
                        }
                        Err(error) => {
                            let git = message(error);
                            let (path, missing) = match wtf_core::submodule_failure(&git) {
                                Some((path, missing)) => (Some(path), missing),
                                None => (None, false),
                            };
                            let text = match &path {
                                Some(path) => format!("✗ {} failed{took} · {path}", words.0),
                                None => format!("✗ {} failed{took}", words.0),
                            };
                            this.announce_job(text.clone(), false, cx);
                            this.show_notice(text, overlays::Anchor::Submodules, cx);
                            this.submodule_failure = Some(SubmoduleFailure { path, missing, git });
                        }
                    }
                    this.start_refresh(cx);
                    cx.notify();
                })
                .ok();
            }
        });
        self.remotes.submodule_task = Some((job, started, task));
        self.announce_job(format!("▸ {}", words.0), true, cx);
        self.tick_activities(cx);
        cx.notify();
    }

    /// The repository's remotes, with where they point.
    pub fn remotes(&self) -> &[wtf_core::Remote] {
        &self.graph.remotes
    }

    /// Where a push goes: the remote picked in the menu, else the one the
    /// branch tracks, else git's push default, else `origin`.
    pub fn push_remote(&self) -> String {
        if let Some(remote) = &self.remotes.push_remote {
            return remote.clone();
        }
        self.sync_branch()
            .and_then(|branch| branch.upstream.as_deref())
            .and_then(|upstream| upstream.split_once('/'))
            .map(|(remote, _)| remote.to_string())
            .or_else(|| {
                self.graph
                    .remotes
                    .iter()
                    .find(|remote| remote.push_default)
                    .map(|remote| remote.name.clone())
            })
            .unwrap_or_else(|| "origin".to_string())
    }

    /// How many remote branches `remote` has here, as last fetched.
    pub fn remote_branch_count(&self, remote: &str) -> usize {
        let prefix = format!("{remote}/");
        self.graph
            .branches
            .iter()
            .filter(|branch| branch.remote && branch.name.starts_with(&prefix))
            .count()
    }

    /// Adds a remote and fetches it. An error says why it could not be.
    pub fn add_remote(
        &mut self,
        name: &str,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let name = name.trim().to_string();
        self.change_remotes(|repo| wtf_core::add_remote(repo, &name, url), cx)?;
        self.remote_job(Some(name), false, cx);
        Ok(())
    }

    /// Removes a remote, with its remote branches.
    pub fn remove_remote(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_remotes(|repo| wtf_core::remove_remote(repo, name), cx)?;
        if self.remotes.push_remote.as_deref() == Some(name) {
            self.remotes.push_remote = None;
        }
        Ok(())
    }

    /// Renames a remote and points it at `url`.
    pub fn edit_remote(
        &mut self,
        name: &str,
        to: &str,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let to = to.trim().to_string();
        let changed_url = self
            .graph
            .remotes
            .iter()
            .any(|remote| remote.name == name && remote.url != url.trim());
        self.change_remotes(
            |repo| {
                if changed_url {
                    wtf_core::set_remote_url(repo, name, url)?;
                }
                wtf_core::rename_remote(repo, name, &to)
            },
            cx,
        )?;
        if self.remotes.push_remote.as_deref() == Some(name) {
            self.remotes.push_remote = Some(to);
        }
        Ok(())
    }

    /// Makes `name` where pushes go when a branch says nothing, or with
    /// `None` leaves it to git.
    pub fn set_push_default(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        if let Err(error) = self.change_remotes(|repo| wtf_core::set_push_default(repo, name), cx) {
            self.remotes.remote_failure = Some((name.map(str::to_string), error));
        }
    }

    /// Changes the remotes in git config, then reads the repository again.
    fn change_remotes(
        &mut self,
        change: impl FnOnce(&str) -> Result<(), CoreError>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(repo) = self.repo_path.clone() else {
            return Err("No repository is open.".to_string());
        };
        self.remotes.remote_failure = None;
        let result = change(&repo).map_err(message);
        self.start_refresh(cx);
        cx.notify();
        result
    }

    /// Fetches one remote, pruning as the project's fetches do.
    pub fn fetch_remote(&mut self, name: &str, cx: &mut Context<Self>) {
        self.remote_job(Some(name.to_string()), false, cx);
    }

    /// Drops the remote branches deleted on `name`, or on every remote
    /// with `None`, fetching nothing.
    pub fn prune_remote(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        self.remote_job(name.map(str::to_string), true, cx);
    }

    /// The remote a fetch or prune is under way for: `Some(None)` for
    /// every remote.
    pub fn remote_busy(&self) -> Option<Option<&str>> {
        self.remotes
            .remote_task
            .as_ref()
            .map(|(name, _)| name.as_deref())
    }

    /// Why the last change, fetch or prune of a remote failed: its name, or
    /// `None` for every remote, and the error.
    pub fn remote_failure(&self) -> Option<(Option<&str>, &str)> {
        self.remotes
            .remote_failure
            .as_ref()
            .map(|(name, error)| (name.as_deref(), error.as_str()))
    }

    /// Fetches or, with `prune`, prunes one remote or, with `None`, every
    /// one, in the background; then reads the repository again.
    fn remote_job(&mut self, name: Option<String>, prune: bool, cx: &mut Context<Self>) {
        let Some(repo) = self
            .repo_path
            .clone()
            .filter(|_| self.remotes.remote_task.is_none())
        else {
            return;
        };
        self.remotes.remote_failure = None;
        let names: Vec<String> = match &name {
            Some(name) => vec![name.clone()],
            None => self.graph.remotes.iter().map(|r| r.name.clone()).collect(),
        };
        let fetch_prune = preferences::fetch_prune(&repo);
        let run = cx.background_executor().spawn(async move {
            names.iter().try_for_each(|name| match prune {
                true => wtf_core::prune_remote(&repo, name),
                false => wtf_core::fetch_remote(&repo, name, fetch_prune),
            })
        });
        let task = cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                let (name, _) = this.remotes.remote_task.take().unzip();
                if !prune {
                    this.remotes.fetched_at = Some(now_seconds());
                }
                if let Err(error) = result {
                    this.remotes.remote_failure = Some((name.flatten(), message(error)));
                }
                this.start_refresh(cx);
                cx.notify();
            })
            .ok();
        });
        self.remotes.remote_task = Some((name, task));
        cx.notify();
    }

    pub fn set_push_remote(&mut self, remote: String, cx: &mut Context<Self>) {
        self.remotes.push_remote = Some(remote);
        cx.notify();
    }

    /// The branch checked out where commands run.
    fn sync_branch(&self) -> Option<&wtf_core::Branch> {
        let path = self.command_path();
        self.graph
            .nodes
            .iter()
            .find(|node| matches!(&node.tip, Revision::Worktree(p) if Some(p) == path.as_ref()))
            .and_then(|node| node.branch.as_ref())
            .and_then(|name| {
                self.graph
                    .branches
                    .iter()
                    .find(|b| &b.name == name && !b.remote)
            })
    }

    /// How far the branch commands run on is ahead of and behind its upstream.
    pub fn sync_counts(&self) -> (u32, u32) {
        self.sync_branch()
            .map_or((0, 0), |branch| (branch.ahead, branch.behind))
    }

    /// Rebuilds the menu bar when the attention or the branches change.
    /// The menu bar is shared by all tabs and windows, so only the active tab
    /// builds it.
    fn update_menus(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let state = MenuState {
            recent: recent::load(),
            attention: self.attention.clone(),
            branches: self.graph.branches.clone(),
            combine: self.combine_commits,
            names: self.worktree_names,
            order: self.worktree_order,
            panel: self.side_panel == Some(SidePanel::Attention),
        };
        if self.menus_for.as_ref() != Some(&state) {
            cx.set_menus(menus::menus(&state));
            self.menus_for = Some(state);
        }
    }

    /// Adds a channel pattern to the repository's git config, then shows
    /// what it makes of the branches.
    pub fn add_channel(&mut self, pattern: &str, cx: &mut Context<Self>) {
        self.change_channels(|repo| wtf_core::add_channel(repo, pattern), cx);
    }

    pub fn remove_channel(&mut self, pattern: &str, cx: &mut Context<Self>) {
        self.change_channels(|repo| wtf_core::remove_channel(repo, pattern), cx);
    }

    fn change_channels(
        &mut self,
        change: impl FnOnce(&str) -> Result<(), CoreError>,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.repo_path.clone() else {
            return;
        };
        if let Err(error) = change(&repo) {
            self.error_message = Some(message(error));
        }
        self.start_refresh(cx);
        cx.notify();
    }

    /// Reads the repository again, as after its settings change.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.start_refresh(cx);
    }

    /// The main branch, always a channel, and the channel patterns it goes
    /// by, global ones and its own.
    pub fn channels(&self) -> (&str, &[String]) {
        (&self.graph.main, &self.graph.channels)
    }

    /// What a channel pattern being typed would name, so one too loose
    /// shows before it is added.
    pub fn channel_hint(&self, input: &str) -> String {
        let input = input.trim();
        let names = self.channel_matches(input);
        let shown: Vec<&str> = names.iter().take(8).map(String::as_str).collect();
        match (input.is_empty(), names.len()) {
            (true, _) => "* matches any run of characters, ? one, [0-9] one of a set.".to_string(),
            (false, 0) => "Matches no branch yet · Enter to add".to_string(),
            (false, n) => format!(
                "Matches {n} branch{}: {}{} · Enter to add",
                if n == 1 { "" } else { "es" },
                shown.join(", "),
                if n > shown.len() { ", …" } else { "" }
            ),
        }
    }

    /// The branches a channel pattern names, each once, without its remote:
    /// `v2410` for `origin/v2410` and a local `v2410` alike.
    pub fn channel_matches(&self, pattern: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .graph
            .branches
            .iter()
            .map(|branch| match branch.remote {
                true => branch
                    .name
                    .split_once('/')
                    .map_or(&*branch.name, |(_, n)| n),
                false => &branch.name,
            })
            .filter(|name| wtf_core::glob(pattern, name))
            .map(str::to_string)
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn change_attention(&mut self, change: impl FnOnce(&mut Attention), cx: &mut Context<Self>) {
        change(&mut self.attention);
        // The sidebar's checkmarks follow at once; the graph catches up when the
        // rebuild finishes.
        let now = now_seconds();
        let main = self.graph.main.clone();
        for branch in &mut self.graph.branches {
            branch.shown = branch.name == main || self.attention.shows_branch(branch, now);
        }
        if let Some(path) = &self.repo_path
            && let Err(error) = self.attention.save(path)
        {
            self.error_message = Some(message(error));
        }
        self.update_menus(cx);
        self.start_refresh(cx);
        cx.notify();
    }

    pub fn hide_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        self.change_attention(
            |attention| {
                attention.pinned.retain(|pinned| pinned != name);
                if !attention.hidden.iter().any(|hidden| hidden == name) {
                    attention.hidden.push(name.to_string());
                }
            },
            cx,
        );
    }

    /// Shows a branch the graph leaves out, as ticking it in the attention
    /// panel would, and selects it once the graph draws it. One with no
    /// history in common with the main branch is shown on its own.
    fn show_hidden_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        if self
            .graph
            .branches
            .iter()
            .any(|branch| branch.name == name && branch.unrelated)
        {
            return self.show_unrelated(name, cx);
        }
        self.reveal_branch = Some(name.to_string());
        self.change_attention(
            |attention| {
                attention.hidden.retain(|hidden| hidden != name);
                if !attention.pinned.iter().any(|pinned| pinned == name) {
                    attention.pinned.push(name.to_string());
                }
            },
            cx,
        );
    }

    fn toggle_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        // The main branch is always shown; one with no history in common with
        // it cannot be.
        let unrelated = self
            .graph
            .branches
            .iter()
            .any(|branch| branch.name == name && branch.unrelated);
        if name == self.graph.main {
            return;
        }
        if unrelated {
            return;
        }
        let shown = self
            .graph
            .branches
            .iter()
            .any(|branch| branch.name == name && branch.shown);
        self.change_attention(
            |attention| {
                attention.pinned.retain(|pinned| pinned != name);
                attention.hidden.retain(|hidden| hidden != name);
                if shown {
                    attention.hidden.push(name.to_string());
                } else {
                    attention.pinned.push(name.to_string());
                }
            },
            cx,
        );
    }

    /// Like pulling a list down to refresh: scrolling stops at the graph's
    /// left edge, and only scrolling on past it, in a new swipe or with more
    /// wheel clicks, brings older commits in. A swipe's momentum that carries
    /// it to the edge does not.
    fn pull_older(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The First and Latest buttons come and go as the view leaves either
        // end, and the one back to the worktree as it leaves the view.
        let arrow = self
            .worktree_away(&self.graph_layout())
            .map(|(_, arrow)| arrow);
        if self.graph_away_now() != self.band.away.get() || arrow != self.band.worktree_arrow.get()
        {
            cx.notify();
        }
        let was_at_edge = self.band.at_left_edge;
        self.band.at_left_edge = self.band.scroll.offset().x >= px(-2.);
        let dx = f32::from(event.delta.pixel_delta(px(20.)).x);
        let pull = self.band.pull.get();
        let next = match (&event.delta, event.touch_phase) {
            _ if !self.band.at_left_edge || self.graph.older == 0 => None,
            // A trackpad: a swipe that starts at the edge may pull; it ends
            // with the fingers lifting.
            (gpui::ScrollDelta::Pixels(_), gpui::TouchPhase::Started) => Some(0.),
            (gpui::ScrollDelta::Pixels(_), gpui::TouchPhase::Ended) => None,
            (gpui::ScrollDelta::Pixels(_), _) => pull.map(|pull| pull + dx),
            // A wheel: clicks once at the edge pull.
            (gpui::ScrollDelta::Lines(_), _) if was_at_edge && dx > 0. => {
                Some(pull.unwrap_or(0.) + dx)
            }
            (gpui::ScrollDelta::Lines(_), _) => pull.filter(|_| dx >= 0.),
        };
        let next = next.map(|pull| pull.max(0.));
        if next.is_some_and(|pull| pull >= PULL_DISTANCE) {
            self.band.pull.set(None);
            self.load_older(cx);
        } else if next != pull {
            self.band.pull.set(next);
            cx.notify();
        }
    }

    fn apply_graph(&mut self, result: Result<WorkflowGraph, CoreError>, cx: &mut Context<Self>) {
        self.band.loading_older = false;
        let graph = match result {
            Ok(graph) => graph,
            // A failed refresh keeps the last graph; the terminal shows why.
            Err(_) if !self.graph.nodes.is_empty() => return,
            Err(error) => {
                self.graph_error = Some(message(error));
                cx.notify();
                return;
            }
        };
        self.graph_error = None;
        if graph == self.graph {
            return;
        }

        // Keeps the selection by node identity, falling back to the opened
        // worktree's current state, or else the main branch.
        let mut keys: Vec<String> = self
            .selected_nodes
            .iter()
            .map(|&i| self.graph.nodes[i].key.clone())
            .collect();
        // The first graph of a repository opened before shows what was
        // selected then; one that has not got it yet, as history still
        // loads, leaves it waiting for the next, until another is chosen.
        let restored = keys.is_empty() || !self.restore_keys.is_empty();
        if restored {
            keys = std::mem::take(&mut self.restore_keys);
        }
        let idle_changed = self.graph.idle_days != graph.idle_days;
        self.graph = graph;
        // The prune dialog, open as its idle time changes, lists again.
        if idle_changed {
            self.refresh_prune_items();
        }
        self.band.layout.take();
        // A plan left open in a run before comes back, while it holds;
        // else a progress branch with none open is left over, and goes.
        let wip = wtf_core::plan::REWRITE_BRANCH;
        if self.plan.is_none()
            && let Some(repo) = self.repo_path.clone()
        {
            if let Some(plan) = wtf_core::plan::saved(&repo) {
                self.install_plan(&repo, plan, cx);
                self.side_panel = Some(SidePanel::Plan);
                self.work_out_plan(cx);
            } else if self.graph.branches.iter().any(|branch| branch.name == wip) {
                cx.background_executor()
                    .spawn(async move { wtf_core::plan::mark_wip(&repo, wip, None) })
                    .detach();
            }
        }
        // Drafts of worktrees the graph no longer has go, so a new one at
        // the same path starts empty.
        let worktrees: HashSet<&str> = self
            .graph
            .nodes
            .iter()
            .filter_map(|node| match &node.tip {
                Revision::Worktree(path) => Some(path.as_str()),
                Revision::Commit(_) => None,
            })
            .collect();
        self.drafts
            .retain(|path, _| worktrees.contains(path.as_str()));
        self.band.hovered_node = None;
        self.update_menus(cx);
        // A node goes by its first commit; one regrouped since is found by
        // the commit it holds.
        let mut selected: Vec<usize> = keys
            .iter()
            .filter_map(|key| {
                let nodes = &self.graph.nodes;
                nodes.iter().position(|node| &node.key == key).or_else(|| {
                    nodes
                        .iter()
                        .position(|node| node.commits.iter().any(|commit| &commit.id == key))
                })
            })
            .collect();
        selected.dedup();
        let waiting = match restored && selected.is_empty() {
            true => keys.clone(),
            false => Vec::new(),
        };
        if selected.is_empty() {
            let root = self
                .repo_path
                .as_deref()
                .map(|path| path.trim_end_matches('/'));
            let current = self.graph.nodes.iter().position(|node| {
                matches!(&node.tip, Revision::Worktree(path)
                    if Some(path.trim_end_matches('/')) == root)
            });
            selected.extend(current.or(self.graph.main_node));
        }

        // A stash made from here, once in, is shown and picked in the
        // attention panel, its group open. One that never comes, failed or
        // cancelled, is given up after a while.
        if let Some((before, asked)) = &self.awaiting_stash {
            let newest = self
                .graph
                .stashes
                .first()
                .map(|stash| (stash.id.clone(), stash.name.clone()));
            match newest {
                Some((id, name)) if Some(&id) != before.as_ref() => {
                    self.awaiting_stash = None;
                    self.collapsed_sections.remove(&Section::Stashes);
                    self.side_panel = Some(SidePanel::Attention);
                    self.last_panel = SidePanel::Attention;
                    self.reveal_attention_stash.set(true);
                    self.update_menus(cx);
                    self.show_stash(&name, cx);
                    cx.notify();
                    return;
                }
                _ if asked.elapsed() > STASH_WAIT => self.awaiting_stash = None,
                _ => {}
            }
        }

        // A branch shown from Go To is selected once drawn. A graph built
        // before it was asked for keeps it waiting.
        if let Some(name) = self.reveal_branch.clone() {
            let node = self
                .graph
                .nodes
                .iter()
                .position(|node| node.refs.contains(&name));
            let built = self
                .graph
                .branches
                .iter()
                .any(|branch| branch.name == name && branch.shown);
            if let Some(node) = node {
                self.outside_graph = false;
                selected = vec![node];
                self.band.reveal.set(Some(node));
            }
            if node.is_some() || built {
                self.reveal_branch = None;
            }
        }

        // A branch shown from outside the graph stays shown.
        if self.outside_graph {
            if std::mem::take(&mut self.reveal_stash)
                && let Some(stash) = &self.stash_view
            {
                self.band.reveal.set(self.stash_node(&stash.name));
            }
            cx.notify();
            return;
        }
        let range = self.graph.range(&selected);
        if range != self.range {
            // The same nodes, grown or moved by new commits, as an agent at
            // work makes them: their changes load where the reader is.
            let same = !restored
                && selected.len() == keys.len()
                && selected
                    .iter()
                    .zip(&keys)
                    .all(|(&i, key)| self.graph.nodes[i].key == *key);
            self.keep_place = same;
            // Shown while the saved one waits, it is not saved over it.
            self.fallback = !waiting.is_empty();
            // Come back to, the worktree worked in then and the commit
            // picked in the selection.
            let pick = match restored && waiting.is_empty() {
                true => self.restore_saved_worktree(&selected),
                false => None,
            };
            self.set_selection(selected, cx);
            if pick.is_some() {
                self.pending_commit = pick;
            }
            self.keep_place = false;
            self.fallback = false;
        } else {
            self.selected_nodes = selected;
            // Uncommitted changes may have changed under the same range.
            let live = matches!(range, Some((_, Revision::Worktree(_))));
            if live && self.narrowed.is_empty() {
                let keep = self.selected_file.map(|i| self.files[i].path().to_string());
                self.load_files(keep, cx);
            }
        }
        if !waiting.is_empty() {
            self.restore_keys = waiting;
        }
        cx.notify();
    }

    fn choose_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        // The workspace decides the tab: this one when empty, otherwise a new one.
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            this.update_in(cx, |_, window, cx| {
                window.dispatch_action(Box::new(OpenPath { path }), cx)
            })
            .ok();
        })
        .detach();
    }

    pub fn hover_node(&mut self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        let next = match hovered {
            true => Some(index),
            false if self.band.hovered_node == Some(index) => None,
            false => self.band.hovered_node,
        };

        if next != self.band.hovered_node {
            self.band.hovered_node = next;
            cx.notify();
        }
    }

    /// A plain click selects one node; Cmd-click toggles it in the selection.
    /// Selects a node from outside the graph, such as a list or Go To, and
    /// scrolls the graph to it. A click in the graph leaves the graph where
    /// it is: what was clicked is in view, or meant to be left there.
    pub(super) fn select_and_reveal(&mut self, index: usize, cx: &mut Context<Self>) {
        self.click_node(index, false, cx);
        self.band.reveal.set(Some(index));
        cx.notify();
    }

    pub fn click_node(&mut self, index: usize, toggle: bool, cx: &mut Context<Self>) {
        let mut selected = self.selected_nodes.clone();
        if !toggle {
            selected = vec![index];
        } else if let Some(at) = selected.iter().position(|&i| i == index) {
            selected.remove(at);
        } else {
            selected.push(index);
        }
        if selected == self.selected_nodes && self.narrowed.is_empty() {
            return;
        }
        self.set_selection(selected, cx);
    }

    /// Shows a branch with no history in common with the main branch, which
    /// the graph cannot draw: all its commits, from nothing to its tip.
    fn show_unrelated(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(tip) = self
            .graph
            .branches
            .iter()
            .find(|branch| branch.name == name)
            .map(|branch| branch.commit.clone())
        else {
            return;
        };
        self.set_selection(Vec::new(), cx);
        self.range = Some((None, Revision::Commit(tip)));
        self.outside_graph = true;
        self.load_commits(cx);
        self.load_files(None, cx);
        cx.notify();
    }

    /// Shows a stash: what it held staged and unstaged, untracked files
    /// with the unstaged, as the staging view would, but read-only.
    pub fn show_stash(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(stash) = self.graph.stashes.iter().find(|s| s.name == name).cloned() else {
            return;
        };
        self.set_selection(Vec::new(), cx);
        self.range = Some((Some(stash.base.clone()), Revision::Commit(stash.id.clone())));
        self.outside_graph = true;
        self.commits = vec![Commit {
            id: stash.id.clone(),
            short_id: popups::short_hash(&stash.id),
            summary: format!("{} — {}", stash.name, stash.message),
            body: match &stash.branch {
                Some(branch) => format!("Stashed on {branch}."),
                None => "Stashed on a detached HEAD.".to_string(),
            },
            author: String::new(),
            email: String::new(),
            time: stash.time,
            parent: Some(stash.base.clone()),
        }];
        self.stash_view = Some(stash);
        self.load_files(None, cx);
        // The graph scrolls to its marker, turning stashes on to draw it.
        if self.attention.stashes {
            self.band.reveal.set(self.stash_node(name));
        } else {
            self.reveal_stash = true;
            self.change_attention(|attention| attention.stashes = true, cx);
        }
        cx.notify();
    }

    /// Shows a file handed to the app from outside: its worktree selected,
    /// and the file picked among the changes, or opened in a snapshot.
    pub fn reveal_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.reveal_file = Some(path);
        if !self.graph.nodes.is_empty() {
            self.apply_reveal_file(cx);
        }
    }

    /// The repository's worktrees: each folder, with its branch unless
    /// detached, and whether it has uncommitted changes.
    pub fn worktrees(&self) -> Vec<(String, Option<String>, bool)> {
        self.graph
            .nodes
            .iter()
            .filter_map(|node| match &node.tip {
                Revision::Worktree(path) => Some((
                    path.clone(),
                    node.branch.clone(),
                    (node.added, node.removed) != (0, 0),
                )),
                Revision::Commit(_) => None,
            })
            .collect()
    }

    /// Whether the graph has a worktree at `path`.
    pub fn has_worktree(&self, path: &str) -> bool {
        let path = path.trim_end_matches('/');
        self.graph.nodes.iter().any(
            |node| matches!(&node.tip, Revision::Worktree(p) if p.trim_end_matches('/') == path),
        )
    }

    fn apply_reveal_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.reveal_file.take() else {
            return;
        };
        let inside = |root: &str| -> Option<String> {
            let root = root.trim_end_matches('/');
            match path.strip_prefix(root)? {
                "" => Some(String::new()),
                rest => rest.strip_prefix('/').map(str::to_string),
            }
        };
        // The deepest worktree holding it, as one may sit inside another.
        let worktree = self
            .graph
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| match &node.tip {
                Revision::Worktree(root) => Some((i, root.len(), inside(root)?)),
                Revision::Commit(_) => None,
            })
            .max_by_key(|(_, len, _)| *len);
        let (rel, moved) = match worktree {
            Some((node, _, rel)) => {
                let moved = self.selected_nodes != [node] || self.outside_graph;
                if moved {
                    // A worktree alone, with no file in it, picks none.
                    self.pending_file = (!rel.is_empty() && !std::path::Path::new(&path).is_dir())
                        .then(|| rel.clone());
                    self.set_selection(vec![node], cx);
                }
                self.band.reveal.set(Some(node));
                (rel, moved)
            }
            // A clean worktree has no node: the file is found in what is
            // selected.
            None => match self.repo_path.as_deref().and_then(inside) {
                Some(rel) => (rel, false),
                None => return,
            },
        };
        let is_file = !rel.is_empty() && !std::path::Path::new(&path).is_dir();
        if !is_file {
            self.pending_file = None;
        } else if self.snapshot_mode {
            self.pending_file = None;
            self.open_found(rel, None, cx);
        } else if moved || self.files_task.is_some() {
            self.pending_file = Some(rel);
        } else {
            self.pending_file = None;
            match self.files.iter().position(|file| file.path() == rel) {
                Some(index) => self.select_file(Some(index), cx),
                None => self.open_in_tree(rel, cx),
            }
        }
        cx.notify();
    }

    /// Opens a file in the snapshot, switching to it, as one not changed
    /// has nothing to show among the changes.
    fn open_in_tree(&mut self, path: String, cx: &mut Context<Self>) {
        self.snapshot_mode = true;
        self.side_panel = Some(SidePanel::Files);
        self.update_menus(cx);
        self.open_found(path, None, cx);
    }

    /// The node a stash was made on, when the graph reaches back to it.
    fn stash_node(&self, name: &str) -> Option<usize> {
        self.graph
            .nodes
            .iter()
            .position(|node| node.stashes.iter().any(|stash| stash == name))
    }

    /// Makes the worktree saved with the selection the current one again,
    /// when it is still there, and gives the commit then picked when the
    /// selection holds it.
    fn restore_saved_worktree(&mut self, selected: &[usize]) -> Option<String> {
        if let Some(path) = self.restore_worktree.take()
            && self.worktree_node(&path).is_some()
        {
            self.current_worktree = Some(path);
        }
        let pick = self.restore_pick.take()?;
        selected
            .iter()
            .filter_map(|&i| self.graph.nodes.get(i))
            .any(|node| node.commits.iter().any(|commit| commit.id == pick))
            .then_some(pick)
    }

    /// Saves the selection, the worktree worked in and the commit picked,
    /// as they change, for the repository's next opening. Not while a saved
    /// one still waits for its history, nor before there is any.
    fn save_view(&mut self) {
        let Some(repo) = self.repo_path.clone() else {
            return;
        };
        if self.fallback || !self.restore_keys.is_empty() || self.selected_nodes.is_empty() {
            return;
        }
        let picked = self
            .pending_commit
            .clone()
            .or_else(|| match self.narrowed[..] {
                [index] => self.commits.get(index).map(|commit| commit.id.clone()),
                _ => None,
            });
        let fields: Vec<String> = self
            .selected_nodes
            .iter()
            .filter_map(|&i| self.graph.nodes.get(i))
            .map(|node| node.key.clone())
            .chain(
                self.current_worktree
                    .as_ref()
                    .map(|path| format!("{SAVED_WORKTREE}{path}")),
            )
            .chain(picked.map(|id| format!("{SAVED_PICK}{id}")))
            .collect();
        let view = fields.join("\t");
        if view != self.saved_view {
            recent::save_repo_fields(SELECTIONS, &repo, &fields);
            self.saved_view = view;
        }
    }

    fn set_selection(&mut self, selected: Vec<usize>, cx: &mut Context<Self>) {
        // A selection made gives up one waiting to come back.
        self.restore_keys.clear();
        // Anything else selected takes the middle back from a plan's merge.
        if let Some(view) = self.plan.as_mut() {
            view.middle = false;
        }
        // The last worktree among those selected becomes the current one.
        if let Some(path) =
            selected
                .iter()
                .rev()
                .find_map(|&i| match &self.graph.nodes.get(i)?.tip {
                    Revision::Worktree(path) => Some(path.clone()),
                    Revision::Commit(_) => None,
                })
        {
            self.current_worktree = Some(path);
        }
        self.worktree_split = None;
        self.line_selection = None;
        self.revealed_rows.clear();
        self.outside_graph = false;
        self.stash_view = None;
        self.range = self.graph.range(&selected);
        self.selected_nodes = selected;
        self.narrowed.clear();
        self.commit_anchor = None;
        self.follow_thread();
        // A snapshot keeps the last commits and files in view until the new
        // ones come, so stepping through versions does not flash.
        if !self.snapshot_mode {
            self.commits.clear();
            self.files.clear();
        }
        self.commits_task = None;
        self.pending_commit = None;
        // A commit waiting for the model's message goes only where it was
        // asked for.
        self.draft.commit_when_written = false;
        // Each worktree has a commit box of its own.
        let worktree = self.staging_worktree();
        if let Some(path) = worktree.filter(|path| self.draft.worktree.as_ref() != Some(path)) {
            let next = self.drafts.remove(&path).unwrap_or_else(|| CommitDraft {
                worktree: Some(path),
                ..CommitDraft::default()
            });
            let mut previous = std::mem::replace(&mut self.draft, next);
            // What was typed waits for the worktree's return; a message the
            // model is still writing stops, as it would land in this one,
            // and is asked for again on the return.
            if std::mem::take(&mut previous.writing_message) {
                (previous.suggest_task, previous.suggest_key) = (None, None);
            }
            self.message_scroll.set_offset(point(px(0.), px(0.)));
            if let Some(path) = previous.worktree.clone() {
                self.drafts.insert(path, previous);
            }
        }
        self.select_file(None, cx);
        if self.range.is_none() && !self.selected_nodes.is_empty() {
            self.error_message = Some("Select nodes on one line of history.".to_string());
        } else {
            self.error_message = None;
            self.load_commits(cx);
            self.load_files(None, cx);
        }
        cx.notify();
    }

    fn load_commits(&mut self, cx: &mut Context<Self>) {
        let (Some(repo_path), Some((base, tip))) = (self.repo_path.clone(), self.range.clone())
        else {
            return;
        };
        let load = cx
            .background_executor()
            .spawn(async move { wtf_core::range_commits(&repo_path, base.as_deref(), &tip) });
        self.commits_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                this.commits_task = None;
                match result {
                    Ok(commits) => this.commits = commits,
                    Err(error) => this.error_message = Some(message(error)),
                }
                if let Some(id) = this.pending_commit.take() {
                    this.narrow_to(&id, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// A click narrows the diff to one commit, or widens it back when that was
    /// the only one; Cmd-click toggles a commit and Shift-click selects a range.
    fn click_commit(&mut self, index: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        match self.commit_anchor {
            Some(anchor) if modifiers.shift => {
                self.narrowed = (anchor.min(index)..=anchor.max(index)).collect();
            }
            _ if modifiers.platform => {
                match self.narrowed.iter().position(|&i| i == index) {
                    Some(at) => {
                        self.narrowed.remove(at);
                    }
                    None => self.narrowed.push(index),
                }
                self.commit_anchor = Some(index);
            }
            _ => {
                self.narrowed = if self.narrowed == [index] {
                    Vec::new()
                } else {
                    vec![index]
                };
                self.commit_anchor = Some(index);
            }
        }
        self.reload_files(cx);
    }

    /// A bead in the graph: the first click selects its node with all its
    /// commits; on a selected node, a click picks the bead's commit, and
    /// another on the same bead goes back to all of them.
    pub fn click_bead(&mut self, node: usize, commit: String, cx: &mut Context<Self>) {
        if self.selected_nodes != [node] {
            self.set_selection(vec![node], cx);
            return;
        }
        let picked = self.commits.iter().position(|c| c.id == commit);
        if picked.is_some() && self.narrowed == picked.into_iter().collect::<Vec<_>>() {
            self.show_all_commits(cx);
        } else {
            self.narrow_to(&commit, cx);
        }
    }

    /// Cmd- or Shift-click on a bead of a selected node: adds or removes its
    /// commit, or picks the run from the last picked one, as in the commit
    /// list. False when the node isn't selected or its commits aren't loaded.
    pub fn pick_bead(
        &mut self,
        node: usize,
        commit: &str,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.selected_nodes.contains(&node) {
            return false;
        }
        let Some(index) = self.commits.iter().position(|c| c.id == commit) else {
            return false;
        };
        // Nothing picked yet: the whole node was shown; a Shift-click then
        // runs from the node's newest commit.
        if self.narrowed.is_empty() && modifiers.shift && self.commit_anchor.is_none() {
            self.commit_anchor = Some(0);
        }
        self.click_commit(index, modifiers, cx);
        if self.narrowed.is_empty() {
            self.commit_anchor = None;
        }
        cx.notify();
        true
    }

    /// Selects a commit from elsewhere, such as Go To: its node, then the
    /// commit once the node's commits are loaded.
    pub fn select_commit(&mut self, node: usize, commit: String, cx: &mut Context<Self>) {
        if self.selected_nodes == [node] && !self.commits.is_empty() {
            self.narrow_to(&commit, cx);
        } else {
            self.set_selection(vec![node], cx);
            self.pending_commit = Some(commit);
            // The node's files would show only until the commit's come.
            self.files_task = None;
        }
        // From outside the graph: the graph goes to it.
        self.band.reveal.set(Some(node));
    }

    /// Narrows the diff to one listed commit.
    fn narrow_to(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(index) = self.commits.iter().position(|commit| commit.id == id) else {
            return;
        };
        self.narrowed = vec![index];
        self.commit_anchor = Some(index);
        self.scroll_to_commit.set(Some(index));
        self.reload_files(cx);
    }

    /// Widens the diff back to the whole selection of nodes.
    fn show_all_commits(&mut self, cx: &mut Context<Self>) {
        self.narrowed.clear();
        self.commit_anchor = None;
        self.reload_files(cx);
    }

    fn reload_files(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot_mode {
            self.files.clear();
        }
        self.select_file(None, cx);
        self.load_files(None, cx);
        cx.notify();
    }

    /// Loads the changed files, keeping `keep` selected if it is still there.
    /// Counts what the diff from `base` to `tip` changes, for the header,
    /// unless it is counted already.
    fn load_totals(
        &mut self,
        repo: &str,
        base: Option<String>,
        tip: Revision,
        cx: &mut Context<Self>,
    ) {
        let range = (base.clone(), tip.clone());
        // A worktree's files change on disk, so its counts are read again.
        let fixed = matches!(tip, Revision::Commit(_));
        if fixed && self.totals.as_ref().is_some_and(|(of, _)| *of == range) {
            return;
        }
        let repo = repo.to_string();
        let count = cx
            .background_executor()
            .spawn(async move { wtf_core::diff_totals(&repo, base.as_deref(), &tip) });
        self.totals_task = Some(cx.spawn(async move |this, cx| {
            let totals = count.await;
            this.update(cx, |this, cx| {
                if let Ok(totals) = totals {
                    this.totals = Some((range, totals));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn load_files(&mut self, keep: Option<String>, cx: &mut Context<Self>) {
        // A snapshot's open file is the one whose changes load, for its tints.
        let keep = match self.snapshot_mode {
            true => self.snapshot.path.clone().or(keep),
            false => keep,
        };
        let range = commit_range(&self.commits, &self.narrowed).or_else(|| self.range.clone());
        // A worktree's files change on disk; a commit's never do.
        if let Some((_, Revision::Worktree(_))) = &range {
            self.snapshot.stale = true;
        }
        let (Some(repo_path), Some((base, tip))) = (self.repo_path.clone(), range) else {
            return;
        };
        let keep_place = std::mem::take(&mut self.keep_place);
        // A file handed from outside is picked over the one kept; with no
        // changes, it opens in a snapshot.
        let handed = self.pending_file.take();
        let keep = handed.clone().or(keep);
        self.load_totals(&repo_path, base.clone(), tip.clone(), cx);
        // A selected worktree alone shows its changes split for staging.
        let worktree = self.staging_worktree();
        let stash = self.stash_view.clone();
        let load = cx.background_executor().spawn(async move {
            if let Some(stash) = stash {
                return wtf_core::stash_files(&repo_path, &stash)
                    .map(|(files, split)| (files, Some(split), (Vec::new(), false)));
            }
            match worktree {
                Some(path) => wtf_core::worktree_status(&path).map(|status| {
                    let split = status.unstaged.len();
                    let mut files = status.unstaged;
                    files.extend(status.staged);
                    (files, Some(split), (status.inside, status.picking))
                }),
                None => wtf_core::changed_files(&repo_path, base.as_deref(), &tip)
                    .map(|files| (files, None, (Vec::new(), false))),
            }
        });
        self.files_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                this.files_task = None;
                match result {
                    Ok((files, split, (inside, picking))) => {
                        this.files = files;
                        this.note_wrapped_files();
                        this.worktree_split = split;
                        this.submodules_inside = inside;
                        this.picking = picking;
                        this.error_message = None;
                        let kept = keep.and_then(|path| {
                            this.files.iter().position(|file| file.path() == path)
                        });
                        if let Some(path) = handed.filter(|_| kept.is_none()) {
                            this.open_in_tree(path, cx);
                        }
                        if split.is_some() {
                            this.suggest_message(cx);
                        }
                        if this.is_stacked() {
                            // Without one to keep, the first file as the tree lists them.
                            this.selected_file =
                                kept.or_else(|| this.file_order().first().copied());
                            this.load_stacked(kept.is_some() || keep_place, cx);
                        } else {
                            match kept {
                                Some(index) => {
                                    this.selected_file = Some(index);
                                    this.load_diff(true, cx);
                                }
                                None => this.select_file((!this.files.is_empty()).then_some(0), cx),
                            }
                        }
                    }
                    Err(error) => this.error_message = Some(message(error)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Selecting a file scrolls the changes to it; among too many files to
    /// open at once, it opens it too.
    fn select_file(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.selected_file = index;
        if !self.is_stacked() {
            self.load_diff(false, cx);
            return;
        }
        if self.many_files()
            && let Some(path) = index
                .and_then(|i| self.files.get(i))
                .map(|f| f.path().to_string())
            && self.is_folded(&path)
        {
            self.set_folded(path, false);
            self.after_fold(cx);
        }
        let header = index.and_then(|file| {
            self.stack
                .items
                .iter()
                .position(|item| matches!(item, StackItem::Header(i) if *i == file))
                .map(|header| header.saturating_sub(1))
        });
        if let Some(header) = header {
            self.stack
                .scroll
                .scroll_to_item_strict(self.below_bar(header), ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.diff_pane.mode != mode {
            self.diff_pane.mode = mode;
            self.reload_changes(cx);
        }
    }

    fn reload_changes(&mut self, cx: &mut Context<Self>) {
        if self.is_stacked() {
            self.load_stacked(false, cx);
        } else {
            self.load_diff(false, cx);
        }
    }

    /// Whether changes show in the stacked view: always, once there are
    /// files; a worktree's even without, as the commit box lives there.
    fn is_stacked(&self) -> bool {
        self.worktree_split.is_some() || !self.files.is_empty()
    }

    /// Too many files to open at once: they all start folded, and each
    /// loads its diff when opened.
    pub(super) fn many_files(&self) -> bool {
        self.files.len() > MAX_STACKED_FILES
    }

    /// Whether a file of the stacked view shows only its header.
    pub(super) fn is_folded(&self, path: &str) -> bool {
        match self.many_files() {
            true => !self.unfolded.contains(path),
            false => self.folded.contains(path),
        }
    }

    /// The worktree to stage in: the only selected node, when it is one.
    fn staging_worktree(&self) -> Option<String> {
        if !self.narrowed.is_empty() {
            return None;
        }
        let [index] = self.selected_nodes[..] else {
            return None;
        };
        match &self.graph.nodes.get(index)?.tip {
            Revision::Worktree(path) => Some(path.clone()),
            Revision::Commit(_) => None,
        }
    }

    /// A refresh keeps the current diff and scroll position until the new one is ready.
    fn load_diff(&mut self, refresh: bool, cx: &mut Context<Self>) {
        self.diff_pane.task = None;
        if !refresh {
            self.diff_pane.diff = None;
            self.diff_pane.loading = false;
        }
        let (Some(repo_path), Some(file)) = (
            self.repo_path.clone(),
            self.selected_file.and_then(|index| self.files.get(index)),
        ) else {
            self.diff_pane.diff = None;
            return;
        };
        self.diff_pane.loading = !refresh;
        let (file, mode) = (file.clone(), self.diff_pane.mode);
        let text_diff = preferences::text_diff_rule(&repo_path);
        let load = cx
            .background_executor()
            .spawn(async move { wtf_core::file_diff(&repo_path, &file, mode, &text_diff) });
        self.diff_pane.task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                this.diff_pane.loading = false;
                match result {
                    Ok(diff) => {
                        if !refresh {
                            let first =
                                diff_view::first_change(this.shown_rows(&diff)).unwrap_or(0);
                            // Changes near the top leave the commit header in view.
                            let row = match first.saturating_sub(CONTEXT_ROWS) {
                                0 => 0,
                                row => this.below_bar(row),
                            };
                            this.diff_pane
                                .scroll
                                .scroll_to_item_strict(row, ScrollStrategy::Top);
                        }
                        this.diff_pane.diff = Some(diff);
                        this.syntax.borrow_mut().clear();
                        this.syntax_generation.set(this.syntax_generation.get() + 1);
                        this.error_message = None;
                    }
                    Err(error) => this.error_message = Some(message(error)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Picks up commands recorded since the last call and prints them in the
    /// terminal, which also flushes lines held during full-screen programs.
    /// The shown tab first sends the shell to its worktree, so the terminal
    /// reads as if its commands were typed there.
    fn sync_log(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let mut new = wtf_core::log_since(self.log_seq);
        if let Some(last) = new.last() {
            self.log_seq = last.seq;
        }
        // The log is shared by all windows; this one shows its repository's.
        new.retain(|entry| self.runs_here(&entry.dir));
        let shown = preferences::terminal_shown(self.show_all_commands);
        let worktree = self.command_path();
        self.terminal.update(cx, |terminal, cx| {
            if let Some(dir) = worktree.filter(|_| preferences::terminal_follow()) {
                terminal.follow(&dir, cx);
            }
            let lines = console_view::lines(&new, &shown, terminal.cwd());
            terminal.announce(lines, cx);
        });
    }

    /// Whether a command ran in this window's repository or one of its worktrees.
    fn runs_here(&self, dir: &str) -> bool {
        let dir = dir.trim_end_matches('/');
        let repo = self
            .repo_path
            .as_deref()
            .map(|path| path.trim_end_matches('/'));
        repo == Some(dir)
            || self.graph.nodes.iter().any(|node| {
                matches!(&node.tip, Revision::Worktree(path) if path.trim_end_matches('/') == dir)
            })
    }

    /// The panels open and the modes away from their defaults, by name,
    /// for the session to bring back.
    pub fn open_panels(&self, cx: &gpui::App) -> Vec<String> {
        // A plan brings its panel back itself, from where it is saved.
        let side = self.side_panel.and_then(|panel| match panel {
            SidePanel::Attention => Some("attention"),
            SidePanel::Files => Some("files"),
            SidePanel::Plan => None,
        });
        let console = self.console_open(cx).then_some("console");
        let snapshot = self.snapshot_mode.then_some("snapshot");
        let structural = (self.diff_pane.mode == DiffMode::Structural).then_some("structural");
        let wrap = match self.diff_pane.wrap {
            WrapMode::Wrap => Some("wrap"),
            WrapMode::Auto => None,
            WrapMode::NoWrap => Some("nowrap"),
        };
        let unified = self.diff_pane.unified.map(|one| match one {
            true => "one-column",
            false => "split",
        });
        side.into_iter()
            .chain(console)
            .chain(snapshot)
            .chain(structural)
            .chain(wrap)
            .chain(unified)
            .map(str::to_string)
            // Each file shown as it reads, by its path.
            .chain(
                self.previewed
                    .iter()
                    .map(|(path, on)| format!("{PREVIEW_PANEL}{}{path}", u8::from(*on))),
            )
            .collect()
    }

    /// Opens the panels and sets the modes a session saved, by name.
    pub fn restore_panels(&mut self, panels: &[String], cx: &mut Context<Self>) {
        for panel in panels {
            match panel.as_str() {
                "attention" => self.side_panel = Some(SidePanel::Attention),
                "files" => self.side_panel = Some(SidePanel::Files),
                "console" => self.terminal.update(cx, |terminal, _| terminal.open = true),
                "snapshot" => {
                    self.snapshot_mode = true;
                    self.side_panel = Some(SidePanel::Files);
                }
                "structural" => self.diff_pane.mode = DiffMode::Structural,
                _ if panel.starts_with(PREVIEW_PANEL) => {
                    let rest = &panel[PREVIEW_PANEL.len()..];
                    if let Some(path) = rest.get(1..) {
                        self.previewed
                            .insert(path.to_string(), rest.starts_with('1'));
                    }
                }
                "wrap" => self.diff_pane.wrap = WrapMode::Wrap,
                "nowrap" => self.diff_pane.wrap = WrapMode::NoWrap,
                "one-column" => self.diff_pane.unified = Some(true),
                "split" => self.diff_pane.unified = Some(false),
                _ => {}
            }
        }
        if let Some(panel) = self.side_panel {
            self.last_panel = panel;
        }
        cx.notify();
    }

    /// Whether the terminal dock is open: in every tab of the window, as
    /// they share the terminal.
    fn console_open(&self, cx: &gpui::App) -> bool {
        self.terminal.read(cx).open
    }

    /// Opens or closes the terminal dock, in every tab of the window.
    fn toggle_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.console_open(cx);
        self.terminal.update(cx, |terminal, _| terminal.open = open);
        if open {
            self.terminal.read(cx).focus(window);
        } else {
            self.focus.focus(window);
        }
        cx.notify();
    }

    /// Follows the mouse while a panel border is dragged.
    fn drag_border(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The graph follows a drag that started on its empty part.
        if let Some((start, offset)) = self.band.drag {
            if event.pressed_button != Some(MouseButton::Left) {
                self.band.drag = None;
                return;
            }
            let max = self.band.scroll.max_offset();
            let moved = event.position - start;
            let x = (offset.x + moved.x).clamp(-max.width, px(0.));
            let y = (offset.y + moved.y).clamp(-max.height, px(0.));
            self.band.scroll.set_offset(point(x, y));
            cx.notify();
            return;
        }
        let Some(border) = self.dragging else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            crate::panels::save(self.panel_sizes);
            return;
        }
        let height = f32::from(window.viewport_size().height);
        let y = f32::from(event.position.y);
        let max = (height - MIN_MAIN_HEIGHT).max(MIN_PANEL_HEIGHT);
        match border {
            Border::SnapshotHeader => {
                if let Some((from, start)) = self.header_drag {
                    let lines = HEADER_LINE * preferences::ui_size();
                    self.panel_sizes.snapshot_header =
                        Some((start + y - from).clamp(2. * lines, max));
                }
            }
            Border::CommitHeader => {
                if let Some((from, start)) = self.header_drag {
                    let lines = HEADER_LINE * preferences::ui_size();
                    let least = 2. * HEADER_PADDING + 2. * lines;
                    self.panel_sizes.commit_header = Some((start + y - from).clamp(least, max));
                }
            }
            Border::Dock => self.panel_sizes.dock = (height - y).clamp(MIN_PANEL_HEIGHT, max),
            Border::Graph => {
                let top = workspace::TAB_BAR_HEIGHT;
                self.panel_sizes.graph = Some((y - top).clamp(MIN_PANEL_HEIGHT, max))
            }
            Border::Sidebar => {
                let x = f32::from(window.viewport_size().width - event.position.x);
                let width = x - SIDEBAR_STRIP_WIDTH;
                self.panel_sizes.sidebar = width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
            }
            Border::Commits => {
                let right = match (self.repo_path.is_some(), self.side_panel) {
                    (false, _) => 0.,
                    (true, Some(_)) => SIDEBAR_STRIP_WIDTH + self.panel_sizes.sidebar + 8.,
                    (true, None) => SIDEBAR_STRIP_WIDTH,
                };
                let width = f32::from(window.viewport_size().width) - right;
                let max = (width - MIN_DIFF_WIDTH).max(MIN_COLUMN_WIDTH);
                self.panel_sizes.commits = f32::from(event.position.x).clamp(MIN_COLUMN_WIDTH, max);
            }
        }
        cx.notify();
    }

    /// Opens a submodule, by its path in the worktree in review or else the
    /// repository, as a tab of its own.
    pub(super) fn open_submodule(&self, path: &str, cx: &mut Context<Self>) {
        let root = self
            .staging_worktree()
            .or_else(|| self.current_worktree_path().map(str::to_string))
            .or_else(|| self.repo_path.clone());
        let Some(root) = root else {
            return;
        };
        let full = Path::new(&root).join(path).to_string_lossy().into_owned();
        // After this update: opening a tab updates the window this runs in.
        cx.defer(move |cx| workspace::open_paths(vec![full], cx));
    }

    /// A border let go: its panel keeps that size from now on; the graph
    /// stays where a drag left it.
    fn end_drag(&mut self, _: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging.take().is_some() {
            crate::panels::save(self.panel_sizes);
        }
        if self.band.drag.take().is_some() {
            cx.notify();
        }
    }

    /// The terminal under the review. It occludes what lies behind it, the
    /// root's listeners too, so a border dragged over it is followed here.
    fn dock(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .on_mouse_move(cx.listener(Self::drag_border))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .flex()
            .flex_col()
            .flex_none()
            .h(px(self.panel_sizes.dock))
            .child(border_handle("dock-border", theme).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = Some(Border::Dock);
                    cx.stop_propagation();
                }),
            ))
            .child(div().flex_1().min_h_0().child(self.terminal.clone()))
    }

    fn title(&self) -> String {
        let name = self
            .repo_path
            .as_deref()
            .and_then(|path| Path::new(path).file_name());
        let name = name.map_or("wtf".into(), |name| name.to_string_lossy());
        match &self.diff_pane.diff {
            Some(diff) => format!("{name} — {}", diff.language),
            None => name.into_owned(),
        }
    }

    fn toggle_combine_commits(&mut self, cx: &mut Context<Self>) {
        self.combine_commits = !self.combine_commits;
        self.update_menus(cx);
        self.start_refresh(cx);
        cx.notify();
    }

    fn toggle_refresh_commands(&mut self, cx: &mut Context<Self>) {
        self.show_all_commands = !self.show_all_commands;
        cx.notify();
    }

    /// A tab with no repository yet: a line on what wtf is for, a button
    /// to open one, and the ones opened lately, a click away.
    fn welcome(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let recent: Vec<String> = recent::load().into_iter().take(WELCOME_RECENT).collect();
        let rows = recent.into_iter().enumerate().map(|(k, path)| {
            let name = workspace::folder_name(&path);
            let open = path.clone();
            div()
                .id(("welcome-recent", k))
                .flex()
                .items_baseline()
                .gap(px(8.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|row| row.bg(theme.selection))
                .on_click(cx.listener(move |_, _, window, cx| {
                    window.dispatch_action(Box::new(OpenPath { path: open.clone() }), cx)
                }))
                .child(
                    div()
                        .flex_none()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(name),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(popups::tilde(&path)),
                )
        });
        let recent = rows.collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .child(
                div()
                    .text_color(theme.secondary)
                    .child("Open a Git repository to review its worktrees and commits."),
            )
            .child(
                crate::button::button("welcome-open", crate::button::Kind::Main, theme)
                    .h(px(30.))
                    .px(px(14.))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_repository(window, cx)))
                    .child("Open Repository…  ⌘O"),
            )
            .when(!recent.is_empty(), |page| {
                page.child(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(420.))
                        .max_w_full()
                        .child(
                            div()
                                .px(px(10.))
                                .pb(px(4.))
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.secondary)
                                .child("Recent"),
                        )
                        .children(recent),
                )
            })
    }

    fn detail(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(message) = &self.error_message {
            return placeholder("Something went wrong", Some(message.clone()), theme);
        }
        if self.repo_path.is_none() {
            let hint = "Open a Git repository to review its commits.";
            return placeholder("No repository", Some(hint.into()), theme);
        }
        // A plan's step: its conflicts, message or files.
        if let Some(step) = self.plan_middle_view(theme, window, cx) {
            return step;
        }
        if self.snapshot_mode {
            let view = self.snapshot_view(theme, window, cx);
            // The message keeps one height, four lines unless dragged, so
            // the file under it stays put from version to version.
            let height = self
                .panel_sizes
                .snapshot_header
                .unwrap_or(2. * HEADER_PADDING + 4. * HEADER_LINE * preferences::ui_size());
            return div()
                .flex()
                .flex_col()
                .size_full()
                .when(self.range.is_some(), |pane| {
                    pane.child(
                        div()
                            .id("snapshot-header")
                            .flex_none()
                            .h(px(height))
                            .overflow_y_scroll()
                            .child(self.commit_header(theme, window, cx)),
                    )
                    .child(
                        border_handle("snapshot-header-border", theme).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.dragging = Some(Border::SnapshotHeader);
                                this.header_drag = Some((f32::from(event.position.y), height));
                                cx.stop_propagation();
                            }),
                        ),
                    )
                })
                .children(
                    self.snapshot
                        .path
                        .clone()
                        .map(|path| self.file_steps_bar(&path, theme, cx)),
                )
                .child(div().flex_1().min_h_0().child(view))
                .into_any_element();
        }
        if self.is_stacked() {
            if self.stack.loading {
                return self.with_header(placeholder("Loading…", None, theme), theme, window, cx);
            }
            let spacers = self.header_rows();
            let width = self.stack.scroll.0.borrow().base_handle.bounds().size.width;
            let widest = self.stack.widest;
            self.track_widest(widest, f32::from(width), true, window);
            if let Some(hit) = self.find_reveal() {
                let side = match self.stack.diffs.get(hit.file) {
                    Some(Ok(diff)) => self
                        .shown_rows(diff)
                        .get(hit.row)
                        .and_then(|row| diff_view::pane_side(row, hit.pane)),
                    _ => None,
                };
                if let Some(side) = side {
                    let cols = self.file_cols(hit.file);
                    let part = Self::wrapped_part(&side.text, hit.range.start, cols);
                    let at = self.stack.items.iter().position(|item| {
                        matches!(*item, StackItem::Row { file, row, part: p } if (file, row, p) == (hit.file, hit.row, part))
                    });
                    if let Some(at) = at {
                        self.stack
                            .scroll
                            .scroll_to_item(spacers + at, ScrollStrategy::Center);
                    }
                    self.reveal_diff_sideways(&side.text, &hit.range, cols);
                }
            }
            let list = vertical_only(uniform_list(
                "stacked",
                spacers + self.stack.items.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                    let theme = Theme::for_appearance(window.appearance());
                    // A preview is drawn whole from its first row shown,
                    // over the rows under it, left empty.
                    let mut previewed = HashSet::new();
                    range
                        .filter_map(|index| match index.checked_sub(spacers) {
                            None => Some(spacer()),
                            Some(index) => this.stack.items.get(index).map(|item| match *item {
                                StackItem::Preview(file, _) if !previewed.insert(file) => div()
                                    .w_full()
                                    .h(px(diff_view::row_height()))
                                    .into_any_element(),
                                StackItem::Preview(file, line) => {
                                    this.preview_rows(file, line, &theme, cx)
                                }
                                _ => this.stack_row(item, &theme, cx),
                            }),
                        })
                        .collect()
                }),
            ))
            .track_scroll(self.stack.scroll.clone())
            .flex_1()
            .size_full()
            .font_family(preferences::code_font())
            .font_weight(preferences::code_weight())
            .text_size(px(preferences::code_size()))
            // Headers and code lines share one line height, whatever the font.
            .line_height(px(diff_view::row_height()));
            // The header of the file at the top stays pinned while its lines
            // scroll under it, and from the moment its own row starts to slip
            // under the bar, so it never shows cut.
            // Rows have one height, so the offset tells the top row. Past the
            // top, the list holds still as it lays out, and so does the header.
            let scroll_y = f32::from(-self.stack.scroll.0.borrow().base_handle.offset().y).max(0.);
            let bar = match self.range.is_some() && scroll_y > 0. {
                true => summary_bar_height(),
                false => 0.,
            };
            let top = ((scroll_y + bar) / diff_view::row_height()).max(0.) as usize;
            let pinned = top
                .checked_sub(spacers)
                .and_then(|top| {
                    // A header reaches up into the pad row above it, so it
                    // is at the top once that row is.
                    self.stack.items[..(top + 2).min(self.stack.items.len())]
                        .iter()
                        .rposition(|item| {
                            matches!(item, StackItem::Header(_) | StackItem::Section(..))
                        })
                })
                .and_then(|at| match self.stack.items[at] {
                    StackItem::Header(file) => Some(file),
                    _ => None,
                })
                .filter(|&file| self.stack_item_fits(&StackItem::Header(file)));
            // The next file's header, coming up, pushes the pinned one up
            // and out, so one never covers the other.
            let row = diff_view::row_height();
            let push = top
                .checked_sub(spacers)
                .and_then(|top| {
                    self.stack
                        .items
                        .iter()
                        .skip(top + 2)
                        .position(|item| {
                            matches!(item, StackItem::Header(_) | StackItem::Section(..))
                        })
                        .map(|k| top + 2 + k)
                })
                .map_or(0., |next| {
                    // Headers are two rows tall, from the pad row above them.
                    let y = (spacers + next - 1) as f32 * row - scroll_y;
                    (y - bar - 2. * row).min(0.)
                });
            return div()
                .flex()
                .flex_col()
                .size_full()
                .on_scroll_wheel(cx.listener(Self::scroll_diff_sideways))
                .when(
                    self.worktree_split.is_some() && self.stash_view.is_none(),
                    |pane| {
                        pane.children(self.picking_bar(theme, cx))
                            .child(self.commit_box(theme, window, cx))
                    },
                )
                .child(self.under_header(
                    list.into_any_element(),
                    scroll_y,
                    pinned.map(|file| {
                        let header = div()
                            .font_family(preferences::code_font())
                            .font_weight(preferences::code_weight())
                            .text_size(px(preferences::code_size()))
                            .line_height(px(diff_view::row_height()))
                            .border_b_1()
                            .border_color(theme.separator)
                            .child(self.stack_row_unchecked(&StackItem::Header(file), theme, cx))
                            .into_any_element();
                        (header, push)
                    }),
                    theme,
                    window,
                    cx,
                ))
                .into_any_element();
        }
        if self.diff_pane.loading {
            return self.with_header(placeholder("Loading…", None, theme), theme, window, cx);
        }
        let shown = match &self.diff_pane.diff {
            Some(diff) if !self.shown_rows(diff).is_empty() => {
                let spacers = self.header_rows();
                let width = self
                    .diff_pane
                    .scroll
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .width;
                let cols =
                    self.wrap_cols_for(f32::from(width), false, window)
                        .filter(|_| match self.selected_file {
                            Some(file) => self.wraps_file(file),
                            None => self.diff_pane.wrap == WrapMode::Wrap,
                        });
                let widest = diff_view::widest_changed(self.shown_rows(diff));
                let one = self.diff_pane.one_column.get();
                self.track_widest(widest, f32::from(width), false, window);
                // Wrapped, each row takes as many list rows as it has lines.
                let lines: Rc<Vec<(usize, usize)>> = Rc::new(match cols {
                    Some(cols) => self
                        .shown_rows(diff)
                        .iter()
                        .enumerate()
                        .flat_map(|(i, row)| {
                            (0..diff_view::parts(row, cols)).map(move |part| (i, part))
                        })
                        .collect(),
                    None => (0..self.shown_rows(diff).len()).map(|i| (i, 0)).collect(),
                });
                let count = lines.len();
                if let Some(hit) = self.find_reveal() {
                    let rows = self.shown_rows(diff);
                    if let Some(side) = rows
                        .get(hit.row)
                        .and_then(|row| diff_view::pane_side(row, hit.pane))
                    {
                        let part = Self::wrapped_part(&side.text, hit.range.start, cols);
                        if let Some(at) = lines.iter().position(|&line| line == (hit.row, part)) {
                            self.diff_pane
                                .scroll
                                .scroll_to_item(spacers + at, ScrollStrategy::Center);
                        }
                        self.reveal_diff_sideways(&side.text, &hit.range, cols);
                    }
                }
                let list = vertical_only(uniform_list(
                    "diff",
                    spacers + count,
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        let theme = Theme::for_appearance(window.appearance());
                        let rows = this
                            .diff_pane
                            .diff
                            .as_ref()
                            .map_or(&[][..], |diff| diff_view::shown(diff, one));
                        range
                            .filter_map(|index| match index.checked_sub(spacers) {
                                None => Some(spacer()),
                                Some(index) => {
                                    let &(i, part) = lines.get(index)?;
                                    rows.get(i).map(|row| {
                                        let colors = this.diff_colors(None, &theme, cx);
                                        diff_view::row(
                                            row,
                                            &theme,
                                            colors.as_deref(),
                                            this.fit(cols, part),
                                            one,
                                            None,
                                            &this.found_in(0, i, &theme),
                                        )
                                        .into_any_element()
                                    })
                                }
                            })
                            .collect()
                    }),
                ))
                .track_scroll(self.diff_pane.scroll.clone())
                .size_full()
                .font_family(preferences::code_font())
                .font_weight(preferences::code_weight())
                .text_size(px(preferences::code_size()))
                .line_height(px(diff_view::row_height()));
                let scroll_y =
                    f32::from(-self.diff_pane.scroll.0.borrow().base_handle.offset().y).max(0.);
                // The pane takes its parent's height, as the all-files one does
                // in its column; otherwise the list has none and shows nothing.
                return div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .on_scroll_wheel(cx.listener(Self::scroll_diff_sideways))
                    .child(self.under_header(
                        list.into_any_element(),
                        scroll_y,
                        None,
                        theme,
                        window,
                        cx,
                    ))
                    .into_any_element();
            }
            Some(FileDiff {
                binary: Some(sizes),
                ..
            }) => {
                let (what, sizes, delta) = diff_view::binary_summary(*sizes);
                let hint = match delta {
                    Some((delta, _)) => format!("{what}: {sizes} · {delta}"),
                    None => format!("{what}: {sizes}"),
                };
                placeholder("Binary file", Some(hint), theme)
            }
            Some(_) => {
                let hint = "Difftastic found no differences to show in this file.";
                placeholder("No visible changes", Some(hint.into()), theme)
            }
            None if self.range.is_some() && self.files.is_empty() => {
                placeholder("No changes", None, theme)
            }
            None => placeholder("No file selected", None, theme),
        };
        self.with_header(shown, theme, window, cx)
    }
}

impl RepoView {
    fn toggle_attention_panel(&mut self, cx: &mut Context<Self>) {
        self.toggle_panel(SidePanel::Attention, cx);
    }

    /// Opens a side panel, or closes it when it is the open one.
    fn toggle_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        let was_open = self.side_panel.is_some();
        self.side_panel = match self.side_panel == Some(panel) {
            true => None,
            false => Some(panel),
        };
        // The graph keeps its right edge where it was: moved now, with the
        // panel, rather than a frame later, once its new width is drawn.
        let opened = self.side_panel.is_some() as i8 - was_open as i8;
        if opened != 0 && self.band.view_width.get() > 0. {
            let narrower = opened as f32 * (self.panel_sizes.sidebar + 8.);
            let offset = self.band.scroll.offset();
            let x = (offset.x - px(narrower)).min(px(0.));
            self.band.scroll.set_offset(point(x, offset.y));
            self.band.shifted.set(self.band.shifted.get() + narrower);
        }
        self.last_panel = panel;
        self.update_menus(cx);
        cx.notify();
    }

    /// Closes the open side panel, or opens the last one.
    fn toggle_side_panel(&mut self, cx: &mut Context<Self>) {
        let panel = self.side_panel.unwrap_or(self.last_panel);
        self.toggle_panel(panel, cx);
    }

    /// The open side panel.
    fn side_panel_view(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match self.side_panel {
            Some(SidePanel::Attention) => Some(self.attention_panel_view(theme, window, cx)),
            Some(SidePanel::Files) => Some(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(self.panel_sizes.sidebar))
                    .h_full()
                    .bg(theme.background)
                    .text_sm()
                    .map(|panel| match self.snapshot_mode {
                        true => panel.child(self.snapshot_list(theme, window, cx)),
                        false => panel.child(self.file_list(cx)),
                    })
                    .into_any_element(),
            ),
            Some(SidePanel::Plan) => Some(self.plan_panel_view(theme, cx)),
            None => None,
        }
    }

    /// The strip at the window's right edge, the same with a panel open or
    /// not: the arrow, the panels by name, then the diff view switches; the
    /// terminal's button at the foot, nearest the terminal.
    fn side_strip(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Each panel: a box like the mode groups below, of one button
        // holding its arrow and its name.
        let room = self.strip_room(window);
        let tab = |panel: SidePanel, label: &'static str| {
            let open = self.side_panel == Some(panel);
            strip_group(theme).child(
                strip_option(label, open, theme)
                    .gap(px(2.))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_panel(panel, cx)))
                    .child(side_chevron(!open, theme.secondary, 10.))
                    .child(vertical_label(label, theme.foreground, window)),
            )
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(px(STRIP_GAP))
            .pt(px(STRIP_GAP))
            .w(px(SIDEBAR_STRIP_WIDTH))
            .h_full()
            .border_l_1()
            .border_color(theme.separator)
            .bg(theme.graph_background)
            .relative()
            .child({
                // Its height decides how many modes it shows.
                let view = cx.entity().downgrade();
                canvas(
                    move |bounds, window, cx| {
                        // What shows of it: the window may cut it short when
                        // the panels beside it want more height than it has.
                        let visible = window.viewport_size().height - bounds.origin.y;
                        let height = f32::from(bounds.size.height.min(visible));
                        view.update(cx, |this, cx| {
                            if (this.strip_height.get() - height).abs() > 0.5 {
                                this.strip_height.set(height);
                                cx.notify();
                            }
                        })
                        .ok();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            .child(tab(SidePanel::Attention, "Attention"))
            .child(tab(SidePanel::Files, "Files"))
            .child(tab(SidePanel::Plan, "Rewrite"))
            .child(div().w(px(16.)).h(px(1.)).bg(theme.separator))
            .child(self.view_toggles(theme, window, cx))
            // The room left, with "…" in its middle once Push and Pull are
            // in it.
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .when(self.strip_more_centered(room), |middle| {
                        middle.children(self.strip_more(room, theme, window, cx))
                    }),
            )
            .when(self.repo_path.is_some(), |strip| {
                strip
                    .when(room.submodules, |strip| {
                        strip.child(self.submodule_group(theme, cx))
                    })
                    .when(room.sync, |strip| strip.child(self.sync_group(theme, cx)))
            })
            .child(
                strip_group(theme)
                    .mb(px(STRIP_GAP))
                    .relative()
                    .children(self.activity_card(overlays::Anchor::Terminal, theme, cx))
                    .child(
                        strip_option("Terminal", self.console_open(cx), theme)
                            .gap(px(2.))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_console(window, cx)),
                            )
                            .child(vertical_label("Terminal", theme.foreground, window))
                            // At the foot, towards the terminal: down closes
                            // it, up opens it.
                            .child(stroke_icon(
                                match self.console_open(cx) {
                                    true => "M3.5 6 L8 10.5 L12.5 6",
                                    false => "M3.5 10 L8 5.5 L12.5 10",
                                },
                                theme.secondary,
                                10.,
                            )),
                    ),
            )
            .into_any_element()
    }

    /// A column's right edge, with the same grip as the other borders,
    /// that resizes the column when dragged.
    fn column_handle(
        &self,
        id: &'static str,
        border: Border,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        side_border_handle(id, theme).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.dragging = Some(border);
                cx.stop_propagation();
            }),
        )
    }
}

/// The diff covering selected commits of a newest-first list: from the oldest
/// one's parent to the newest one; `None` when nothing is selected.
fn commit_range(commits: &[Commit], selected: &[usize]) -> Option<(Option<String>, Revision)> {
    let newest = commits.get(*selected.iter().min()?)?;
    let oldest = commits.get(*selected.iter().max()?)?;
    Some((oldest.parent.clone(), Revision::Commit(newest.id.clone())))
}

/// The height of a commit list row.
const LIST_ITEM_HEIGHT: f32 = 40.;

/// How many recent repositories a new tab offers.
const WELCOME_RECENT: usize = 8;

/// A diff's two ends: a base, `None` for the empty tree, and a tip.
type DiffRange = (Option<String>, Revision);

impl Render for RepoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An open prompt's caret blinks, from when it opened or was typed in.
        if (self.prompt.is_some() || self.plan_editing()) && self.blink_task.is_none() {
            self.blink(cx);
        }
        let theme = Theme::for_appearance(window.appearance());
        window.set_window_title(&self.title());
        self.save_view();
        self.request_summary(cx);
        self.sync_snapshot(cx);
        self.sync_log(cx);
        self.sync_wrap(window, cx);
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &OpenRepository, window, cx| {
                this.choose_repository(window, cx)
            }))
            .on_action(cx.listener(|this, _: &StructuralDiff, _, cx| {
                this.set_diff_mode(DiffMode::Structural, cx)
            }))
            .on_action(
                cx.listener(|this, _: &TextDiff, _, cx| this.set_diff_mode(DiffMode::Text, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleCombineCommits, _, cx| {
                    this.toggle_combine_commits(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &GoTo, window, cx| this.open_goto(false, window, cx)))
            .on_action(cx.listener(|this, _: &Prune, window, cx| this.open_prune(window, cx)))
            .on_action(cx.listener(|this, _: &Fetch, _, cx| this.fetch(false, cx)))
            .on_action(cx.listener(|this, _: &PruneRemotes, _, cx| this.prune_remote(None, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &UpdateSubmodules, _, cx| this.update_submodules(cx)))
            .on_action(
                cx.listener(|this, _: &FindNext, window, cx| this.find_step(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FindPrevious, window, cx| this.find_step(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ManageRemotes, _, cx| {
                if let Some(repo) = this.repo_path.clone() {
                    preferences::open_remotes(repo, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &UndoRewrite, _, cx| this.undo_last(cx)))
            .on_action(
                cx.listener(|this, _: &SaveGraphImage, window, cx| {
                    this.save_graph_image(window, cx)
                }),
            )
            // Stashes the changes of the worktree commands run in.
            .on_action(cx.listener(|this, _: &StashChanges, window, cx| {
                if let Some(path) = this.command_path() {
                    this.open_stash_picker(path, window, cx);
                }
            }))
            // A new branch at the HEAD of the worktree commands run in.
            .on_action(cx.listener(|this, _: &CreateBranch, window, _| {
                if let Some(commit) = this
                    .command_path()
                    .and_then(|path| wtf_core::resolve(&path, "HEAD"))
                {
                    let kind = PromptKind::NewBranch {
                        commit,
                        worktree: false,
                    };
                    this.show_prompt(kind, String::new(), window);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSnapshot, window, cx| {
                let on = !this.snapshot_mode;
                this.set_snapshot_mode(on, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenWorktreeWith, window, cx| {
                this.open_worktree_with(None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CommandPalette, window, cx| {
                    this.open_goto(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidePanel, _, cx| this.toggle_side_panel(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleConsole, window, cx| this.toggle_console(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleRefreshCommands, _, cx| {
                this.toggle_refresh_commands(cx)
            }))
            .on_action(cx.listener(|this, action: &SetTimeWindow, _, cx| {
                let days = action.days;
                this.change_attention(|attention| attention.window_days = days, cx)
            }))
            .on_action(cx.listener(|this, action: &ToggleAuthor, _, cx| {
                let name = action.name.clone();
                this.change_attention(
                    |attention| match attention.authors.iter().position(|a| *a == name) {
                        Some(at) => {
                            attention.authors.remove(at);
                        }
                        None => attention.authors.push(name),
                    },
                    cx,
                )
            }))
            .on_action(
                cx.listener(|this, _: &ToggleAttentionPanel, _, cx| {
                    this.toggle_attention_panel(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleRemotes, _, cx| {
                this.change_attention(|attention| attention.remotes = !attention.remotes, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleTags, _, cx| {
                this.change_attention(|attention| attention.tags = !attention.tags, cx)
            }))
            .on_action(cx.listener(|this, action: &SetWorktreeOrder, _, cx| {
                this.worktree_order = action.order;
                this.update_menus(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SetWorktreeNames, _, cx| {
                this.worktree_names = action.names;
                this.update_menus(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, action: &SetScope, _, cx| {
                let scope = action.scope;
                this.change_attention(|attention| attention.scope = scope, cx)
            }))
            .on_action(cx.listener(|this, _: &AllAuthors, _, cx| {
                this.change_attention(|attention| attention.authors.clear(), cx)
            }))
            .on_action(cx.listener(|this, action: &ToggleBranch, _, cx| {
                this.toggle_branch(&action.name, cx)
            }))
            .on_action(cx.listener(|this, _: &ResetBranches, _, cx| {
                this.change_attention(
                    |attention| {
                        attention.pinned.clear();
                        attention.hidden.clear();
                    },
                    cx,
                )
            }))
            // ⌘A, with nothing more particular in focus, picks every commit
            // of the selection again, as one picked in the list narrows it.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                // Esc closes an open menu.
                if keystroke.key == "escape"
                    && (this.context_menu.is_some()
                        || this.dropdown.is_some()
                        || this.sync_menu.is_some()
                        || this.submodule_menu)
                {
                    this.context_menu = None;
                    this.dropdown = None;
                    this.sync_menu = None;
                    this.submodule_menu = false;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                // Text fields keep ⌘A to themselves.
                let typing = [
                    &this.prompt_focus,
                    &this.goto_focus,
                    &this.attention_search_focus,
                    &this.prune.focus,
                    &this.reword_focus,
                ]
                .iter()
                .any(|focus| focus.is_focused(window));
                // ⌘C copies picked diff lines' code, while no text field has
                // the keys.
                let editing = typing
                    || this.commit_focus.is_focused(window)
                    || this.plan_focus.is_focused(window);
                if keystroke.key == "c"
                    && keystroke.modifiers.platform
                    && !keystroke.modifiers.shift
                    && !editing
                    && ((this.snapshot_mode && this.copy_snapshot_text(cx))
                        || this.copy_selected_text(cx)
                        || this.copy_picked_lines(cx))
                {
                    cx.stop_propagation();
                    return;
                }
                // Arrows move about the graph while nothing else has the keys;
                // ⌥← and ⌥→ through the selected node's commits.
                let modifiers = keystroke.modifiers;
                let alt = modifiers.alt && !modifiers.platform && !modifiers.control;
                let arrow = matches!(keystroke.key.as_str(), "left" | "right" | "up" | "down");
                // ↑ and ↓ go through the commit list while it has the keys,
                // and ⌥↑ ⌥↓ from the graph.
                let vertical = matches!(keystroke.key.as_str(), "up" | "down");
                if vertical
                    && this.context_menu.is_none()
                    && ((this.commit_list_focus.is_focused(window) && !modifiers.modified())
                        || (alt && !modifiers.shift && this.focus.is_focused(window)))
                {
                    this.step_list(keystroke.key == "down", cx);
                    cx.stop_propagation();
                    return;
                }
                // ← in the list gives the graph the keys back, on the
                // selected branch's last commit, as a click on its label.
                if keystroke.key == "left"
                    && !modifiers.modified()
                    && this.context_menu.is_none()
                    && this.commit_list_focus.is_focused(window)
                {
                    this.focus.focus(window);
                    if let Some(&node) = this.selected_nodes.last() {
                        match &this.graph.nodes[node].commits[..] {
                            [_, .., tip] => this.select_commit(node, tip.id.clone(), cx),
                            _ => this.click_node(node, false, cx),
                        }
                    }
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                // ↩ on a branch, a bar's last commit picked alone, checks it
                // out here, as a double click on its label does.
                if keystroke.key == "enter"
                    && !modifiers.modified()
                    && this.focus.is_focused(window)
                    && this.context_menu.is_none()
                    && let Some(target) = this.selected_branch()
                {
                    this.check_out_here(&target, cx);
                    cx.stop_propagation();
                    return;
                }
                if arrow && this.focus.is_focused(window) && this.context_menu.is_none() {
                    match (
                        modifiers.modified(),
                        alt && !modifiers.shift,
                        keystroke.key.as_str(),
                    ) {
                        (false, _, key) => drop(this.step_node(key, cx)),
                        (_, true, "left") => this.step_commit(false, cx),
                        (_, true, "right") => this.step_commit(true, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                // ⌘↩ commits from anywhere in the view, as from the message,
                // while a worktree is shown and no other field has the keys.
                if modifiers.platform
                    && keystroke.key == "enter"
                    && !typing
                    && this.context_menu.is_none()
                    && this.staging_worktree().is_some()
                {
                    this.commit(cx);
                    cx.stop_propagation();
                    return;
                }
                if keystroke.modifiers.platform && keystroke.key == "a" && !typing {
                    this.message_selection = None;
                    if !this.narrowed.is_empty() {
                        this.show_all_commits(cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(Self::drag_border))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            // A new tab: what to open, and nothing else.
            .when(self.repo_path.is_none(), |root| {
                root.child(self.welcome(&theme, cx))
                    .when(self.console_open(cx), |root| {
                        root.child(self.dock(&theme, cx))
                    })
            })
            // The review, the open sidebar and the strip at the right edge.
            // The terminal lies under the review and the sidebar, which both
            // make room for it.
            .when(self.repo_path.is_some(), |root| {
                let console = self.console_open(cx);
                root.child(
                    div()
                        .relative()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(self.graph_band(&theme, window, cx))
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            column(self.panel_sizes.commits)
                                                .child(self.commit_list(cx)),
                                        )
                                        .child(self.column_handle(
                                            "commits-border",
                                            Border::Commits,
                                            &theme,
                                            cx,
                                        ))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .min_w_0()
                                                .h_full()
                                                .child(
                                                    div()
                                                        .relative()
                                                        .flex_1()
                                                        .min_h_0()
                                                        .child(self.detail(&theme, window, cx))
                                                        .children(
                                                            self.find_bar(&theme, window, cx),
                                                        ),
                                                ),
                                        ),
                                )
                                .when(console, |view| {
                                    view.child(div().flex_none().h(px(self.panel_sizes.dock)))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .h_full()
                                .when(console, |side| side.pb(px(self.panel_sizes.dock)))
                                // The open sidebar's left edge resizes it.
                                .when(self.side_panel.is_some(), |side| {
                                    // The same grip as the graph's border, standing up.
                                    side.child(
                                        side_border_handle("sidebar-border", &theme).on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.dragging = Some(Border::Sidebar);
                                                cx.stop_propagation();
                                            }),
                                        ),
                                    )
                                })
                                .children(self.side_panel_view(&theme, window, cx)),
                        )
                        .child(self.side_strip(&theme, window, cx))
                        .when(console, |row| {
                            row.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .bottom_0()
                                    .right(px(SIDEBAR_STRIP_WIDTH))
                                    .occlude()
                                    .bg(theme.background)
                                    .child(self.dock(&theme, cx)),
                            )
                        }),
                )
            })
            .children(self.context_menu_view(&theme, window, cx))
            .children(self.toast_view(&theme, cx))
            .children(self.dropdown_view(&theme, cx))
            .children(self.prompt_view(&theme, window, cx))
            .children(self.force_removal_view(&theme, window, cx))
            .children(self.goto_view(&theme, window, cx))
            .children(self.stash_picker_view(&theme, window, cx))
            .children(self.prune_view(&theme, window, cx))
    }
}

/// What each repository had selected, by node keys: a line a repository,
/// its path then its keys, tab-separated.
const SELECTIONS: &str = "selections";

/// Among a saved selection's keys, the worktree worked in and the commit
/// picked, after these.
const SAVED_WORKTREE: &str = "@worktree=";
const SAVED_PICK: &str = "@pick=";

/// The kept folds of each repository, as lines of the repository, then
/// `-path` for a file folded and `+path` for one opened among many.
const FOLDS: &str = "folds";

/// A repository's files folded, and those opened among many, as saved.
fn saved_folds(repo: &str) -> (HashSet<String>, HashSet<String>) {
    let (mut folded, mut unfolded) = (HashSet::new(), HashSet::new());
    for field in recent::repo_fields(FOLDS, repo) {
        if let Some(path) = field.strip_prefix('-') {
            folded.insert(path.to_string());
        } else if let Some(path) = field.strip_prefix('+') {
            unfolded.insert(path.to_string());
        }
    }
    (folded, unfolded)
}

/// Saves a repository's folds, the most recent first, for some
/// repositories; folds that cannot be saved only open again.
fn save_folds(repo: &str, folded: &HashSet<String>, unfolded: &HashSet<String>) {
    let mut fields: Vec<String> = folded
        .iter()
        .map(|path| format!("-{path}"))
        .chain(unfolded.iter().map(|path| format!("+{path}")))
        .collect();
    fields.sort();
    recent::save_repo_fields(FOLDS, repo, &fields);
}

/// The folders of a snapshot's files, each with whether a file in it changed.
fn snapshot_folders(entries: &[ChangedFile]) -> HashMap<String, bool> {
    let mut folders: HashMap<String, bool> = HashMap::new();
    for entry in entries {
        let path = entry.path();
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash + 1;
            let changed = folders.entry(path[..at].to_string()).or_default();
            *changed |= !entry.status.is_empty();
        }
    }
    folders
}

/// Space between the side strip's boxes, and above the first.
const STRIP_GAP: f32 = 6.;

impl RepoView {
    /// Switches between the changes and the snapshot; a snapshot opens on
    /// the file in view, or the first changed one.
    fn set_snapshot_mode(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A snapshot shows one file at a time, picked in the files panel.
        if on && self.side_panel != Some(SidePanel::Files) {
            self.side_panel = Some(SidePanel::Files);
            self.update_menus(cx);
        }
        self.snapshot_mode = on;
        if on && self.snapshot.path.is_none() {
            let first = self
                .selected_file
                .and_then(|i| self.files.get(i))
                .or_else(|| self.files.first())
                .map(|file| file.path().to_string());
            if let Some(path) = first {
                self.open_snapshot_file(path);
            }
        }
        if !on {
            self.focus.focus(window);
        }
        self.update_menus(cx);
        cx.notify();
    }

    /// The state a snapshot shows: after the commits picked in the list,
    /// else after the selection, or a worktree's files on disk.
    fn snapshot_revision(&self) -> Option<Revision> {
        // A commit stepped to is shown at once, before the list narrows.
        if let Some(id) = &self.pending_commit {
            return Some(Revision::Commit(id.clone()));
        }
        commit_range(&self.commits, &self.narrowed)
            .or_else(|| self.range.clone())
            .map(|(_, tip)| tip)
    }

    /// Lists the snapshot's files and reads the open one, when the state
    /// or the file changed, or a worktree's files did. What was read last
    /// stays in view meanwhile.
    fn sync_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot_mode {
            return;
        }
        let (Some(repo), Some(revision)) = (self.repo_path.clone(), self.snapshot_revision())
        else {
            return;
        };
        let stale = std::mem::take(&mut self.snapshot.stale);
        self.sync_search(cx);
        let listed = self.snapshot.revision.as_ref() == Some(&revision) && !stale;
        if !listed && self.snapshot.loading.as_ref() != Some(&revision) {
            self.snapshot.loading = Some(revision.clone());
            let (repo, wanted, listing) = (repo.clone(), revision.clone(), revision.clone());
            let load = cx.background_executor().spawn(async move {
                let files = wtf_core::snapshot_files(&repo, &wanted);
                (files, wtf_core::snapshot_submodules(&repo, &wanted))
            });
            self.snapshot_tasks.files = Some(cx.spawn(async move |this, cx| {
                let (files, submodules) = load.await;
                this.update(cx, |this, cx| {
                    if this.snapshot.loading.as_ref() == Some(&listing) {
                        this.snapshot.loading = None;
                        this.snapshot.files = files.unwrap_or_default();
                        this.snapshot.submodules = submodules.into_iter().collect();
                        this.snapshot.revision = Some(listing);
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
        let Some(path) = self.snapshot.path.clone() else {
            return;
        };
        // A commit stepped to beyond the graph is selected once it is in.
        if let Some(id) = self.snapshot.pending.clone()
            && let Some(node) = self.node_of_commit(&id)
        {
            self.snapshot.pending = None;
            self.select_commit(node, id, cx);
        }
        self.sync_history(&repo, &revision, &path, cx);
        let wanted = (revision.clone(), path.clone());
        let read = self
            .snapshot
            .text
            .as_ref()
            .is_some_and(|(r, p, _)| (r, p) == (&wanted.0, &wanted.1))
            && !stale;
        if read || self.snapshot.text_loading.as_ref() == Some(&wanted) {
            return;
        }
        self.snapshot.text_loading = Some(wanted.clone());
        let load = cx
            .background_executor()
            .spawn(async move { wtf_core::snapshot_file(&repo, &revision, &path) });
        self.snapshot_tasks.text = Some(cx.spawn(async move |this, cx| {
            let text = load.await.map_err(message);
            this.update(cx, |this, cx| {
                if this.snapshot.text_loading.as_ref() == Some(&wanted) {
                    this.snapshot.text_loading = None;
                    let (revision, path) = wanted;
                    this.keep_reading_position(&path, &text);
                    let found = this
                        .snapshot
                        .found_line
                        .as_ref()
                        .is_some_and(|(p, _)| *p == path);
                    this.snapshot.text = Some((revision, path, text));
                    this.snapshot.lines.replace(None);
                    if found {
                        this.scroll_to_found();
                    }
                    this.snapshot.colors.replace(None);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Whether the snapshot's text of `path` is of the state now selected.
    fn snapshot_text_is_current(&self, path: &str) -> bool {
        let revision = self.snapshot_revision();
        self.snapshot
            .text
            .as_ref()
            .is_some_and(|(r, p, _)| p == path && Some(r) == revision.as_ref())
    }

    /// The lines of `path`, as it is after the selection, that the selection
    /// added or changed: from the diff the review loaded for it.
    fn changed_lines(&self, path: &str) -> HashSet<u32> {
        let index = self.files.iter().position(|file| file.path() == path);
        let diff = match index {
            Some(i) if self.selected_file == Some(i) && self.diff_pane.diff.is_some() => {
                self.diff_pane.diff.as_ref()
            }
            Some(i) => self.stack.diffs.get(i).and_then(|diff| diff.as_ref().ok()),
            None => None,
        };
        diff.into_iter()
            .flat_map(|diff| &diff.rows)
            .filter(|row| diff_view::is_change(row))
            .filter_map(|row| row.right.as_ref().map(|side| side.line_number))
            .collect()
    }

    /// Reads which commits changed the open file along the selected line,
    /// when the file, the line or the state changed.
    fn sync_history(
        &mut self,
        repo: &str,
        revision: &Revision,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let (dir, at) = match revision {
            Revision::Commit(id) => (repo.to_string(), id.clone()),
            Revision::Worktree(worktree) => (worktree.clone(), "HEAD".to_string()),
        };
        // Stepping through the file's own history keeps the line it was read
        // along, so its count holds; selecting elsewhere reads it anew.
        let kept_tip = self
            .snapshot
            .history
            .as_ref()
            .filter(|(key, history, _)| key.dir == dir && key.file == path && history.contains(&at))
            .map(|(key, _, _)| key.tip.clone());
        let tip = kept_tip
            .or_else(|| self.line_tip())
            .unwrap_or_else(|| at.clone());
        let key = HistoryKey {
            dir,
            tip,
            at,
            file: path.to_string(),
        };
        let read = self
            .snapshot
            .history
            .as_ref()
            .is_some_and(|(k, _, _)| *k == key);
        if read || self.snapshot.history_loading.as_ref() == Some(&key) {
            return;
        }
        self.snapshot.history_loading = Some(key.clone());
        let wanted = key.clone();
        let load = cx.background_executor().spawn(async move {
            wtf_core::file_history(&wanted.dir, &wanted.tip, &wanted.at, &wanted.file)
        });
        self.snapshot_tasks.history = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                if this.snapshot.history_loading.as_ref() == Some(&key) {
                    this.snapshot.history_loading = None;
                    let (history, at) = result.unwrap_or_default();
                    this.snapshot.history = Some((key, history, at));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The newest commit of the selected node's line: its lane followed to
    /// its end, so later changes to the file can be stepped to.
    fn line_tip(&self) -> Option<String> {
        let (mut at, node) = self.single_node()?;
        if node.kind == wtf_core::NodeKind::Uncommitted {
            return None;
        }
        while let Some(next) = self.graph.nodes.iter().position(|child| {
            child.kind != wtf_core::NodeKind::Uncommitted
                && child.lane == node.lane
                && child.parents.first() == Some(&at)
        }) {
            at = next;
        }
        Some(self.graph.nodes[at].commits.last()?.id.clone())
    }

    /// The graph node holding a commit.
    fn node_of_commit(&self, id: &str) -> Option<usize> {
        self.graph.nodes.iter().position(|node| {
            node.kind != wtf_core::NodeKind::Uncommitted
                && node.commits.iter().any(|commit| commit.id == id)
        })
    }

    /// The commits the open file changed in before and after the shown
    /// state, and which change of how many it stands at.
    fn file_steps(&self) -> Option<(Option<String>, Option<String>, usize, usize)> {
        let (_, history, at) = self.snapshot.history.as_ref()?;
        // Before the file's first change: the way on is to where it is added.
        let Some(at) = *at else {
            return Some((None, history.last().cloned(), 0, history.len()));
        };
        let current = match self.snapshot_revision()? {
            Revision::Commit(id) => Some(id),
            Revision::Worktree(_) => None,
        };
        let on_change = current.as_deref() == history.get(at).map(String::as_str);
        let older = match on_change {
            true => history.get(at + 1),
            false => history.get(at),
        };
        let newer = match current {
            Some(_) => at.checked_sub(1).and_then(|newer| history.get(newer)),
            None => None,
        };
        Some((
            older.cloned(),
            newer.cloned(),
            history.len() - at,
            history.len(),
        ))
    }

    /// Steps to the commit the open file changed in before or after this
    /// state: selects it, so the graph and the commit list follow.
    fn step_file(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some((before, after, _, _)) = self.file_steps() else {
            return;
        };
        let Some(id) = (if older { before } else { after }) else {
            return;
        };
        match self.node_of_commit(&id) {
            Some(node) => self.select_commit(node, id, cx),
            // Not in the graph, as on an old merged branch it leaves out:
            // shown on its own, as the graph cannot select it.
            None => self.show_commit_off_graph(id, cx),
        }
        cx.notify();
    }

    /// Shows a commit the graph has no node for: its changes from its first
    /// parent, its own commit listed alone.
    fn show_commit_off_graph(&mut self, id: String, cx: &mut Context<Self>) {
        self.set_selection(Vec::new(), cx);
        self.range = Some((Some(format!("{id}^")), Revision::Commit(id)));
        self.outside_graph = true;
        self.load_commits(cx);
        self.load_files(None, cx);
        cx.notify();
    }

    /// The bar over a snapshot's file: its path, and buttons to the commits
    /// it changed in before and after.
    fn file_steps_bar(&self, path: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let steps = self.file_steps();
        let (older, newer) = steps
            .as_ref()
            .map_or((false, false), |(o, n, _, _)| (o.is_some(), n.is_some()));
        let menu = this_path_menu(path.to_string(), cx);
        let switch = previews::previewable(path)
            .then(|| self.preview_switch("snapshot-preview", path, theme, cx));
        let button = |id: &'static str, label: &'static str, on: bool, older: bool| {
            crate::button::button(id, crate::button::Kind::Normal, theme)
                .px(px(8.))
                .when(!on, |button| {
                    button
                        .text_color(theme.secondary)
                        .opacity(0.5)
                        .cursor_default()
                })
                .when(on, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| this.step_file(older, cx)))
                })
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme.separator)
            .text_sm()
            .child(
                div()
                    .id("file-steps-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .on_mouse_down(MouseButton::Right, menu)
                    .child(path.to_string()),
            )
            .children(switch)
            .children(steps.as_ref().map(|(_, _, at, of)| {
                div().text_xs().text_color(theme.secondary).child(match at {
                    0 => "not added yet".to_string(),
                    at => format!("change {at} of {of}"),
                })
            }))
            .child(button("file-older", "◀ Older change", older, true))
            .child(button("file-newer", "Newer change ▶", newer, false))
            .into_any_element()
    }

    /// Before another version of the open file replaces the one shown, moves
    /// the view so the line at its top stays there: carried through what
    /// changed between them, so the reader keeps their place.
    fn keep_reading_position(&self, path: &str, text: &Result<String, String>) {
        let (Some((_, shown, Ok(old))), Ok(new)) = (&self.snapshot.text, text) else {
            return;
        };
        if shown != path || old == new {
            return;
        }
        let offset = self.snapshot_scroll.0.borrow().base_handle.offset();
        let row = diff_view::row_height();
        let scrolled = f32::from(-offset.y).max(0.);
        let top = (scrolled / row) as usize;
        let within = scrolled - top as f32 * row;
        // Rows are lines, or parts of them where lines wrap.
        let line = self
            .snapshot_rows
            .borrow()
            .get(top)
            .map_or(top, |row| row.line);
        let carried = wtf_core::carry_line(old, new, line);
        self.snapshot_goto.set(Some((carried, Some(within))));
    }

    /// Opens a file in the snapshot, with the folders on the way to it.
    fn open_snapshot_file(&mut self, path: String) {
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            at += slash + 1;
            self.snapshot.open_folders.insert(path[..at].to_string());
        }
        self.snapshot.path = Some(path);
    }

    /// The selection's changes by path: how each file changed.
    fn changed_paths(&self) -> HashMap<String, String> {
        if self.files_task.is_some() {
            return self.snapshot.marks.borrow().clone();
        }
        let marks: HashMap<String, String> = self
            .files
            .iter()
            .map(|file| (file.path().to_string(), file.status.clone()))
            .collect();
        self.snapshot.marks.replace(marks.clone());
        marks
    }

    /// The snapshot's files as the tree lists them, with how the
    /// selection changed them; files it deleted are listed too.
    fn snapshot_entries(&self) -> Vec<ChangedFile> {
        let changed = self.changed_paths();
        let deleted = changed
            .iter()
            .filter(|(_, status)| status.as_str() == "D")
            .map(|(path, _)| path.clone());
        // The open file stays listed, there or not, so it is never lost.
        let open = self.snapshot.path.clone();
        let mut paths: Vec<String> = self
            .snapshot
            .files
            .iter()
            .cloned()
            .chain(deleted)
            .chain(open)
            .collect();
        paths.sort();
        paths.dedup();
        paths
            .into_iter()
            .filter(|path| {
                let open = self.snapshot.path.as_ref() == Some(path);
                open || !self.snapshot.only_changed || changed.contains_key(path)
            })
            .map(|path| ChangedFile {
                status: changed.get(&path).cloned().unwrap_or_default(),
                old_path: None,
                new_path: Some(path),
                old_id: String::new(),
                new_id: String::new(),
                worktree: None,
                submodule: false,
            })
            .collect()
    }

    /// Folders of the snapshot tree that are closed: those without changes,
    /// unless opened, and those with changes the user closed.
    /// `folders` are the tree's, from [`snapshot_folders`]: worked out once
    /// per drawing, as they take a walk over every file.
    fn snapshot_closed(&self, folders: &HashMap<String, bool>) -> HashSet<String> {
        // Folders open and close by hand only, so stepping through versions
        // leaves the tree as it is: closed at first, but for the way to the
        // open file. A click turns one from how it starts.
        folders
            .keys()
            .filter(|folder| !self.snapshot.open_folders.contains(*folder))
            .cloned()
            .collect()
    }

    /// The Snapshot's tree as it is drawn now: it takes a walk over every
    /// file of the repository, so it is made once a frame.
    fn snapshot_tree(&self) -> SnapshotTree {
        let entries = self.snapshot_entries();
        let folders = snapshot_folders(&entries);
        let closed = self.snapshot_closed(&folders);
        let rows = file_tree(&entries, None, &closed);
        SnapshotTree {
            entries,
            folders,
            closed,
            rows,
        }
    }

    /// Whether the snapshot lists `path`; its files are sorted.
    fn snapshot_has(&self, path: &str) -> bool {
        self.snapshot
            .files
            .binary_search_by(|file| file.as_str().cmp(path))
            .is_ok()
    }

    /// The Files panel in Snapshot mode: a search, and the whole tree with
    /// the selection's changes marked, or what the search found.
    fn snapshot_list(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.snapshot_search_focus.is_focused(window);
        let only = self.snapshot.only_changed;
        // While a search lists what it found, the tree is not drawn.
        let searching = !self.snapshot.search.text().trim().is_empty();
        let tree = Rc::new(match searching {
            true => SnapshotTree::default(),
            false => self.snapshot_tree(),
        });
        let list = uniform_list(
            "snapshot-files",
            tree.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                let theme = Theme::for_appearance(window.appearance());
                let SnapshotTree {
                    entries,
                    folders,
                    closed,
                    rows,
                } = &*tree;
                range
                    .filter_map(|k| rows.get(k).map(|row| (k, row)))
                    .map(|(k, row)| {
                        let item = div()
                            .id(("snapshot-row", k))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w_full()
                            .h(px(FILE_ROW_HEIGHT))
                            .pr(px(8.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_pointer()
                            .hover(|item| item.bg(theme.selection.opacity(0.5)));
                        let indent = |depth: usize| px(8. + depth as f32 * 14.);
                        match row {
                            TreeRow::Dir { key, label, depth } => {
                                let closed = closed.contains(key);
                                // Something changed inside: a mark, the
                                // folder stays as it is.
                                let changed = folders.get(key).copied().unwrap_or(false);
                                let key = key.clone();
                                item.pl(indent(*depth))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        this_path_menu(key.clone(), cx),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.snapshot.open_folders.remove(&key) {
                                            this.snapshot.open_folders.insert(key.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(panel_chevron(!closed, &theme))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme.secondary)
                                            .child(label.clone()),
                                    )
                                    .when(changed, |item| {
                                        item.child(
                                            div()
                                                .flex_none()
                                                .size(px(6.))
                                                .rounded(px(3.))
                                                .bg(theme.accent),
                                        )
                                    })
                            }
                            TreeRow::File { index, name, depth } => {
                                let file = &entries[*index];
                                let path = file.path().to_string();
                                let open = this.snapshot.path.as_deref() == Some(path.as_str());
                                let deleted = file.status == "D";
                                let missing = this.snapshot.revision.is_some()
                                    && !deleted
                                    && !this.snapshot_has(&path);
                                let submodule = this.snapshot.submodules.contains(&path);
                                let open_path = path.clone();
                                item.pl(indent(*depth))
                                    .when(open, |item| item.bg(theme.selection))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        this_path_menu(path.clone(), cx),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_snapshot_file(path.clone());
                                        this.snapshot_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                        // Its changes load too, for its tints.
                                        let index =
                                            this.files.iter().position(|file| file.path() == path);
                                        if index.is_some() && this.selected_file != index {
                                            this.select_file(index, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .w(px(10.))
                                            .font_family(preferences::code_font())
                                            .font_weight(preferences::code_weight())
                                            .text_xs()
                                            .text_color(theme.accent)
                                            .child(match submodule {
                                                true => "⊞".to_string(),
                                                false => file.status.clone(),
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .when(file.status.is_empty(), |name| {
                                                name.text_color(theme.secondary)
                                            })
                                            .when(deleted, |name| name.line_through())
                                            .when(missing, |name| {
                                                name.italic().text_color(theme.secondary)
                                            })
                                            .child(name.clone()),
                                    )
                                    // A submodule opens as a tab of its own.
                                    .when(submodule, |item| {
                                        item.child(div().flex_1()).child(
                                            div()
                                                .id(("snapshot-open-sub", k))
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.accent)
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.open_submodule(&open_path, cx)
                                                }))
                                                .child("Open"),
                                        )
                                    })
                            }
                            TreeRow::Section(..) => item,
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .py(px(4.));
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .p(px(6.))
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .id("snapshot-search")
                            .track_focus(&self.snapshot_search_focus)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                let keystroke = &event.keystroke;
                                match keystroke.key.as_str() {
                                    "escape" if this.snapshot.search.text().is_empty() => {
                                        this.focus.focus(window);
                                    }
                                    "escape" => this.snapshot.search.edit.set_text(""),
                                    "enter" => {}
                                    _ if this.snapshot.search.key(keystroke, cx) => {}
                                    _ => return,
                                }
                                this.snapshot.found_line = None;
                                this.sync_search(cx);
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.snapshot_search_focus.focus(window);
                                cx.notify();
                            }))
                            .flex_1()
                            .min_w_0()
                            .h(px(24.))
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
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(self.snapshot.search.render(
                                "snapshot-search-text",
                                "Search",
                                focused,
                                true,
                                Vec::new(),
                                &self.snapshot_search_focus,
                                theme,
                                |this: &mut Self| Some(&mut this.snapshot.search),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .id("snapshot-only-changed")
                            .flex_none()
                            .px(px(6.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.separator)
                            .text_xs()
                            .cursor_pointer()
                            .when(only, |toggle| toggle.bg(theme.selection))
                            .hover(|toggle| toggle.bg(theme.selection))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.snapshot.only_changed = !this.snapshot.only_changed;
                                cx.notify();
                            }))
                            .child("Changed"),
                    ),
            )
            .child(match searching {
                false => list.into_any_element(),
                true => self.search_list(cx),
            })
            .into_any_element()
    }

    /// The open file, whole, as it is in the snapshot; while another state
    /// is read, the last one read stays.
    fn snapshot_view(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(revision) = self.snapshot_revision() else {
            return placeholder("Nothing selected", None, theme);
        };
        let Some(path) = self.snapshot.path.clone() else {
            let hint = "Pick a file in the Files panel (⌘R).";
            return placeholder("No file open", Some(hint.into()), theme);
        };
        let text = match &self.snapshot.text {
            Some((_, shown, text)) if *shown == path => text,
            _ => return placeholder("Loading…", None, theme),
        };
        let listed = self.snapshot.revision.as_ref() == Some(&revision);
        let missing = listed && !self.snapshot_has(&path);
        let text = match (text, missing) {
            // The file stays open where it is missing: it is added later, or
            // was deleted by here.
            (_, true) => {
                let not_yet = self
                    .snapshot
                    .history
                    .as_ref()
                    .is_some_and(|(_, history, at)| at.is_none() && !history.is_empty());
                let (title, hint) = match not_yet {
                    true => (
                        "Doesn't exist yet",
                        format!("{path} is added in a later commit: Newer change ▶ goes there."),
                    ),
                    false => (
                        "Deleted",
                        format!("{path} was deleted before this version."),
                    ),
                };
                return placeholder(title, Some(hint), theme);
            }
            (Err(error), _) => return placeholder(&path, Some(error.clone()), theme),
            (Ok(text), _) => text,
        };
        // A line too long to draw, as a minified file's, is cut.
        let lines = self
            .snapshot
            .lines
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(
                    text.lines()
                        .map(|line| wtf_core::cap_line(line).into_owned())
                        .collect(),
                )
            })
            .clone();
        let dark = theme.background.l < 0.5;
        let colors = {
            let cached = self.snapshot.colors.borrow().clone();
            match cached {
                Some((made_dark, colors)) if made_dark == dark => colors,
                _ => {
                    let diff = FileDiff::new(
                        String::new(),
                        lines
                            .iter()
                            .enumerate()
                            .map(|(i, line)| wtf_core::DiffRow {
                                left: None,
                                right: Some(wtf_core::DiffSide {
                                    line_number: i as u32 + 1,
                                    text: line.clone(),
                                    changes: Vec::new(),
                                }),
                            })
                            .collect(),
                    );
                    let colors = Rc::new(syntax::colors(&path, &diff, dark));
                    self.snapshot.colors.replace(Some((dark, colors.clone())));
                    colors
                }
            }
        };
        let foreground = theme.foreground;
        let secondary = theme.secondary;
        let inserted = theme.inserted;
        // A line a search found and opened shows marked.
        let marked = self
            .snapshot
            .found_line
            .as_ref()
            .filter(|(found, _)| *found == path)
            .map(|(_, line)| *line);
        let selection = theme.selection;
        // Lines the selection added or changed, from its diff of the file,
        // when the state shown is the selection's own.
        let fresh = self.snapshot_text_is_current(&path)
            && self.files_task.is_none()
            && !self.stack.loading
            && !self.diff_pane.loading;
        let kept = self.snapshot.tints.borrow().clone();
        let changed: Rc<HashSet<u32>> = match (fresh, kept) {
            (true, _) => {
                let lines = Rc::new(self.changed_lines(&path));
                self.snapshot
                    .tints
                    .replace(Some((path.clone(), lines.clone())));
                lines
            }
            (false, Some((shown, lines))) if shown == path => lines,
            (false, _) => Rc::new(HashSet::new()),
        };
        let selected = self
            .snapshot_selection
            .as_ref()
            .filter(|(shown, _, _)| *shown == path)
            .map(|&(_, anchor, head)| (anchor.min(head), anchor.max(head)));
        // Long lines wrap at the view's edge, or run on and scroll sideways.
        let wraps = match self.diff_pane.wrap {
            WrapMode::Wrap => true,
            WrapMode::NoWrap => false,
            WrapMode::Auto => self.wrap_rule.takes(&path, 0),
        };
        let width = f32::from(
            self.snapshot_scroll
                .0
                .borrow()
                .base_handle
                .bounds()
                .size
                .width,
        );
        let char_width = stack::code_char_width(window).max(1.);
        let room = (width - diff_view::gutter_width()).max(0.);
        // JSON, previewed: a tree to fold.
        if self.shows_preview(&path) && crate::json_view::is_json(&path) {
            let root = crate::json_view::file_tree(text);
            let tree = format!("snapshot:{path}");
            return div()
                .id("snapshot-json")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .child(
                    div()
                        .px(px(16.))
                        .py(px(8.))
                        .child(self.json_page(&tree, &root, false, theme, cx)),
                )
                .into_any_element();
        }
        // Markdown, previewed: as it reads, the blocks changed marked.
        if self.shows_preview(&path) && crate::markdown::is_markdown(&path) {
            let blocks = crate::markdown::file_doc(text, &|n| changed.contains(&n));
            return div()
                .id("snapshot-preview")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .child(
                    div()
                        .max_w(px(PREVIEW_WIDTH))
                        .px(px(32.))
                        .py(px(24.))
                        .child(crate::markdown::render(&blocks, theme)),
                )
                .into_any_element();
        }
        let cols = (wraps && room > 0.).then(|| ((room / char_width).floor() as usize).max(1));
        let rows: Rc<Vec<SnapshotRow>> = Rc::new(snapshot_rows(&lines, cols));
        self.snapshot_rows.replace(rows.clone());
        let widest = match cols {
            Some(_) => 0,
            None => lines
                .iter()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0),
        };
        let max_x = (widest as f32 * char_width - room + 8.).max(0.);
        self.snapshot_max_x.set(max_x);
        if let Some(hit) = self.find_reveal() {
            self.snapshot_goto.set(Some((hit.row, None)));
            if let (None, Some(text)) = (cols, lines.get(hit.row)) {
                let x = self.snapshot_x.get();
                let x = Self::reveal_sideways(text, &hit.range, x, room, char_width, max_x);
                self.snapshot_x.set(x);
            }
        }
        let hits = self.find_hits();
        let current = self.find.current();
        let (found, found_current) = (theme.found, theme.found_current);
        let x = self.snapshot_x.get().min(max_x);
        self.snapshot_x.set(x);
        if let Some((line, within)) = self.snapshot_goto.take() {
            let at = rows.partition_point(|row| row.line < line);
            match within {
                Some(within) => {
                    let handle = &self.snapshot_scroll.0.borrow().base_handle;
                    let offset = handle.offset();
                    let y = at as f32 * diff_view::row_height() + within;
                    handle.set_offset(point(offset.x, px(-y)));
                }
                None => self
                    .snapshot_scroll
                    .scroll_to_item(at, ScrollStrategy::Center),
            }
        }
        uniform_list(
            "snapshot-text",
            rows.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|k| {
                        let SnapshotRow {
                            line: i,
                            start,
                            end,
                        } = rows[k];
                        let whole = &lines[i];
                        let line = &whole[start..end];
                        let spans = colors.right.get(&(i as u32 + 1));
                        let highlights: Vec<_> = spans
                            .into_iter()
                            .flatten()
                            .filter(|(range, _)| {
                                range.end <= whole.len()
                                    && whole.is_char_boundary(range.start)
                                    && whole.is_char_boundary(range.end)
                                    && range.end > start
                                    && range.start < end
                            })
                            .map(|(range, color)| {
                                (
                                    range.start.max(start) - start..range.end.min(end) - start,
                                    HighlightStyle {
                                        color: Some(*color),
                                        ..Default::default()
                                    },
                                )
                            })
                            .collect();
                        let picked = selected.and_then(|(from, to)| {
                            (from.row..=to.row).contains(&i).then(|| {
                                let a = if i == from.row { from.byte } else { 0 };
                                let b = if i == to.row { to.byte } else { whole.len() };
                                a.clamp(start, end) - start..b.clamp(start, end) - start
                            })
                        });
                        let from = hits.partition_point(|hit| hit.row < i);
                        let marks: Vec<_> = hits[from..]
                            .iter()
                            .enumerate()
                            .take_while(|(_, hit)| hit.row == i)
                            .filter_map(|(k, hit)| {
                                let a = hit.range.start.clamp(start, end);
                                let b = hit.range.end.clamp(start, end);
                                let color = match from + k == current {
                                    true => found_current,
                                    false => found,
                                };
                                (a < b).then(|| (a - start..b - start, color))
                            })
                            .collect();
                        let highlights = diff_view::with_selection(
                            diff_view::with_marks(
                                diff_view::covering(highlights, line.len()),
                                marks,
                            ),
                            picked,
                            selection,
                        );
                        div()
                            .id(("snapshot-line", k))
                            .flex()
                            .w_full()
                            .h(px(diff_view::row_height()))
                            .cursor(gpui::CursorStyle::IBeam)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    this.press_snapshot(k, event, window, cx)
                                }),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, event: &gpui::MouseMoveEvent, window, cx| {
                                    this.drag_snapshot(k, event, window, cx)
                                },
                            ))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .when(changed.contains(&(i as u32 + 1)), |row| row.bg(inserted))
                            .when(marked == Some(i as u32 + 1), |row| row.bg(selection))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(diff_view::gutter_width()))
                                    .pr(px(8.))
                                    .text_right()
                                    .text_color(secondary)
                                    .when(start == 0, |gutter| gutter.child((i + 1).to_string())),
                            )
                            .child(div().flex_1().min_w_0().overflow_hidden().child(
                                div().ml(px(-x)).text_color(foreground).child(
                                    StyledText::new(line.to_string()).with_highlights(highlights),
                                ),
                            ))
                    })
                    .collect()
            }),
        )
        .track_scroll(self.snapshot_scroll.clone())
        .size_full()
        .on_scroll_wheel(cx.listener(Self::scroll_snapshot_sideways))
        .font_family(preferences::code_font())
        .font_weight(preferences::code_weight())
        .text_size(px(preferences::code_size()))
        .line_height(px(diff_view::row_height()))
        .into_any_element()
    }
}

/// A saved panel naming a file shown as it reads, before its path.
const PREVIEW_PANEL: &str = "preview=";

/// How wide a Markdown preview reads at most, as GitHub's page.
pub(super) const PREVIEW_WIDTH: f32 = 980.;

/// A row of the Snapshot file: line `line`'s bytes `start..end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SnapshotRow {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

/// The rows `lines` show in: one a line, or wrapped at `cols` characters,
/// as many as each needs.
fn snapshot_rows(lines: &[String], cols: Option<usize>) -> Vec<SnapshotRow> {
    let mut rows = Vec::with_capacity(lines.len());
    for (line, text) in lines.iter().enumerate() {
        let Some(cols) = cols.filter(|&cols| text.len() > cols) else {
            rows.push(SnapshotRow {
                line,
                start: 0,
                end: text.len(),
            });
            continue;
        };
        let bytes: Vec<usize> = text
            .char_indices()
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        let starts = diff_view::wrap_starts(text, cols);
        for (k, &from) in starts.iter().enumerate() {
            let to = starts.get(k + 1).map_or(text.len(), |&to| bytes[to]);
            rows.push(SnapshotRow {
                line,
                start: bytes[from],
                end: to,
            });
        }
    }
    rows
}

/// Right-click on a changed file, in the diff or the file tree: its menu.
fn this_file_menu(
    index: usize,
    cx: &mut Context<RepoView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
        if let Some(target) = this.file_target(index) {
            this.open_context_menu(target, event.position, cx);
        }
        cx.stop_propagation();
    })
}

/// Right-click on a file or folder by its path, in the Snapshot tree, its
/// search, or over its file: its menu.
fn this_path_menu(
    path: String,
    cx: &mut Context<RepoView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
        if let Some(target) = this.path_target(&path) {
            this.open_context_menu(target, event.position, cx);
        }
        cx.stop_propagation();
    })
}

/// What a submodule job is called while it runs, and once done.
pub(super) fn submodule_words(job: &SubmoduleJob) -> (String, String) {
    let folder = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    match job {
        SubmoduleJob::Update(None) => ("Updating submodules".into(), "Updated submodules".into()),
        SubmoduleJob::Update(Some(path)) => (
            format!("Updating {}", folder(path)),
            format!("Updated {}", folder(path)),
        ),
        SubmoduleJob::Tips => (
            "Moving submodules to their tips".into(),
            "Moved submodules to their tips, staged".into(),
        ),
        SubmoduleJob::Sync => (
            "Syncing submodule URLs".into(),
            "Synced submodule URLs".into(),
        ),
        SubmoduleJob::Fetch(path) => (
            format!("Fetching {}", folder(path)),
            format!("Fetched and updated {}", folder(path)),
        ),
        SubmoduleJob::Record(path) => (
            format!("Recording {}", folder(path)),
            format!("Staged {}", folder(path)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use wtf_core::{DiffRow, DiffSide, TextRange};

    use super::stack::stack_items;
    use super::*;

    #[test]
    fn status_checks_spread_out_while_nothing_changes() {
        let mut backoff = Backoff::new(Duration::from_secs(5), Duration::from_secs(60));
        assert!(backoff.due(1), "the first look is due");
        assert!(!backoff.record(1, 10), "the first look is no change");
        let waits: Vec<u64> = (0..6)
            .map(|_| {
                backoff.record(1, 10);
                backoff.wait.as_secs()
            })
            .collect();
        assert_eq!(waits, [20, 40, 60, 60, 60, 60]);
        assert!(!backoff.due(1), "not due again so soon");
        assert!(backoff.due(2), "a change in git is due at once");
        assert!(backoff.record(1, 11), "changes in the worktrees count");
        assert_eq!(backoff.wait.as_secs(), 5);
        backoff.record(2, 11);
        assert_eq!(backoff.wait.as_secs(), 5, "a change in git starts over");
    }

    #[test]
    fn snapshot_lines_wrap_at_spaces_into_rows_of_their_bytes() {
        let lines = vec!["short".to_string(), "один два три".to_string()];
        let rows = |cols| -> Vec<(usize, usize, usize)> {
            snapshot_rows(&lines, cols)
                .into_iter()
                .map(|row| (row.line, row.start, row.end))
                .collect()
        };
        assert_eq!(rows(None), [(0, 0, 5), (1, 0, lines[1].len())]);
        // "один " is 9 bytes; "два три", 7 characters, fits in the rest.
        assert_eq!(rows(Some(8)), [(0, 0, 5), (1, 0, 9), (1, 9, 22)]);
        assert_eq!(
            rows(Some(5)),
            [(0, 0, 5), (1, 0, 9), (1, 9, 16), (1, 16, 22)]
        );
    }

    fn diff(changed: &[bool]) -> FileDiff {
        let rows = changed
            .iter()
            .map(|&changed| {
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
            })
            .collect();
        FileDiff::new("Text".to_string(), rows)
    }

    fn commit(id: &str, parent: &str) -> Commit {
        Commit {
            id: id.to_string(),
            short_id: id.to_string(),
            summary: String::new(),
            body: String::new(),
            author: String::new(),
            email: String::new(),
            time: 0,
            parent: Some(parent.to_string()),
        }
    }

    #[test]
    fn selected_commits_span_from_the_oldest_parent_to_the_newest() {
        let commits = [commit("c3", "c2"), commit("c2", "c1"), commit("c1", "c0")];
        assert_eq!(commit_range(&commits, &[]), None);
        assert_eq!(
            commit_range(&commits, &[2, 0]),
            Some((Some("c0".to_string()), Revision::Commit("c3".to_string())))
        );
        assert_eq!(
            commit_range(&commits, &[1]),
            Some((Some("c1".to_string()), Revision::Commit("c2".to_string())))
        );
    }

    #[test]
    fn double_click_picks_a_word() {
        let text = "Fix the parser-bug now";
        assert_eq!(word_around(text, 10), (8, 18));
        assert_eq!(&text[8..18], "parser-bug");
        assert_eq!(word_around(text, 0), (0, 3));
    }

    #[test]
    fn branch_names_nest_by_folder() {
        let names = ["feature/parser", "bot", "feature/lexer", "origin/x/y/z"];
        let show = |rows: Vec<NameRow>| -> Vec<String> {
            rows.into_iter()
                .map(|row| match row {
                    NameRow::Folder { label, depth, .. } => format!("{depth}{label}"),
                    NameRow::Leaf { name, depth, .. } => format!("{depth}{name}"),
                })
                .collect()
        };
        assert_eq!(
            show(name_tree(&names, &HashSet::new(), false)),
            [
                "0feature/",
                "1parser",
                "1lexer",
                "0origin/x/y/",
                "1z",
                "0bot"
            ]
        );
        let folded = HashSet::from(["feature/".to_string()]);
        assert_eq!(
            show(name_tree(&names, &folded, false)),
            ["0feature/", "0origin/x/y/", "1z", "0bot"]
        );
    }

    #[test]
    fn mixed_trees_sort_folders_and_files_together() {
        let names = ["a.rs", "b/c.rs", "z.rs", "d/e.rs"];
        let show = |mixed: bool| -> Vec<String> {
            name_tree(&names, &HashSet::new(), mixed)
                .into_iter()
                .map(|row| match row {
                    NameRow::Folder { label, .. } => label,
                    NameRow::Leaf { name, .. } => name,
                })
                .collect()
        };
        assert_eq!(show(false), ["b/", "c.rs", "d/", "e.rs", "a.rs", "z.rs"]);
        assert_eq!(show(true), ["a.rs", "b/", "c.rs", "d/", "e.rs", "z.rs"]);
    }

    #[test]
    fn file_tree_nests_folders_and_joins_lone_ones() {
        let file = |path: &str| ChangedFile {
            status: "M".to_string(),
            old_path: None,
            new_path: Some(path.to_string()),
            old_id: String::new(),
            new_id: String::new(),
            worktree: None,
            submodule: false,
        };
        let files = [
            file("app/src/main.rs"),
            file("README.md"),
            file("app/src/view/a.rs"),
            file("core/src/lib/x/y.rs"),
        ];
        let show = |rows: Vec<TreeRow>| -> Vec<String> {
            rows.into_iter()
                .map(|row| match row {
                    TreeRow::Section(staged, count) => format!("{staged}:{count}"),
                    TreeRow::Dir { label, depth, .. } => format!("{depth}{label}/"),
                    TreeRow::File { name, depth, .. } => format!("{depth}{name}"),
                })
                .collect()
        };
        let none = HashSet::new();
        // Folders and files together by name, as Settings have it at first.
        assert_eq!(
            show(file_tree(&files, None, &none)),
            [
                "0README.md",
                "0app/src/",
                "1main.rs",
                "1view/",
                "2a.rs",
                "0core/src/lib/x/",
                "1y.rs"
            ]
        );
        let folded = HashSet::from(["staged:app/src/".to_string()]);
        assert_eq!(
            show(file_tree(&files[..2], Some(1), &folded)),
            ["false:1", "0app/src/", "1main.rs", "true:1", "0README.md"]
        );
    }

    #[test]
    fn staging_splits_files_into_sections() {
        let diffs = vec![Ok(diff(&[true])), Ok(diff(&[true])), Ok(diff(&[true]))];
        let kinds: Vec<String> = stack_items(
            &diffs,
            &[true, true, true],
            Some(2),
            [false; 2],
            false,
            &|_| None,
            &|_| Vec::new(),
            false,
        )
        .iter()
        .map(|item| match item {
            StackItem::Section(staged, count) => format!("{staged}:{count}"),
            StackItem::Header(file) => format!("H{file}"),
            _ => "?".to_string(),
        })
        .collect();
        assert_eq!(
            kinds,
            [
                "?", "false:2", "?", "H0", "?", "H1", "?", "true:1", "?", "H2"
            ]
        );

        let folded_unstaged: Vec<String> = stack_items(
            &diffs,
            &[true, true, true],
            Some(2),
            [true, false],
            false,
            &|_| None,
            &|_| Vec::new(),
            false,
        )
        .iter()
        .map(|item| match item {
            StackItem::Section(staged, count) => format!("{staged}:{count}"),
            StackItem::Header(file) => format!("H{file}"),
            _ => "?".to_string(),
        })
        .collect();
        assert_eq!(folded_unstaged, ["?", "false:2", "?", "true:1", "?", "H2"]);

        // Each hunk of a worktree file gets a header before its rows.
        let open: Vec<String> = stack_items(
            &diffs[2..],
            &[false],
            Some(0),
            [false; 2],
            false,
            &|_| None,
            &|_| Vec::new(),
            false,
        )
        .iter()
        .map(|item| match item {
            StackItem::Section(staged, count) => format!("{staged}:{count}"),
            StackItem::Header(file) => format!("H{file}"),
            StackItem::Hunk { file, start, end } => format!("@{file}:{start}-{end}"),
            StackItem::Row { file, row, .. } => format!("{file}:{row}"),
            _ => "?".to_string(),
        })
        .collect();
        // An empty unstaged section says so, with a note.
        assert_eq!(
            open,
            [
                "?", "false:0", "?", "?", "true:1", "?", "H0", "?", "@0:0-1", "0:0"
            ]
        );

        // Too many files to open at once: a note says why, and every file
        // keeps its header, folded.
        let many = stack_items(
            &diffs,
            &[true; 3],
            Some(2),
            [false; 2],
            true,
            &|_| None,
            &|_| Vec::new(),
            false,
        );
        assert!(matches!(&many[0], StackItem::Note(note) if note.starts_with("3 files")));
        let headers = many
            .iter()
            .filter(|item| matches!(item, StackItem::Header(_)))
            .count();
        assert_eq!(headers, 3);
        assert!(
            !many
                .iter()
                .any(|item| matches!(item, StackItem::Row { .. }))
        );

        let nothing_staged = stack_items(
            &diffs[..1],
            &[true],
            Some(1),
            [false; 2],
            false,
            &|_| None,
            &|_| Vec::new(),
            false,
        );
        assert!(matches!(
            nothing_staged.last(),
            Some(StackItem::Section(true, 0))
        ));
    }

    #[test]
    fn dates_read_as_local_date_and_time() {
        // The hours depend on the time zone here; the shape does not.
        let text = local_datetime(1_700_000_000);
        let shape: String = text
            .chars()
            .map(|c| if c.is_ascii_digit() { '9' } else { c })
            .collect();
        assert_eq!(shape, "9999-99-99 99:99");
        assert!(text.starts_with("2023-11-1"));
    }

    #[test]
    fn short_ages_fit_a_list() {
        let now = 100_000_000;
        assert_eq!(short_age(now - 120, now), "2m");
        assert_eq!(short_age(now - 5 * 3_600, now), "5h");
        assert_eq!(short_age(now - 3 * 86_400, now), "3d");
        assert_eq!(short_age(now - 21 * 86_400, now), "3w");
        assert_eq!(short_age(now - 400 * 86_400, now), "1y");
    }

    #[test]
    fn ages_read_like_people_say_them() {
        let now = 10_000_000;
        assert_eq!(relative_time(now - 5, now), "just now");
        assert_eq!(relative_time(now - 60, now), "1 minute ago");
        assert_eq!(relative_time(now - 3 * 86_400, now), "3 days ago");
        assert_eq!(relative_time(now - 400 * 86_400, now), "1 year ago");
    }

    #[test]
    fn short_dates_drop_what_today_shares() {
        let now = 1_700_000_000;
        let shape = |text: String| -> String {
            text.chars()
                .map(|c| if c.is_ascii_digit() { '9' } else { c })
                .collect()
        };
        assert_eq!(shape(short_date(now, now)), "99:99");
        assert_eq!(shape(short_date(now - 40 * 86_400, now)), "99-99 99:99");
        assert_eq!(shape(short_date(now - 400 * 86_400, now)), "9999-99-99");
        assert_eq!(
            shape(full_datetime(now)).len(),
            "Ddd 9999-99-99 99:99:99".len()
        );
    }

    #[test]
    fn stacks_headers_hunks_and_notes() {
        let mut changed = vec![false; 10];
        changed[8] = true;
        let diffs = vec![
            Ok(diff(&changed)),
            Ok(diff(&[false, false])),
            Err("binary".to_string()),
        ];
        let kinds = |folded: &[bool]| -> Vec<String> {
            stack_items(
                &diffs,
                folded,
                None,
                [false; 2],
                false,
                &|_| None,
                &|_| Vec::new(),
                false,
            )
            .iter()
            .map(|item| match item {
                StackItem::Section(staged, count) => format!("S{staged}:{count}"),
                StackItem::Header(file) => format!("H{file}"),
                StackItem::Row { file, row, .. } => format!("{file}:{row}"),
                StackItem::Hunk { .. } => "@".to_string(),
                StackItem::Gap { .. } => "…".to_string(),
                StackItem::Note(text) => text.clone(),
                StackItem::Binary(file, 0) => format!("B{file}"),
                StackItem::Binary(..) => "b".to_string(),
                StackItem::Preview(file, line) => format!("P{file}:{line}"),
                StackItem::HeaderPad => " ".to_string(),
            })
            .collect()
        };
        assert_eq!(
            kinds(&[true, true, false]),
            [" ", "H0", " ", "H1", " ", "H2", "binary"]
        );
        assert_eq!(
            kinds(&[]),
            [
                " ",
                "H0",
                "…",
                "0:5",
                "0:6",
                "0:7",
                "0:8",
                "0:9",
                " ",
                "H1",
                "No visible changes",
                " ",
                "H2",
                "binary"
            ]
        );
    }
}
