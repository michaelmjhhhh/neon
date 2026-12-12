use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::folder::{
    FileKind, copy_entry, delete_entry, file_kind, find_note, is_markdown, is_taken, name_error,
    rename_entry, renamed_path, scan_folder, trash_entry,
};
use crate::session_file::Session;
use crate::typography::Typography;
use export::ExportFormat;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::base::{ResizeHandleRenderer, ResizeHandleState, motion};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::{
    self, EditorState, Enter, Escape, Indent, IndentInline, Input, InputEvent, InputState,
    MoveDown, MoveUp, Outdent, OutdentInline, RopeExt as _,
};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{
    ResizableState, h_resizable, resizable_panel, resize_handle_appearance,
};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::tree::{Tree, TreeEntry, TreeEvent, TreeState};
use gpui_kit::component::{ActiveTheme as _, TitleBar, WindowExt as _};
use gpui_kit::component::{Disableable as _, Icon, IconName, Selectable as _, Sizable as _};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, ExternalPaths, FocusHandle,
    Focusable, FontFeatures, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, PathPromptOptions, Pixels, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription,
    Task, Window, div, prelude::FluentBuilder as _,
};
use markdown_preview::{MarkdownPreview, OpenLinkedFile};
use serde::{Deserialize, Serialize};

use crate::KEY_CONTEXT;
use crate::document_file::{self, DiskCheck, DocumentFile, WriteError};
use crate::inline_format::{self, Style};
use crate::list_continuation;
use crate::present_now::{self, NativeView};
use crate::scroll_metrics::ScrollMetrics;
use crate::settings::{LineNumbersChanged, RelativeLineNumbersChanged, SettingsView};
use crate::slash_commands::SlashMenu;
use crate::theme::{self, Appearance};
use crate::word_count::WordCount;
use crate::zen::{Zen, ZenView};

mod attachments;
mod changes;
mod disk;
pub(crate) mod folder_switcher;
mod history;
mod lint;
mod outline;
mod panes;
mod search;
mod tabs;
mod zen_mode;
use changes::{Changes, SidebarView};
pub use changes::{
    Commit, Push, ShowChanges, ShowFiles, ShowHistory, ShowOutline, StageAll, UnstageAll,
};
use history::History;
use outline::OutlineView;
use panes::{DraggedFile, PaneSplit, Side};
use search::Search;
pub use search::{SelectNextMatch, SelectPreviousMatch, ShowSearch};
use tabs::DocumentTab;

#[cfg(feature = "memory-bench")]
#[path = "memory_bench.rs"]
mod memory_bench;
#[cfg(feature = "memory-bench")]
pub use memory_bench::MemoryBench;

gpui_kit::actions!(
    workspace,
    [
        NewFile,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        SplitRight,
        SplitLeft,
        FocusLeftPane,
        FocusRightPane,
        NewFolder,
        CopyEntry,
        PasteEntry,
        DuplicateEntry,
        RenameEntry,
        TrashEntry,
        CopyEntryPath,
        CopyEntryLink,
        RevealEntry,
        ViewEntry,
        Open,
        OpenFolder,
        SwitchFolder,
        ClearRecentFolders,
        RefreshFolder,
        OpenSettings,
        CloseSettings,
        ToggleSidebar,
        ToggleLineNumbers,
        ToggleRelativeLineNumbers,
        ToggleBold,
        ToggleItalic,
        FixLintIssues,
        Save,
        SaveAs,
        ExportHtml,
        ExportPdf,
        ExportDocx,
        ShowEditor,
        ShowSplit,
        ShowPreview,
        ToggleTheme,
        ToggleVimMode,
        ToggleZen,
        ExitZen,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        CloseWindow,
        Quit
    ]
);

/// Show a folder from the recent list: in the window that already shows
/// it, else in this window or, with `new_window`, a new one. The app handles
/// it, as it knows every window.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = workspace, no_json)]
pub struct OpenRecentFolder {
    pub path: PathBuf,
    pub new_window: bool,
}

/// At most one frame per 60 Hz refresh is presented ahead of the display
/// link; see [`Workspace::draw_soon`].
const MIN_EAGER_PRESENT_INTERVAL: Duration = Duration::from_micros(16_600);

/// The chrome margin around the document sheet, in rems.
pub(crate) const SHEET_INSET_REMS: f32 = 0.5;
/// The sheet header's height, in rems.
pub(crate) const SHEET_HEADER_REMS: f32 = 2.5;
/// The narrowest a document pane gets beside another, in rems. In the
/// Split layout its editor and preview get half each.
const SPLIT_PANE_MIN_REMS: f32 = 20.;
/// The sidebar's default width, in rems.
pub(crate) const SIDEBAR_WIDTH_REMS: f32 = 15.;
/// The sidebar's narrowest and widest, in rems. It is wider than the
/// narrowest when its top row needs more; see
/// [`Workspace::sidebar_min_width`].
const SIDEBAR_MIN_WIDTH_REMS: f32 = 12.;
const SIDEBAR_MAX_WIDTH_REMS: f32 = 22.;
/// The space between the sidebar's top-row controls and what is beside
/// them: the window controls on one side, the sheet on the other.
const SIDEBAR_CONTROLS_INSET_REMS: f32 = 0.5;
/// How the sidebar slides open and closed: critically damped, so the sheet
/// never pushes past its resting edge, and settled within about half a
/// pixel of the sidebar.
const SIDEBAR_SPRING: motion::Spring =
    motion::Spring::new(Duration::from_millis(350)).with_epsilon(0.002);
/// The editor's widest measure when it has the sheet to itself, in
/// characters of the editor font: room for prose and most code, short
/// enough that the eye finds the next line, as Obsidian's readable line
/// length does.
const EDITOR_MEASURE_CHARS: f32 = 80.;
/// Where content may start beside the macOS window controls, measured from
/// the window's leading edge: three 16 px controls from 20 px, their gaps,
/// and a small clearance. Platform geometry: it does not follow the rem size.
const WINDOW_CONTROLS_END: Pixels = gpui_kit::px(88.);
/// The radius of the window's corners in full screen. Platform geometry: it
/// does not follow the rem size.
const FULLSCREEN_CORNER_RADIUS: Pixels = gpui_kit::px(20.);

/// Which panes the window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutMode {
    Editor,
    #[default]
    Split,
    Preview,
}

impl LayoutMode {
    pub(crate) const ALL: [Self; 3] = [Self::Editor, Self::Split, Self::Preview];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Editor => "Editor",
            Self::Split => "Split",
            Self::Preview => "Preview",
        }
    }

    pub(crate) fn icon(self) -> AssetIcon {
        match self {
            Self::Editor => AssetIcon::PenLine,
            Self::Split => AssetIcon::Columns2,
            Self::Preview => AssetIcon::BookOpen,
        }
    }

    /// The layout's button in the sheet header.
    fn id(self) -> &'static str {
        match self {
            Self::Editor => "layout-editor",
            Self::Split => "layout-split",
            Self::Preview => "layout-preview",
        }
    }

    fn action(self) -> &'static dyn gpui_kit::Action {
        match self {
            Self::Editor => &ShowEditor,
            Self::Split => &ShowSplit,
            Self::Preview => &ShowPreview,
        }
    }

    fn shows_editor(self) -> bool {
        self != Self::Preview
    }
}

/// A sidebar entry whose name is being edited in its row, as in Finder.
struct Renaming {
    path: PathBuf,
    /// The entry's tree id, to find its row.
    id: SharedString,
    is_dir: bool,
    /// A Markdown file's extension. The row shows the name without it, so
    /// the field does too, and it is put back unless typed.
    extension: Option<String>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl Renaming {
    /// The full name the field asks for.
    fn new_name(&self, cx: &gpui_kit::App) -> String {
        let typed = self.input.read(cx).value().trim().to_string();
        match &self.extension {
            Some(extension) if !typed.is_empty() && !is_markdown(Path::new(&typed)) => {
                typed + extension
            }
            _ => typed,
        }
    }
}

/// One document window: owns its open files, each in a tab with its own
/// editor and preview, and the folder beside them.
pub struct Workspace {
    /// Never empty.
    tabs: Vec<DocumentTab>,
    active_tab: usize,
    /// The pairs of documents shown as split tabs; see [`panes`].
    splits: Vec<PaneSplit>,
    /// The last tab id handed out.
    next_tab_id: u64,
    tab_scroll: ScrollHandle,
    folder: Option<PathBuf>,
    tree: Entity<TreeState>,
    folder_task: Option<Task<()>>,
    /// What the running scan selects once done. A scan that replaces it
    /// takes it over, so a new item is still shown.
    folder_select: Option<SharedString>,
    folder_empty: bool,
    expanded_folders: HashSet<SharedString>,
    /// The file or folder the sidebar last copied, pasted by path when
    /// pasted: what is there then, not a snapshot.
    copied_entry: Option<PathBuf>,
    /// The sidebar entry whose name is being edited in its row.
    renaming: Option<Renaming>,
    /// Set while a rename or a move to the Trash runs on disk, so no save
    /// lands at the old path.
    entry_task: Option<Task<()>>,
    /// A row just renamed, by its old id, and the name it shows until the
    /// folder is read again: the old name would show meanwhile, for as long
    /// as reading a large folder takes.
    renamed_label: Option<(SharedString, SharedString)>,
    /// Set while a file row is pressed. The tree selects a row as it is
    /// pressed, but a press may start a drag to a pane, so the file opens
    /// on the click instead.
    tree_press: Rc<Cell<bool>>,
    /// The kind of file being dragged from the sidebar, if one is, so the
    /// panes offer to take it: a note opens there, an attachment goes in
    /// as a link. Other drags, such as a resize handle's, set nothing.
    dragging_file: Cell<Option<FileKind>>,
    /// Whether files dragged from Finder are over the window, so the panes
    /// offer to take them as attachments.
    dragging_paths: Cell<bool>,
    /// How many Markdown files each listed folder holds, at any depth.
    folder_file_counts: Rc<HashMap<SharedString, usize>>,
    sidebar_visible: bool,
    /// How far open the sidebar is this frame, from 0 to 1. It slides
    /// toward `sidebar_visible` rather than jumping there.
    sidebar_shown: f32,
    /// Whether the sidebar lists the folder's files or its Git changes.
    sidebar_view: SidebarView,
    /// The Git repository the folder is in, if any; see [`changes`].
    changes: Changes,
    /// The repository's commits; see [`history`].
    history: History,
    /// Text found in the folder's files; see [`search`].
    search: Search,
    /// The active document's headings; see [`outline`].
    outline: Entity<OutlineView>,
    /// The width the sidebar's view switch and toggle last laid out at.
    sidebar_controls_width: Rc<Cell<Pixels>>,
    /// A heading a link to another note named, shown once the note is read.
    pending_heading: Option<String>,
    /// The sidebar and sheet widths, and the split between editor and
    /// preview. Owned here so they outlive the frames that do not show them:
    /// hiding the sidebar or leaving Split does not reset them.
    panes: Entity<ResizableState>,
    split: Entity<ResizableState>,
    /// The two document panes, and each one's own editor and preview
    /// split, apart from `split` so a lone pane's sizes survive a split.
    pane_sizes: Entity<ResizableState>,
    pane_columns: [Entity<ResizableState>; 2],
    /// Starts from the saved setting; the shortcut changes it for this
    /// window only.
    line_numbers: bool,
    /// Whether line numbers count from the cursor's line. Starts from the
    /// saved setting; View → Toggle Relative Line Numbers changes it for
    /// this window only.
    relative_line_numbers: bool,
    /// Whether text keeps to a readable line length or fills the pane.
    readable_line_length: bool,
    /// The saved lint settings, to notice them change.
    lint: crate::settings_file::LintSettings,
    /// The digits the line-number gutter had room for when the editor's
    /// column was last measured.
    gutter_digits: Cell<usize>,
    /// Settings cover the window's content while open.
    settings_open: bool,
    settings: Entity<SettingsView>,
    sidebar: Entity<WorkspaceSidebar>,
    typography: Entity<Typography>,
    scroll_metrics: Entity<ScrollMetrics>,
    word_count: Entity<WordCount>,
    /// The `/` template menu, shared by every tab's editor pane.
    slash_menu: Entity<SlashMenu>,
    /// Whether the left mouse button is down in the window, and a slash
    /// template placeholder clicked into meanwhile, selected once the button
    /// is up. Selected sooner, the editor's drag selection would replace it.
    mouse_down: bool,
    clicked_placeholder: Option<(Entity<EditorState>, std::ops::Range<usize>)>,
    layout: LayoutMode,
    /// While set, the window shows the document alone, as source or
    /// preview; see [`crate::zen`].
    zen: Option<Zen>,
    focus_handle: FocusHandle,
    load_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    export_task: Option<Task<()>>,
    /// Follows the folders of the open files; see [`disk`].
    file_watcher: Option<disk::FileWatcher>,
    watch_task: Option<Task<()>>,
    /// A check of the open files against their files on disk, or the wait
    /// before one.
    disk_check: Option<Task<()>>,
    /// Another check was asked for while one ran.
    disk_recheck: bool,
    /// An editor change waiting to be drawn ahead of the next display refresh.
    eager_draw: Option<Task<()>>,
    /// When a frame was last presented ahead of the display refresh.
    last_eager_present: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

/// Cached tabular-numerals font feature (`tnum`), reused across frames.
pub(super) fn tabular_nums() -> FontFeatures {
    static TNUM: OnceLock<FontFeatures> = OnceLock::new();
    TNUM.get_or_init(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

/// How many digits the editor's line-number gutter holds for a document of
/// `lines` lines: at least three, at most seven, as gpui-base lays it out.
fn gutter_digits(lines: usize) -> usize {
    (lines.max(1).ilog10() as usize + 1).clamp(3, 7)
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slash_menu = cx.new(|_| SlashMenu::default());
        let saved = crate::settings_file::saved(cx);
        let (line_numbers, layout) = (saved.line_numbers, saved.default_layout);
        let relative_line_numbers = saved.relative_line_numbers;
        let readable_line_length = saved.readable_line_length;
        let typography = cx.new(|cx| Typography::new(window, cx));
        let tab = DocumentTab::new(
            0,
            line_numbers,
            readable_line_length,
            &slash_menu,
            &typography,
            window,
            cx,
        );
        // A new pane starts outside Insert mode, so the setting holds as is.
        tab.editor.update(cx, |editor, cx| {
            editor.set_relative_line_number(relative_line_numbers, cx)
        });
        let scroll_metrics = cx.new(|cx| {
            let mut metrics =
                ScrollMetrics::new(tab.editor.clone(), tab.preview.clone(), window, cx);
            metrics.set_layout(layout, cx);
            metrics
        });
        let word_count = cx.new(|_| WordCount::default());

        let tree = cx.new(|cx| TreeState::new(cx));
        let changes = Changes::new(window, cx);
        let history = History::new(cx);
        let search = Search::new(window, cx);
        let outline = cx.new({
            let workspace = cx.weak_entity();
            |_| OutlineView::new(workspace)
        });
        let settings = cx.new(|cx| SettingsView::new(typography.clone(), window, cx));
        let sidebar = cx.new({
            let workspace = cx.weak_entity();
            |_| WorkspaceSidebar { workspace }
        });
        let subscriptions = vec![
            // A cached view redraws when it or a view inside it notifies,
            // not when the workspace it reads does; without this, a change
            // only the workspace saw, such as the folder turning out to be
            // a repository, would not reach the sidebar until the tree's
            // next hover.
            cx.observe_self(|this, cx| this.sidebar.update(cx, |_, cx| cx.notify())),
            cx.subscribe(&tree, |this, _, event, _| match event {
                TreeEvent::Expanded(id) => {
                    this.expanded_folders.insert(id.clone());
                }
                TreeEvent::Collapsed(id) => {
                    this.expanded_folders.remove(id);
                }
            }),
            // A note selected from the keyboard opens at once. An
            // attachment waits for Space: the arrows pass over images and
            // PDFs without opening each one.
            cx.observe_in(&tree, window, |this, tree, window, cx| {
                if this.tree_press.get() {
                    return;
                }
                let path = tree
                    .read(cx)
                    .selected_entry()
                    .filter(|entry| !entry.is_folder() && !entry.is_disabled())
                    .map(|entry| PathBuf::from(entry.item().id.as_ref()))
                    .filter(|path| is_markdown(path));
                if let Some(path) = path {
                    this.open_tree_file(path, window, cx);
                }
            }),
            cx.subscribe(&typography, |this, state, _, cx| {
                let state = state.read(cx);
                let font = state.preview_font(cx);
                let scale = state.preview_size(cx) / 16.;
                for tab in &this.tabs {
                    let font = font.clone();
                    tab.preview
                        .update(cx, |preview, cx| preview.set_typography(font, scale, cx));
                    tab.editor_pane
                        .update(cx, |pane, cx| pane.anchor_scroll(cx));
                }
                cx.notify();
            }),
            cx.subscribe_in(&settings, window, |this, _, event, window, cx| {
                let LineNumbersChanged(visible) = *event;
                this.set_line_numbers(visible, window, cx);
            }),
            cx.subscribe(&settings, |this, _, event, cx| {
                let RelativeLineNumbersChanged(relative) = *event;
                this.relative_line_numbers = relative;
                this.sync_relative_line_numbers(cx);
            }),
            // The sidebar offers recent folders while none is open.
            crate::recent_folders::observe_in(cx, |this, cx| {
                if this.folder.is_none() {
                    cx.notify();
                }
            }),
            // Saved from this window's settings or another's.
            crate::settings_file::observe(cx, |this, cx| {
                let saved = crate::settings_file::saved(cx);
                if this.readable_line_length != saved.readable_line_length {
                    this.set_readable_line_length(saved.readable_line_length, cx);
                }
                let lint = crate::settings_file::lint_settings(cx);
                if this.lint != lint {
                    this.lint = lint;
                    this.relint(cx);
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply_appearance(window, cx);
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                if this.zen.is_some() {
                    this.glide_zen_caret(window, cx);
                }
            }),
            // Vim keys turned on or off, here or in another window.
            crate::settings_file::observe_in(window, cx, |this, window, cx| {
                let vim = crate::settings_file::vim_mode(cx);
                for tab in &this.tabs {
                    tab.editor_pane
                        .update(cx, |pane, cx| pane.set_vim(vim, window, cx));
                }
                // So may Insert mode's absolute numbers have been.
                this.sync_relative_line_numbers(cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.remember_session(cx);
                    // A .neonlint.toml edited in another app applies on
                    // return.
                    this.relint(cx);
                    // Commits made in Terminal meanwhile show up on return.
                    this.refresh_changes(cx);
                    // So do edits other apps saved to open files.
                    this.check_open_files(window, cx);
                }
            }),
            // A focused element that leaves the window, such as the commit
            // message once every change is committed, keeps the focus. Keys
            // then reach no view, so no shortcut works until a click. The
            // nearest focusable element around it takes the focus instead,
            // or the window. A dialog puts the focus back itself.
            cx.on_focus_lost(window, |this, window, cx| {
                if window.has_active_dialog(cx) {
                    return;
                }
                let target = window
                    .focus_lost_restore_target(cx)
                    .unwrap_or_else(|| this.focus_handle.clone());
                window.focus(&target, cx);
            }),
        ];

        let mut workspace = Self {
            tabs: vec![tab],
            active_tab: 0,
            splits: Vec::new(),
            next_tab_id: 0,
            tab_scroll: ScrollHandle::new(),
            folder: None,
            tree,
            folder_task: None,
            folder_select: None,
            folder_empty: true,
            expanded_folders: HashSet::new(),
            copied_entry: None,
            renaming: None,
            entry_task: None,
            renamed_label: None,
            tree_press: Rc::default(),
            dragging_file: Cell::new(None),
            dragging_paths: Cell::new(false),
            folder_file_counts: Rc::default(),
            sidebar_visible: true,
            sidebar_shown: 1.,
            sidebar_view: SidebarView::default(),
            changes,
            history,
            search,
            outline,
            sidebar_controls_width: Rc::default(),
            pending_heading: None,
            panes: cx.new(|_| ResizableState::default()),
            split: cx.new(|_| ResizableState::default()),
            pane_sizes: cx.new(|_| ResizableState::default()),
            pane_columns: [
                cx.new(|_| ResizableState::default()),
                cx.new(|_| ResizableState::default()),
            ],
            line_numbers,
            relative_line_numbers,
            readable_line_length,
            lint: crate::settings_file::lint_settings(cx),
            gutter_digits: Cell::new(0),
            settings_open: false,
            settings,
            sidebar,
            typography,
            scroll_metrics,
            word_count,
            slash_menu,
            mouse_down: false,
            clicked_placeholder: None,
            layout,
            zen: None,
            focus_handle: cx.focus_handle(),
            load_task: None,
            save_task: None,
            export_task: None,
            file_watcher: None,
            watch_task: None,
            disk_check: None,
            disk_recheck: false,
            eager_draw: None,
            last_eager_present: None,
            _subscriptions: subscriptions,
        };
        theme::apply_appearance(window, cx);
        // A window that opens without its preview leaves it idle.
        workspace.sync_previews(cx);
        workspace.install_close_guard(window, cx);
        workspace.watch_files(window, cx);
        workspace.update_window_title(window);
        // Focus can only land on an element that has been rendered.
        cx.on_next_frame(window, |this, window, cx| this.focus_content(window, cx));
        workspace
    }

    pub fn editor(&self) -> &Entity<EditorState> {
        &self.tab().editor
    }

    pub fn preview(&self) -> &Entity<MarkdownPreview> {
        &self.tab().preview
    }

    pub fn document(&self) -> &DocumentFile {
        &self.tab().document
    }

    pub fn layout(&self) -> LayoutMode {
        self.layout
    }

    pub fn is_loading(&self) -> bool {
        self.load_task.is_some()
    }

    /// Whether this is still the empty, untitled window a launch opens, so a
    /// file opened next can take it over instead of opening another window.
    pub fn is_pristine(&self, cx: &gpui_kit::App) -> bool {
        self.folder.is_none()
            && self.tabs.len() == 1
            && self.tab().document.path().is_none()
            && !self.tab().document.is_dirty()
            && !self.is_loading()
            && self.tab().editor.read(cx).text().len() == 0
    }

    /// Whether the sidebar shows `folder`.
    pub fn shows_folder(&self, folder: &Path) -> bool {
        self.folder.as_deref() == Some(folder)
    }

    /// Focus the pane that takes keyboard input in the current layout, or
    /// Settings while they cover the window.
    pub fn focus_content(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings.read(cx).focus_handle(cx).focus(window, cx);
        } else if self.shows_editor_now() {
            self.tab()
                .editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        } else {
            let handle = self.tab().preview.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        }
    }

    /// Show a file picked in the sidebar in the focused pane, once any
    /// edits there may be discarded.
    fn open_tree_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab().document.path() == Some(path.as_path()) || self.is_busy() {
            return;
        }
        // A file open in another tab is shown there, not twice.
        match self.tab_index_of_path(&path) {
            Some(ix) => self.activate_tab(ix, window, cx),
            None => self.confirm_discard(window, cx, move |this, window, cx| {
                this.open_path(path.clone(), window, cx);
            }),
        }
    }

    /// A press on a sidebar row ended without a click or a drag.
    fn end_tree_press(&mut self, cx: &mut Context<Self>) {
        if self.tree_press.replace(false) {
            self.select_open_file_in_tree(false, cx);
        }
    }

    /// Read `path` on a background thread and show it.
    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if path.is_dir() {
            self.load_folder(path, true, None, window, cx);
            return;
        }
        // A file already open in a tab is shown there instead. This checks
        // the path as given; the read checks it again once resolved.
        if let Some(ix) = self.tab_index_of_path(&path) {
            self.activate_tab(ix, window, cx);
            return;
        }
        let read = cx.background_spawn({
            let path = path.clone();
            async move {
                let path = std::fs::canonicalize(path)?;
                document_file::read_with_stamp(&path).map(|(text, stamp)| (path, text, stamp))
            }
        });
        self.set_editor_readonly(true, cx);
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                this.load_task = None;
                this.set_editor_readonly(false, cx);
                match result {
                    // Tabs cannot change during a read, so a match here is
                    // another tab, reached through a different path.
                    Ok((path, _, _))
                        if this.tab().document.path() != Some(path.as_path())
                            && this.tab_index_of_path(&path).is_some() =>
                    {
                        if let Some(ix) = this.tab_index_of_path(&path) {
                            this.activate_tab(ix, window, cx);
                        }
                    }
                    Ok((path, text, stamp)) => {
                        let previous_focus = window.focused(cx);
                        this.show_document(DocumentFile::saved(path, stamp), &text, window, cx);
                        if let Some(focus) = previous_focus {
                            focus.focus(window, cx);
                        }
                    }
                    Err(error) => {
                        this.pending_heading = None;
                        this.remember_session(cx);
                        let name = file_name(&path);
                        window.push_notification(
                            Notification::error(format!("Couldn’t open “{name}”. {error}.")),
                            cx,
                        );
                    }
                }
                // After the focus is back: a search match picked meanwhile
                // is selected if this read showed its file, and forgotten
                // otherwise.
                this.reveal_pending_search_match(window, cx);
                this.reveal_pending_heading(window, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn set_editor_readonly(&self, readonly: bool, cx: &mut Context<Self>) {
        self.tab()
            .editor_pane
            .update(cx, |pane, cx| pane.set_readonly(readonly, cx));
    }

    /// Count the active editor's selection for the status bar. A selection
    /// in a hidden editor is not shown, so the Preview layout counts none.
    fn count_selection(&self, cx: &mut Context<Self>) {
        let editor = self.tab().editor.read(cx);
        let source = editor.text().clone();
        let range = if self.layout.shows_editor() {
            editor.selected_range()
        } else {
            0..0
        };
        self.word_count
            .update(cx, |count, cx| count.set_selection(source, range, cx));
    }

    fn show_document(
        &mut self,
        document: DocumentFile,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab()
            .editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
        let source = self.tab().editor.read(cx).text().clone();
        self.word_count
            .update(cx, |count, cx| count.set_source(source.clone(), cx));
        let base_dir = document.path().and_then(Path::parent).map(Arc::from);
        self.tab()
            .preview
            .update(cx, |preview, cx| preview.load_source(source, base_dir, cx));
        self.update_outline(true, cx);
        self.count_selection(cx);
        let tab = self.tab_mut();
        tab.document = document;
        tab.noticed_change = None;
        tab.take_in = None;
        tab.external_edit = None;
        tab.revealed_cursor = None;
        tab.text_version += 1;
        self.watch_open_files();
        self.lint_visible_tabs(cx);
        self.remember_session(cx);
        self.sync_tree_selection(cx);
        self.update_window_title(window);
        self.focus_content(window, cx);
        cx.notify();
    }

    fn on_editor_event(
        &mut self,
        editor: &Entity<EditorState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let Some(ix) = self.tab_index_of_editor(editor) else {
            return;
        };
        let tab = &mut self.tabs[ix];
        // A change another app made, taken in by `disk`: neither an unsaved
        // edit nor typing. Known by the length it leaves the text.
        let external = tab.external_edit.take() == Some(editor.read(cx).text().len());
        let was_dirty = tab.document.is_dirty();
        if !external {
            tab.document.record_edit();
        }
        self.text_changed(ix, cx);
        let tab = &mut self.tabs[ix];
        // Cloning the rope is O(1); the preview flattens it off the UI thread.
        let source = editor.read(cx).text().clone();
        tab.preview
            .update(cx, |preview, cx| preview.set_source(source.clone(), cx));
        if ix != self.active_tab {
            if !was_dirty {
                self.update_window_title(window);
            }
            cx.notify();
            return;
        }
        if !external {
            let cursor = editor.read(cx).cursor();
            self.update_slash_menu(editor, &source, cursor, true, cx);
        }
        // The Editor layout's readable column widens with the gutter when
        // the line count gains a digit, as at line 1000. Full width and
        // other layouts do not measure the column, so typing there never
        // redraws this view.
        let digits = gutter_digits(source.lines_len());
        if self.line_numbers
            && self.readable_line_length
            && self.zen.is_none()
            && self.layout == LayoutMode::Editor
            && self.gutter_digits.replace(digits) != digits
        {
            cx.notify();
        }
        self.word_count
            .update(cx, |count, cx| count.set_source(source, cx));
        self.update_outline(false, cx);
        self.count_selection(cx);
        self.zen_follow_cursor(cx);
        if !external {
            self.hide_zen_chrome(cx);
            self.draw_soon(window, cx);
        }
        // Only the first edit changes this view; the cursor position and word
        // count notify through their own paths, so typing stays cheap.
        if !was_dirty {
            self.update_window_title(window);
            cx.notify();
        }
    }

    /// Follow a cursor move in the active editor. In Split the preview
    /// follows the editor's scroll, from `EditorPane`; a cursor move matches
    /// it again, in case the reader scrolled the preview elsewhere.
    fn on_editor_notified(
        &mut self,
        editor: Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab().editor != editor {
            return;
        }
        // Before the cursor check: a selection can change around a cursor
        // that stays put, as when Shift-Left is undone by Shift-Right.
        self.count_selection(cx);
        self.settle_zen_lift(cx);
        let cursor = editor.read(cx).cursor();
        if self.tab().revealed_cursor == Some(cursor) {
            return;
        }
        self.tab_mut().revealed_cursor = Some(cursor);
        let text = editor.read(cx).text().clone();
        self.update_slash_menu(&editor, &text, cursor, false, cx);
        if self.outline_shown()
            && let Some(caret) = self.caret_in_view(cx)
        {
            self.outline
                .update(cx, |outline, cx| outline.set_position(Some(caret), cx));
        }
        self.zen_follow_cursor(cx);
        self.glide_zen_caret(window, cx);
        self.draw_soon(window, cx);
        self.tab().editor_pane.read(cx).resync();
        // No notify: the status bar reads the cursor during this view's
        // render, so the editor's own notification already redraws it.
        // Notifying here would also invalidate the cached sidebar.
    }

    /// Follow an edit, with `edited`, or a cursor move in the active editor
    /// in the slash menu, and select a template's placeholder the cursor
    /// moves onto.
    fn update_slash_menu(
        &mut self,
        editor: &Entity<EditorState>,
        text: &input::Rope,
        cursor: usize,
        edited: bool,
        cx: &mut Context<Self>,
    ) {
        // Vim's Normal mode types nothing, so it neither opens the menu,
        // as `p` pasting a `/` would, nor selects a template's placeholder
        // the caret moves into.
        let normal_mode = self
            .tabs
            .iter()
            .any(|tab| tab.editor == *editor && tab.editor_pane.read(cx).in_normal_mode());
        if normal_mode {
            self.close_slash_menu(cx);
            return;
        }
        let selection = editor.read(cx).selected_range();
        let id = editor.entity_id();
        let placeholder = self.slash_menu.update(cx, |menu, cx| {
            if menu.update(id, text, cursor, edited) {
                cx.notify();
            }
            menu.touch_placeholder(id, text, cursor, selection, self.mouse_down)
        });
        if self.mouse_down {
            // A drag within the press moves the cursor on without
            // entering a placeholder; keep the one it started in.
            if let Some(range) = placeholder {
                self.clicked_placeholder = Some((editor.clone(), range));
            }
        } else if let Some(range) = placeholder {
            editor.update(cx, |editor, cx| editor.set_selected_range(range, cx));
        }
    }

    /// Select the placeholder clicked into, unless the press dragged out a
    /// selection beyond it.
    fn on_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.mouse_down = false;
        let Some((editor, range)) = self.clicked_placeholder.take() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let selected = editor.selected_range();
            if range.start <= selected.start && selected.end <= range.end {
                editor.set_selected_range(range, cx);
            }
        });
    }

    pub(super) fn close_slash_menu(&mut self, cx: &mut Context<Self>) {
        self.slash_menu.update(cx, |menu, cx| {
            if menu.close() {
                cx.notify();
            }
        });
    }

    /// Whether the slash menu shows over the focused editor, so the keys
    /// that drive it go to the menu instead of the editor.
    fn slash_menu_shown(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        let editor = &self.tab().editor;
        editor.read(cx).focus_handle(cx).is_focused(window)
            && self.slash_menu.read(cx).shown(editor.entity_id()).is_some()
    }

    /// Accept the slash menu's highlighted item: insert its template, or
    /// with `complete`, write out its command so an argument can be typed.
    fn accept_slash_command(
        &mut self,
        complete: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.slash_menu.update(cx, |menu, cx| {
            cx.notify();
            menu.accept(complete)
        }) else {
            return;
        };
        let editor = self.tab().editor.clone();
        let (text, cursor) = editor.update(cx, |editor, cx| {
            editor.set_selected_range(edit.range, cx);
            editor.replace(edit.text, window, cx);
            if let Some(selection) = edit.selection {
                editor.set_selected_range(selection, cx);
            }
            (editor.text().clone(), editor.cursor())
        });
        self.slash_menu.update(cx, |menu, _| {
            menu.track_placeholders(editor.entity_id(), &text, cursor, edit.placeholders)
        });
    }

    /// Draw and present an edit or cursor move as soon as the input event
    /// returns, instead of at the next display refresh.
    ///
    /// GPUI draws on display-link ticks: a keystroke waits for the next tick,
    /// is drawn, and reaches the screen a refresh after that tick. Presenting
    /// right away lets the frame make the next refresh instead; see
    /// [`present_now`](crate::present_now).
    ///
    /// Only input takes this path. A second synchronous present within one
    /// refresh blocks the main thread until that refresh, so animations and
    /// other notifications stay on the display link, and input arriving
    /// within a refresh of the last early present waits for the tick too. If
    /// a tick comes first, it draws the change and this is skipped.
    fn draw_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.eager_draw.is_some()
            || self
                .last_eager_present
                .is_some_and(|at| at.elapsed() < MIN_EAGER_PRESENT_INTERVAL)
        {
            return;
        }
        let ticked = Rc::new(Cell::new(false));
        window.on_next_frame({
            let ticked = ticked.clone();
            move |_, _| ticked.set(true)
        });
        self.eager_draw = Some(cx.spawn_in(window, async move |this, cx| {
            this.update(cx, |this, _| this.eager_draw = None).ok();
            if ticked.get() {
                return;
            }
            // Fails once the window has closed, so the view is still alive.
            let Ok(view) = cx.update(|window, _| NativeView::of(window)) else {
                return;
            };
            let Some(view) = view else {
                cx.update(|window, cx| window.draw(cx).clear(cx)).ok();
                return;
            };
            this.update(cx, |this, _| this.last_eager_present = Some(Instant::now()))
                .ok();
            // Outside any update: GPUI's frame callback updates the app.
            present_now::present(view);
        }));
    }

    fn new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder.is_some() {
            self.prompt_create_file(window, cx);
        } else {
            self.confirm_discard(window, cx, |this, window, cx| {
                this.show_document(DocumentFile::default(), "", window, cx);
            });
        }
    }

    fn open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open(window, cx);
    }

    /// Ask for a file, then show it in the tab that asked. File panels do
    /// not block the window, so the tab is found again by id when the panel
    /// closes; the user may have switched tabs meanwhile.
    fn prompt_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab_id = self.tab().id;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                // A file open in another tab is shown there, with nothing
                // to discard.
                if let Some(ix) = this.tab_index_of_path(&path) {
                    this.activate_tab(ix, window, cx);
                } else if this.return_to_tab(tab_id, window, cx) {
                    this.confirm_discard(window, cx, move |this, window, cx| {
                        this.open_path(path.clone(), window, cx);
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab().document.path() {
            Some(path) => self.save_to(path.to_path_buf(), true, window, cx),
            None => self.prompt_save_as(window, cx),
        }
    }

    fn save_as(&mut self, _: &SaveAs, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_save_as(window, cx);
    }

    /// Where save panels open: beside the document, else in the open
    /// folder, else at home.
    fn default_directory(&self) -> PathBuf {
        self.tab()
            .document
            .path()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.folder.clone())
            .or_else(home_dir)
            .unwrap_or_default()
    }

    fn prompt_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self.default_directory();
        let suggested_name = match self.tab().document.path() {
            Some(_) => self.tab().document.display_name(),
            None => "Untitled.md".to_string(),
        };
        let tab_id = self.tab().id;
        let path = cx.prompt_for_new_path(&directory, Some(&suggested_name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.return_to_tab(tab_id, window, cx) {
                    // The save panel already asked before replacing a file.
                    this.save_to(path, false, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn prompt_export(&mut self, format: ExportFormat, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_task.is_some() || self.is_loading() {
            return;
        }
        let directory = self.default_directory();
        let stem = self
            .tab()
            .document
            .path()
            .and_then(Path::file_stem)
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string());
        let suggested_name = format!("{stem}.{}", format.extension());
        let tab_id = self.tab().id;
        let path = cx.prompt_for_new_path(&directory, Some(&suggested_name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.return_to_tab(tab_id, window, cx) {
                    this.export_to(format, path, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Export the text as it is now, set in the preview's typography, on a
    /// background thread.
    fn export_to(
        &mut self,
        format: ExportFormat,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.export_task.is_some() {
            return;
        }
        let markdown = self.tab().editor.read(cx).text().to_string();
        let title = self
            .tab()
            .document
            .path()
            .and_then(Path::file_stem)
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string());
        let base_dir = self
            .tab()
            .document
            .path()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let mut style = self.typography.read(cx).export_style(cx);
        #[cfg(target_os = "macos")]
        if let Some(paper) = export::pdf::default_paper() {
            style.paper = paper;
        }
        let run = cx.background_spawn({
            let path = path.clone();
            async move {
                let source = export::ExportSource {
                    markdown: &markdown,
                    title: &title,
                    base_dir: base_dir.as_deref(),
                };
                export::export(format, &source, &style, &path)
            }
        });
        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            this.update_in(cx, |this, window, cx| {
                this.export_task = None;
                let name = file_name(&path);
                let notification = match result {
                    Ok(()) => Notification::success(format!("Exported “{name}”.")),
                    Err(error) => Notification::error(format!(
                        "Couldn’t export “{name}”. {}",
                        sentence(&format!("{error:#}"))
                    )),
                };
                window.push_notification(notification, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Write the current text to `path` on a background thread.
    ///
    /// With `check`, a file another app wrote since the document last read
    /// or saved it is left alone; see [`Self::resolve_conflict`].
    fn save_to(&mut self, path: PathBuf, check: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let tab_id = self.tab().id;
        // Saving as a file another tab shows would leave two tabs on it.
        // A clean one closes once the save lands; edits in one stop the save.
        let mut replaced_tab = None;
        if self.tab().document.path() != Some(path.as_path())
            && let Ok(target) = std::fs::canonicalize(&path)
            && let Some(other) = self
                .tabs
                .iter()
                .find(|tab| tab.id != tab_id && tab.document.path() == Some(target.as_path()))
        {
            if other.document.is_dirty() {
                let name = file_name(&path);
                window.push_notification(
                    Notification::error(format!(
                        "Couldn’t save “{name}”. It is open in another tab with unsaved edits."
                    )),
                    cx,
                );
                return;
            }
            replaced_tab = Some(other.id);
        }
        // Only the document's own file has a stamp to compare. No other
        // save or read can change it while this save runs.
        let mut expected = self
            .tab()
            .document
            .disk_stamp()
            .filter(|_| check && self.tab().document.path() == Some(path.as_path()));
        // Compared before a fix is applied, so a save that stops at a
        // conflict leaves the text as it was.
        let disk_check = expected.map(|expected| {
            let path = path.clone();
            cx.background_spawn(async move { document_file::check_disk(&path, expected) })
        });
        let fix = self.fix_before_save(tab_id, &path, cx);
        let version = self.tab().text_version;
        self.save_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Some(disk_check) = disk_check {
                match disk_check.await {
                    Ok(DiskCheck::Changed(changed)) => {
                        this.update_in(cx, |this, window, cx| {
                            this.save_task = None;
                            this.resolve_conflict(tab_id, path, changed.stamp, window, cx);
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                    // Rewritten with the same contents: its stamp now.
                    Ok(DiskCheck::Unchanged(current)) => expected = Some(current),
                    // The write recreates a missing file, and reports an
                    // error reading it.
                    Ok(DiskCheck::Missing) | Err(_) => {}
                }
            }
            if let Some(fix) = fix {
                let fixed = fix.await;
                this.update_in(cx, |this, window, cx| {
                    this.apply_save_fix(tab_id, version, fixed, window, cx)
                })
                .ok();
            }
            // Read in an update of its own, once the fix's edit is recorded,
            // so the save marks the fixed text saved.
            let read = this.update(cx, |this, cx| {
                let tab = this.tabs.iter().find(|tab| tab.id == tab_id)?;
                let text = tab.editor.read(cx).text().clone();
                Some((tab.document.edit_revision(), text))
            });
            let Ok(Some((revision, text))) = read else {
                this.update(cx, |this, _| this.save_task = None).ok();
                return;
            };
            let write = cx.background_spawn({
                let path = path.clone();
                async move {
                    let stamp =
                        document_file::write_unless_changed(&path, &text.to_string(), expected)?;
                    Ok::<_, WriteError>((std::fs::canonicalize(path)?, stamp))
                }
            });
            let result = write.await;
            this.update_in(cx, |this, window, cx| {
                this.save_task = None;
                match result {
                    Ok((path, stamp)) => {
                        // Tabs cannot change while a save runs, but the
                        // saved tab is found by id all the same.
                        if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                            tab.document.record_save(path, revision, stamp);
                            tab.noticed_change = None;
                            let base_dir =
                                tab.document.path().and_then(Path::parent).map(Arc::from);
                            tab.preview
                                .update(cx, |preview, cx| preview.set_base_dir(base_dir, cx));
                        }
                        if let Some(ix) = replaced_tab
                            .and_then(|id| this.tabs.iter().position(|tab| tab.id == id))
                        {
                            this.remove_tab(ix, window, cx);
                        }
                        this.watch_open_files();
                        this.remember_session(cx);
                        this.update_window_title(window);
                        this.refresh_folder(&RefreshFolder, window, cx);
                    }
                    // Written by another app since the check above.
                    Err(WriteError::ChangedOnDisk) => {
                        this.resolve_conflict(tab_id, path, None, window, cx);
                    }
                    Err(WriteError::Io(error)) => {
                        let name = file_name(&path);
                        window.push_notification(
                            Notification::error(format!("Couldn’t save “{name}”. {error}.")),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn sync_tree_selection(&self, cx: &mut Context<Self>) {
        self.select_open_file_in_tree(true, cx);
    }

    /// Select the open document's row in the sidebar, scrolling it into
    /// view if `reveal`.
    fn select_open_file_in_tree(&self, reveal: bool, cx: &mut Context<Self>) {
        let id = self
            .tab()
            .document
            .path()
            .map(|path| SharedString::from(path.to_string_lossy().into_owned()));
        self.tree.update(cx, |tree, cx| {
            if let Some(id) = id {
                if reveal {
                    tree.reveal_item(&id, gpui_kit::ScrollStrategy::Center, cx);
                }
                tree.set_selected_index(tree.index_of(&id), cx);
            } else {
                tree.set_selected_index(None, cx);
            }
        });
    }

    /// Save the folder and file this window shows, so the next launch opens
    /// them again.
    ///
    /// A window still reading what it was asked to open waits: saving then
    /// would record an empty or half-open window if the app quit before the
    /// reads finish. Each read records the state once it ends.
    fn remember_session(&self, cx: &mut Context<Self>) {
        if self.load_task.is_some() || self.folder_task.is_some() {
            return;
        }
        let session = Session {
            folder: self.folder.clone(),
            file: self.tab().document.path().map(Path::to_path_buf),
        };
        crate::session_file::remember(session, cx);
    }

    fn is_busy(&self) -> bool {
        self.load_task.is_some() || self.save_task.is_some() || self.entry_task.is_some()
    }

    /// Follow a link to another note, as in Obsidian. The note beside the
    /// document comes first; failing that, the open folder is searched for
    /// it by name, off the main thread.
    fn open_linked_file(
        &mut self,
        action: &OpenLinkedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        // A relative path is a link from an unsaved document: it names no
        // file yet, only a note to look for.
        let heading = action.heading.clone();
        if action.path.is_absolute() && action.path.is_file() {
            self.open_linked_note(action.path.clone(), heading, window, cx);
            return;
        }
        let name = file_name(&action.link);
        let Some(folder) = self.folder.clone() else {
            Self::report_missing_note(&name, window, cx);
            return;
        };
        let link = action.link.clone();
        let search = cx.background_spawn(async move { find_note(&folder, &link) });
        cx.spawn_in(window, async move |this, cx| {
            let found = search.await;
            this.update_in(cx, |this, window, cx| match found {
                Some(path) => this.open_linked_note(path, heading, window, cx),
                None => Self::report_missing_note(&name, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show a linked note: a note already open comes forward; otherwise it
    /// replaces this tab, or opens in a new one when this tab has edits to
    /// keep. Then show the `heading` the link named, if any.
    fn open_linked_note(
        &mut self,
        path: PathBuf,
        heading: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.pending_heading = heading;
        if let Some(ix) = self.tab_index_of_path(&path) {
            self.activate_tab(ix, window, cx);
            self.reveal_pending_heading(window, cx);
            return;
        }
        if self.tab().document.is_dirty() {
            self.new_tab(&NewTab, window, cx);
        }
        self.open_path(path, window, cx);
    }

    fn report_missing_note(name: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(
            Notification::warning(format!("There is no note named “{name}” yet.")),
            cx,
        );
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || self.folder_task.is_some() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                this.update_in(cx, |this, window, cx| {
                    this.load_folder(path, true, None, window, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    /// Scan `path` into the sidebar tree. `reveal` shows a hidden sidebar:
    /// opening a folder should, but a refresh after a save should not.
    /// `select` is selected in place of the open document, if it is inside
    /// the folder: a folder just created.
    fn load_folder(
        &mut self,
        path: PathBuf,
        reveal: bool,
        select: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let select = select.or_else(|| self.folder_select.take());
        self.folder_select = select.clone();
        let scan = cx.background_spawn({
            let path = path.clone();
            async move {
                let path = std::fs::canonicalize(path)?;
                let entries = scan_folder(&path)?;
                let mut counts = HashMap::new();
                let total = entries
                    .iter()
                    .map(|entry| entry.count_files(&mut counts))
                    .sum();
                counts.insert(path.to_string_lossy().into_owned().into(), total);
                Ok::<_, std::io::Error>((path, entries, counts))
            }
        });
        self.folder_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = scan.await;
            this.update_in(cx, |this, window, cx| {
                this.folder_task = None;
                this.folder_select = None;
                match result {
                    Ok((path, entries, counts)) => {
                        this.folder_empty = entries.is_empty();
                        this.folder_file_counts = Rc::new(counts);
                        if this.folder.as_ref() != Some(&path) {
                            this.expanded_folders.clear();
                            // Only a newly opened folder: a refresh after
                            // each save would rewrite the list for nothing.
                            crate::recent_folders::record(&path, cx);
                        }
                        // Another folder may have opened since `select` was made.
                        let select = select.filter(|id| Path::new(id.as_ref()).starts_with(&path));
                        let active =
                            this.tab().document.path().map(|path| {
                                SharedString::from(path.to_string_lossy().into_owned())
                            });
                        this.discover_repository(path.clone(), cx);
                        this.folder = Some(path);
                        // A save or a refresh reads the folder again, and
                        // what it holds may have changed.
                        this.refresh_search(window, cx);
                        this.remember_session(cx);
                        this.sidebar_visible |= reveal;
                        this.tree.update(cx, |tree, cx| {
                            tree.set_items(
                                entries
                                    .into_iter()
                                    .map(|entry| entry.into_tree_item(&this.expanded_folders))
                                    .collect::<Vec<_>>(),
                                cx,
                            );
                            if let Some(id) = select.as_ref().or(active.as_ref()) {
                                tree.reveal_item(id, gpui_kit::ScrollStrategy::Center, cx);
                            }
                            // A folder is selected, so a new file lands in it.
                            // A file is only shown: selecting a file opens it,
                            // which could ask to discard the open document.
                            let entry =
                                |id: &SharedString| tree.index_of(id).and_then(|ix| tree.entry(ix));
                            let selected = select
                                .filter(|id| entry(id).is_some_and(TreeEntry::is_folder))
                                .or(active);
                            if let Some(id) = selected {
                                tree.set_selected_index(tree.index_of(&id), cx);
                            }
                        });
                        // A row renamed or removed on disk is gone from the
                        // new list: its stand-in name is done with, and a
                        // field editing it would edit nothing on screen.
                        let tree = this.tree.read(cx);
                        let listed = |id: &SharedString| tree.index_of(id).is_some();
                        let label_done = this
                            .renamed_label
                            .as_ref()
                            .is_some_and(|(id, _)| !listed(id));
                        let editing_gone = this
                            .renaming
                            .as_ref()
                            .is_some_and(|renaming| !listed(&renaming.id));
                        if label_done {
                            this.renamed_label = None;
                        }
                        if editing_gone {
                            this.end_rename(window, cx);
                        }
                    }
                    Err(error) => {
                        this.remember_session(cx);
                        window.push_notification(
                            Notification::error(format!(
                                "Couldn’t read folder “{}”. {error}",
                                path.display()
                            )),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn refresh_folder(&mut self, _: &RefreshFolder, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.folder.clone() {
            self.load_folder(path, false, None, window, cx);
        }
    }

    /// Where a new file or folder goes: into the selected folder, beside the
    /// selected file, or at the top of the open folder.
    fn target_directory(&self, cx: &gpui_kit::App) -> Option<PathBuf> {
        let folder = self.folder.as_ref()?;
        let directory = self
            .tree
            .read(cx)
            .selected_entry()
            .map(entry_directory)
            .unwrap_or_else(|| folder.clone());
        Some(directory)
    }

    /// The file or folder selected in the sidebar.
    fn selected_entry_path(&self, cx: &gpui_kit::App) -> Option<PathBuf> {
        self.selected_entry(cx).map(|(path, _)| path)
    }

    /// The file or folder selected in the sidebar, and whether it is a
    /// folder.
    fn selected_entry(&self, cx: &gpui_kit::App) -> Option<(PathBuf, bool)> {
        self.tree
            .read(cx)
            .selected_entry()
            .filter(|entry| !entry.is_disabled())
            .map(|entry| (PathBuf::from(entry.item().id.as_ref()), entry.is_folder()))
    }

    /// Ask for a new file's name, then create it and show it in the tab
    /// that asked, once any edits there may be discarded.
    fn prompt_create_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(directory) = self.target_directory(cx) else {
            return;
        };
        let tab_id = self.tab().id;
        let path = cx.prompt_for_new_path(&directory, Some("Untitled.md"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut path))) = path.await else {
                return;
            };
            if !is_markdown(&path) {
                let mut name = path.as_os_str().to_os_string();
                name.push(".md");
                path = name.into();
            }
            this.update_in(cx, |this, window, cx| {
                if this.return_to_tab(tab_id, window, cx) {
                    this.confirm_discard(window, cx, move |this, window, cx| {
                        this.create_file(path.clone(), window, cx);
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    /// Create an empty file at `path` and show it.
    fn create_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let create = cx.background_spawn({
            let path = path.clone();
            async move {
                let stamp = document_file::create_new(&path)?;
                std::fs::canonicalize(path).map(|path| (path, stamp))
            }
        });
        self.set_editor_readonly(true, cx);
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            this.update_in(cx, |this, window, cx| {
                this.load_task = None;
                this.set_editor_readonly(false, cx);
                match result {
                    Ok((path, stamp)) => {
                        this.show_document(DocumentFile::saved(path, stamp), "", window, cx);
                        this.refresh_folder(&RefreshFolder, window, cx);
                    }
                    Err(error) => window.push_notification(
                        Notification::error(format!(
                            "Couldn’t create “{}”. {error}",
                            path.display()
                        )),
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Ask for a name, then create the folder where a new file would go.
    fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        let Some(directory) = self.target_directory(cx) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Folder name"));
        // The name is checked as typed, but only after the first attempt to
        // create, so an empty field does not open with an error.
        let attempted = Rc::new(Cell::new(false));
        let this = cx.weak_entity();
        // The path from the open folder, so two folders with one name differ.
        let location: SharedString = format!(
            "In {}",
            self.folder
                .as_deref()
                .and_then(|folder| {
                    let relative = directory.strip_prefix(folder).ok()?;
                    let parts = std::iter::once(file_name(folder)).chain(
                        relative
                            .components()
                            .map(|part| part.as_os_str().to_string_lossy().into_owned()),
                    );
                    Some(parts.collect::<Vec<_>>().join(" / "))
                })
                .unwrap_or_else(|| file_name(&directory))
        )
        .into();
        window.open_dialog(cx, {
            let input = input.clone();
            move |dialog, window, cx| {
                let name = input.read(cx).value().trim().to_string();
                let error = name_problem(&directory, &name).filter(|_| attempted.get());
                let theme = cx.theme();
                let (muted, danger) = (theme.muted_foreground, theme.danger);
                let on_ok = {
                    let input = input.clone();
                    let attempted = attempted.clone();
                    let this = this.clone();
                    let directory = directory.clone();
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                        let name = input.read(cx).value().trim().to_string();
                        if name_problem(&directory, &name).is_some() {
                            attempted.set(true);
                            window.refresh();
                            return false;
                        }
                        this.update(cx, |this, cx| {
                            this.create_folder(directory.join(name), window, cx)
                        })
                        .ok();
                        true
                    }
                };
                dialog
                    .title("New Folder")
                    .w(window.rem_size() * 22.)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            // The field's 3 px focus ring is drawn outside its
                            // border, and the dialog body clips at its top edge.
                            .pt_1()
                            .child(Input::new(&input))
                            .child(
                                div()
                                    .min_w_0()
                                    // A long path may shorten; an error may not.
                                    .when(error.is_none(), |this| this.truncate())
                                    .text_xs()
                                    .text_color(if error.is_some() { danger } else { muted })
                                    .child(error.unwrap_or_else(|| location.clone())),
                            ),
                    )
                    .footer(
                        DialogFooter::new()
                            .gap_2()
                            .child(
                                DialogClose::new()
                                    .child(Button::new("cancel").label("Cancel").outline()),
                            )
                            .child(
                                DialogAction::new()
                                    .child(Button::new("create-folder").label("Create").primary()),
                            ),
                    )
                    .on_ok(on_ok)
            }
        });
        // The dialog takes focus as it opens; hand it to the field.
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Create the folder on a background thread, then show it selected and
    /// open in the tree, so a new file lands inside it.
    fn create_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let create = cx.background_spawn({
            let path = path.clone();
            async move {
                std::fs::create_dir(&path)?;
                std::fs::canonicalize(path)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = create.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(path) => {
                    let id = SharedString::from(path.to_string_lossy().into_owned());
                    this.expanded_folders.insert(id.clone());
                    if let Some(folder) = this.folder.clone() {
                        this.load_folder(folder, false, Some(id), window, cx);
                    }
                }
                Err(error) => window.push_notification(
                    Notification::error(format!(
                        "Couldn’t create “{}”. {}",
                        file_name(&path),
                        sentence(&error.to_string())
                    )),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// Remember `path` to paste. Only the path is kept, as in Finder.
    fn set_copied_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.copied_entry = Some(path);
        cx.notify();
    }

    fn paste_into(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(source) = self.copied_entry.clone() {
            self.copy_into(source, directory, "paste", window, cx);
        }
    }

    /// Copy `path` beside itself.
    fn duplicate(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(directory) = path.parent().map(Path::to_path_buf) {
            self.copy_into(path, directory, "duplicate", window, cx);
        }
    }

    /// Copy `source` into `directory` on a background thread, then show the
    /// copy in the tree. The copy is taken from disk: edits not yet saved
    /// stay in the open document.
    fn copy_into(
        &mut self,
        source: PathBuf,
        directory: PathBuf,
        verb: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let copy = cx.background_spawn({
            let source = source.clone();
            async move { copy_entry(&source, &directory) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = copy.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(path) => {
                    let id = SharedString::from(path.to_string_lossy().into_owned());
                    if let Some(folder) = this.folder.clone() {
                        this.load_folder(folder, false, Some(id), window, cx);
                    }
                }
                Err(error) => window.push_notification(
                    Notification::error(format!(
                        "Couldn’t {verb} “{}”. {}",
                        file_name(&source),
                        sentence(&error.to_string())
                    )),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    fn copy_selected_entry(&mut self, _: &CopyEntry, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_entry_path(cx) {
            self.set_copied_entry(path, cx);
        }
    }

    /// Paste where a new file would go.
    fn paste_entry(&mut self, _: &PasteEntry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(directory) = self.target_directory(cx) {
            self.paste_into(directory, window, cx);
        }
    }

    fn duplicate_selected_entry(
        &mut self,
        _: &DuplicateEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = self.selected_entry_path(cx) {
            self.duplicate(path, window, cx);
        }
    }

    fn copy_selected_entry_path(
        &mut self,
        _: &CopyEntryPath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = self.selected_entry_path(cx) {
            copy_path(&path, cx);
        }
    }

    fn reveal_selected_entry(&mut self, _: &RevealEntry, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_entry_path(cx) {
            cx.reveal_path(&path);
        }
    }

    fn rename_selected_entry(
        &mut self,
        _: &RenameEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((path, is_dir)) = self.selected_entry(cx) {
            self.start_rename(path, is_dir, window, cx);
        }
    }

    /// Edit the name of `path` in its sidebar row. Enter or a click
    /// elsewhere renames it; Escape keeps the old name.
    fn start_rename(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = SharedString::from(path.to_string_lossy().into_owned());
        // A menu opened before a rename of the folder around it names a row
        // that is gone.
        if self.is_busy() || self.tree.read(cx).index_of(&id).is_none() {
            return;
        }
        // A name being edited in another row is kept, as a click away would.
        self.commit_rename(false, window, cx);
        let name = file_name(&path);
        let (stem, extension) = if is_dir || !is_markdown(&path) {
            (name, None)
        } else {
            split_extension(&name)
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(stem));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_rename(true, window, cx),
                InputEvent::Blur => this.commit_rename(false, window, cx),
                _ => {}
            },
        );
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some(Renaming {
            id,
            path,
            is_dir,
            extension,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Rename the entry being edited to the name in its field, on a
    /// background thread. A name that cannot be used is reported; after
    /// Enter, `keep_editing`, the field stays so it can be fixed, and after a
    /// click away the old name stays.
    fn commit_rename(&mut self, keep_editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.as_ref() else {
            return;
        };
        let name = renaming.new_name(cx);
        // An emptied field takes nothing back, as in Finder.
        if name.is_empty() || name == file_name(&renaming.path) {
            self.end_rename(window, cx);
            return;
        }
        let problem = if self.is_busy() {
            Some("A file is still being opened or saved. Try again in a moment.".into())
        } else {
            rename_problem(&renaming.path, &name, renaming.is_dir)
        };
        if let Some(problem) = problem {
            window.push_notification(Notification::warning(problem), cx);
            if !keep_editing {
                self.end_rename(window, cx);
            }
            return;
        }
        let Some(renaming) = self.end_rename(window, cx) else {
            return;
        };
        // The full name: the row drops `.md` and mutes an attachment's
        // extension as it draws it.
        self.renamed_label = Some((renaming.id, name.clone().into()));
        let from = renaming.path;
        let rename = cx.background_spawn({
            let from = from.clone();
            async move { rename_entry(&from, &name) }
        });
        self.entry_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = rename.await;
            this.update_in(cx, |this, window, cx| {
                this.entry_task = None;
                match result {
                    Ok(to) => this.follow_rename(&from, to, window, cx),
                    Err(error) => {
                        this.renamed_label = None;
                        window.push_notification(
                            Notification::error(format!(
                                "Couldn’t rename “{}”. {}",
                                file_name(&from),
                                sentence(&error.to_string())
                            )),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Stop editing a name and return what was being edited. The tree gets
    /// focus back if the field had it, so the arrows work again; after a
    /// click away, focus stays where it went.
    fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Renaming> {
        let renaming = self.renaming.take()?;
        if renaming.input.read(cx).focus_handle(cx).is_focused(window) {
            self.tree.update(cx, |tree, cx| tree.focus(window, cx));
        }
        cx.notify();
        Some(renaming)
    }

    /// Point everything that named the renamed entry, or anything inside
    /// it, at its new path: open tabs keep their edits and save there.
    fn follow_rename(
        &mut self,
        from: &Path,
        to: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = |path: &Path| renamed_path(path, from, &to);
        for tab in &mut self.tabs {
            if let Some(path) = tab.document.path().and_then(moved) {
                let base_dir = path.parent().map(Arc::from);
                tab.document.moved_to(path);
                tab.preview
                    .update(cx, |preview, cx| preview.set_base_dir(base_dir, cx));
            }
        }
        let id = |path: &Path| SharedString::from(path.to_string_lossy().into_owned());
        self.expanded_folders = std::mem::take(&mut self.expanded_folders)
            .into_iter()
            .map(|folder| moved(Path::new(folder.as_ref())).map_or(folder, |path| id(&path)))
            .collect();
        if let Some(path) = self.copied_entry.as_deref().and_then(moved) {
            self.copied_entry = Some(path);
        }
        self.watch_open_files();
        self.remember_session(cx);
        self.update_window_title(window);
        if let Some(folder) = self.folder.clone() {
            self.load_folder(folder, false, Some(id(&to)), window, cx);
        }
    }

    fn trash_selected_entry(
        &mut self,
        _: &TrashEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((path, is_dir)) = self.selected_entry(cx) {
            self.confirm_trash(path, is_dir, window, cx);
        }
    }

    /// Ask, then move `path` to the Trash. Neon cannot undo the move, so it
    /// asks first, as VS Code and Obsidian do, and says what goes with it:
    /// a folder's unlisted files, and edits not yet saved.
    fn confirm_trash(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title: SharedString = format!("Move “{}” to the Trash?", file_name(&path)).into();
        let mut description = if is_dir {
            "Everything in it goes too, including files the sidebar doesn’t list. You can \
             restore it from the Trash in Finder."
        } else {
            "You can restore it from the Trash in Finder."
        }
        .to_string();
        let edited: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| tab.document.is_dirty() && shows_entry(tab, &path))
            .map(|tab| tab.document.display_name())
            .collect();
        match edited.as_slice() {
            [] => {}
            [name] => description += &format!(" Unsaved edits to “{name}” will be lost."),
            _ => {
                description +=
                    &format!(" Unsaved edits to {} documents will be lost.", edited.len())
            }
        }
        self.confirm_removal(path, false, title, description.into(), window, cx);
    }

    /// Ask to delete `path` for good, after its volume turned out to have no
    /// Trash, as Finder does.
    fn confirm_delete(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Delete “{}” immediately?", file_name(&path)).into();
        let description = "Its volume has no Trash, so it can’t be restored. You can’t undo \
                           this."
            .into();
        self.confirm_removal(path, true, title, description, window, cx);
    }

    /// Ask with `title` and `description`, then remove `path`; see
    /// [`Self::remove_entry`].
    fn confirm_removal(
        &mut self,
        path: PathBuf,
        permanently: bool,
        title: SharedString,
        description: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, path) = (this.clone(), path.clone());
            alert
                .title(title.clone())
                .description(description.clone())
                .confirm()
                .ok_text(if permanently {
                    "Delete"
                } else {
                    "Move to Trash"
                })
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.remove_entry(path.clone(), permanently, window, cx)
                    })
                    .ok();
                    true
                })
        });
    }

    /// Move `path` to the Trash, or delete it if `permanently`, on a
    /// background thread, then close what showed it.
    fn remove_entry(
        &mut self,
        path: PathBuf,
        permanently: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            window.push_notification(
                Notification::warning(
                    "A file is still being opened or saved. Try again in a moment.",
                ),
                cx,
            );
            return;
        }
        let remove = cx.background_spawn({
            let path = path.clone();
            async move {
                if permanently {
                    delete_entry(&path)
                } else {
                    trash_entry(&path)
                }
            }
        });
        self.entry_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = remove.await;
            this.update_in(cx, |this, window, cx| {
                this.entry_task = None;
                match result {
                    Ok(()) => this.forget_removed(&path, window, cx),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::Unsupported && !permanently =>
                    {
                        this.confirm_delete(path, window, cx)
                    }
                    Err(error) => {
                        // Gone already, say in Finder: drop its stale row.
                        if error.kind() == std::io::ErrorKind::NotFound {
                            this.refresh_folder(&RefreshFolder, window, cx);
                        }
                        let name = file_name(&path);
                        let failed = if permanently {
                            format!("Couldn’t delete “{name}”.")
                        } else {
                            format!("Couldn’t move “{name}” to the Trash.")
                        };
                        window.push_notification(
                            Notification::error(format!(
                                "{failed} {}",
                                sentence(&error.to_string())
                            )),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Close the tabs that showed the removed `path` or anything inside it,
    /// and forget it in the sidebar. A window's last tab is emptied instead.
    fn forget_removed(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let mut closed_any = false;
        while let Some(ix) = self.tabs.iter().position(|tab| shows_entry(tab, path)) {
            if self.tabs.len() > 1 {
                self.remove_tab(ix, window, cx);
            } else {
                self.show_document(DocumentFile::default(), "", window, cx);
            }
            closed_any = true;
        }
        // Showing another tab focuses its editor; the sidebar the command
        // came from keeps focus, so the arrows go on from there.
        if closed_any {
            self.tree.update(cx, |tree, cx| tree.focus(window, cx));
        }
        self.expanded_folders
            .retain(|folder| !Path::new(folder.as_ref()).starts_with(path));
        if self
            .copied_entry
            .as_deref()
            .is_some_and(|copied| copied.starts_with(path))
        {
            self.copied_entry = None;
        }
        self.refresh_folder(&RefreshFolder, window, cx);
    }

    /// Start the next list item when Enter ends one in the editor, in place of
    /// the editor's plain newline.
    fn continue_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.tab().editor.read(cx);
        if self.is_loading()
            || !editor.focus_handle(cx).is_focused(window)
            || self.slash_menu_shown(window, cx)
        {
            return;
        }
        let selection = editor.selected_range();
        if !selection.is_empty() {
            return;
        }
        let Some((range, text)) = list_continuation::on_enter(editor.text(), selection.start)
        else {
            return;
        };
        cx.stop_propagation();
        self.tab().editor.update(cx, |editor, cx| {
            editor.set_selected_range(range, cx);
            editor.replace(text, window, cx);
        });
    }

    /// Whether the editor's cursor sits on a list item, where Tab and
    /// Shift+Tab indent the whole item instead of inserting spaces.
    fn on_list_item(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        let editor = self.tab().editor.read(cx);
        let selection = editor.selected_range();
        !self.is_loading()
            && editor.focus_handle(cx).is_focused(window)
            && !self.slash_menu_shown(window, cx)
            && selection.is_empty()
            && list_continuation::is_list_item(editor.text(), selection.start)
    }

    /// Toggle bold or italic markers on the editor's selection.
    fn toggle_style(&mut self, style: Style, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.tab().editor.read(cx);
        if self.is_loading() || !editor.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(edit) =
            inline_format::toggle_in_rope(editor.text(), editor.selected_range(), style)
        else {
            return;
        };
        self.tab().editor.update(cx, |editor, cx| {
            editor.set_selected_range(edit.range, cx);
            editor.replace(edit.text, window, cx);
            editor.set_selected_range(edit.selection, cx);
        });
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        // Zen hides the sidebar; asking for it leaves Zen and shows it.
        if self.zen.is_some() {
            self.exit_zen(window, cx);
            self.sidebar_visible = true;
            cx.notify();
            return;
        }
        self.sidebar_visible = !self.sidebar_visible;
        if !self.sidebar_visible {
            self.focus_content(window, cx);
        }
        self.catch_up_search(window, cx);
        cx.notify();
    }

    fn toggle_line_numbers(
        &mut self,
        _: &ToggleLineNumbers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_line_numbers(!self.line_numbers, window, cx);
    }

    fn set_line_numbers(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.line_numbers = visible;
        // Zen keeps them hidden until it ends.
        let shown = visible && self.zen.is_none();
        for tab in &self.tabs {
            tab.editor
                .update(cx, |editor, cx| editor.set_line_number(shown, window, cx));
        }
        // The Editor layout's column makes room for the gutter.
        cx.notify();
    }

    fn toggle_relative_line_numbers(
        &mut self,
        _: &ToggleRelativeLineNumbers,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.relative_line_numbers = !self.relative_line_numbers;
        self.sync_relative_line_numbers(cx);
    }

    /// Bring every tab's line numbers in line with the window's relative
    /// setting and each pane's Vim mode.
    fn sync_relative_line_numbers(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            self.sync_tab_relative_line_numbers(tab, cx);
        }
    }

    /// Relative numbers help aim counted motions such as `5j`, which Insert
    /// mode doesn't take, so with that option on, Insert mode shows the
    /// absolute numbers instead, as Zed's `vim.toggle_relative_line_numbers`.
    fn sync_tab_relative_line_numbers(&self, tab: &DocumentTab, cx: &mut Context<Self>) {
        let absolute = crate::settings_file::absolute_line_numbers_in_insert(cx)
            && tab.editor_pane.read(cx).in_insert_mode();
        let relative = self.relative_line_numbers && !absolute;
        tab.editor.update(cx, |editor, cx| {
            editor.set_relative_line_number(relative, cx)
        });
    }

    fn set_readable_line_length(&mut self, readable: bool, cx: &mut Context<Self>) {
        self.readable_line_length = readable;
        for tab in &self.tabs {
            tab.preview.update(cx, |preview, cx| {
                preview.set_readable_line_length(readable, cx)
            });
        }
        // The Editor layout's column.
        cx.notify();
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        self.typography
            .update(cx, |typography, cx| typography.zoom(1, window, cx));
    }

    fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        self.typography
            .update(cx, |typography, cx| typography.zoom(-1, window, cx));
    }

    fn reset_zoom(&mut self, _: &ResetZoom, window: &mut Window, cx: &mut Context<Self>) {
        self.typography
            .update(cx, |typography, cx| typography.reset_sizes(window, cx));
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.set_settings_open(true, window, cx);
    }

    fn close_settings(&mut self, _: &CloseSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.set_settings_open(false, window, cx);
    }

    fn set_settings_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open == open {
            return;
        }
        self.settings_open = open;
        self.settings
            .update(cx, |settings, cx| settings.set_open(open, window, cx));
        self.sync_previews(cx);
        // Move focus now: the pane that held it is not rendered next frame,
        // and keys sent to it would not reach the workspace.
        self.focus_content(window, cx);
        cx.notify();
    }

    /// The folder sidebar. It runs the full height of the window on the
    /// chrome surface, with the window controls in its top row, so the
    /// document sheet beside it is the only raised region.
    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let switch = self.render_sidebar_switch(cx);
        let recent_folders = self
            .folder
            .is_none()
            .then(|| self.render_recent_folders(window, cx));
        // Changes and History replace the folder's header and tree.
        let git_view = match self.sidebar_view {
            SidebarView::Files => None,
            SidebarView::Outline => Some(self.outline.clone().into_any_element()),
            SidebarView::Search => Some(self.render_search(window, cx)),
            _ if !self.has_repository() => None,
            SidebarView::Changes => Some(self.render_changes(window, cx)),
            SidebarView::History => Some(self.render_history(window, cx)),
        };
        let theme = cx.theme();
        let active = self
            .tab()
            .document
            .path()
            .map(|path| path.to_string_lossy().into_owned());
        let reading = self.folder_task.is_some();
        let can_open_folder = !reading && !self.is_busy();
        let can_paste = self.copied_entry.is_some();

        // The window controls' row. It matches the sheet's margin, header
        // and margin, so the controls and this toggle share the header's
        // center line.
        let controls_row = div().id("sidebar-title-bar").child(
            TitleBar::new()
                .h(window.rem_size() * (2. * SHEET_INSET_REMS + SHEET_HEADER_REMS))
                .bg(theme.sidebar)
                .border_color(gpui_kit::transparent_black())
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .justify_end()
                        .pr(window.rem_size() * SIDEBAR_CONTROLS_INSET_REMS)
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1()
                                .child(switch)
                                .child(sidebar_toggle(true, cx))
                                .child(self.measure_sidebar_controls(cx)),
                        ),
                ),
        );
        if let Some(view) = git_view {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .bg(theme.sidebar)
                .text_color(theme.sidebar_foreground)
                .child(controls_row)
                .child(view)
                .into_any_element();
        }

        let hover_bg = theme.sidebar_accent;
        let header = self.folder.as_deref().map(|folder| {
            let total = self
                .folder_file_counts
                .get(folder.to_string_lossy().as_ref())
                .copied()
                .unwrap_or_default();
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .h_8()
                .mx_2()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .text_sm()
                        .child(
                            // The folder's name opens the others, as the
                            // vault name does in Obsidian. Not a Button: a
                            // long name has to shrink and truncate, and a
                            // Button keeps its content's width.
                            div()
                                .id("switch-folder")
                                .flex()
                                .flex_shrink(1.)
                                .min_w_0()
                                .items_center()
                                .gap_0p5()
                                .h_6()
                                // The name starts where rows' icons do.
                                .px_1()
                                .rounded(theme.radius)
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover_bg))
                                .role(gpui_kit::Role::Button)
                                .aria_label(format!("{}, Switch folder…", file_name(folder)))
                                .tooltip(|window, cx| {
                                    Tooltip::new("Switch folder…")
                                        .action(&SwitchFolder, Some(KEY_CONTEXT))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_folder(&SwitchFolder, window, cx)
                                }))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(file_name(folder)),
                                )
                                .child(
                                    Icon::new(IconName::ChevronDown)
                                        .xsmall()
                                        .flex_none()
                                        .text_color(theme.muted_foreground),
                                ),
                        )
                        .when(total > 0 && !reading, |this| {
                            let label = SharedString::from(format!(
                                "{} Markdown {}",
                                format_count(total),
                                if total == 1 { "file" } else { "files" }
                            ));
                            this.child(
                                div()
                                    .id("folder-file-count")
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .aria_label(label.clone())
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(label.clone()).build(window, cx)
                                    })
                                    .child(format_count(total)),
                            )
                        }),
                )
                .when(reading, |this| {
                    this.child(Spinner::new().xsmall().color(theme.muted_foreground))
                })
                .child(
                    Button::new("new-file")
                        .small()
                        .ghost()
                        .icon(AssetIcon::FilePlus)
                        .accessibility_label("New file…")
                        .tooltip_with_action("New file…", &NewFile, Some(KEY_CONTEXT))
                        .disabled(self.is_busy())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.new_file(&NewFile, window, cx)),
                        ),
                )
                .child(
                    Button::new("new-folder")
                        .small()
                        .ghost()
                        .icon(AssetIcon::FolderPlus)
                        .accessibility_label("New folder…")
                        .tooltip_with_action("New folder…", &NewFolder, Some(KEY_CONTEXT))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_folder(&NewFolder, window, cx)
                        })),
                )
                .child(
                    Button::new("folder-actions")
                        .small()
                        .ghost()
                        .icon(IconName::Ellipsis)
                        .accessibility_label("Folder actions")
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                            menu.menu("New Folder…", Box::new(NewFolder))
                                .menu_with_disabled("Paste", Box::new(PasteEntry), !can_paste)
                                .separator()
                                .menu_with_disabled(
                                    "Open Folder…",
                                    Box::new(OpenFolder),
                                    !can_open_folder,
                                )
                                .menu("Switch Folder…", Box::new(SwitchFolder))
                                .menu_with_disabled(
                                    "Refresh Folder",
                                    Box::new(RefreshFolder),
                                    reading,
                                )
                        }),
                )
        });

        let body = if self.folder.is_none() && reading {
            Empty::new()
                .flex_none()
                .justify_start()
                .px_4()
                .pt_10()
                .header(
                    EmptyHeader::new()
                        .media(EmptyMedia::new().child(Spinner::new().small()))
                        .title(EmptyTitle::new().child("Opening folder…")),
                )
                .into_any_element()
        } else if self.folder.is_none() {
            sidebar_empty_state(
                IconName::FolderOpen,
                "No folder open",
                "Open a folder to browse its Markdown files here.",
            )
            .child(
                Button::new("open-folder-empty")
                    .small()
                    .outline()
                    .icon(IconName::FolderOpen)
                    .label("Open Folder…")
                    .tooltip_with_action("Open folder…", &OpenFolder, Some(KEY_CONTEXT))
                    .disabled(!can_open_folder)
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open_folder(&OpenFolder, window, cx)
                        }),
                    ),
            )
            .children(recent_folders)
            .into_any_element()
        } else if self.folder_empty && !reading {
            sidebar_empty_state(
                IconName::FileText,
                "No Markdown files",
                "Files ending in .md in this folder appear here.",
            )
            // One next step: two buttons do not fit the sidebar's width,
            // and New Folder sits in the header just above.
            .child(
                Button::new("new-file-empty")
                    .small()
                    .outline()
                    .icon(AssetIcon::FilePlus)
                    .label("New File…")
                    .tooltip_with_action("New file…", &NewFile, Some(KEY_CONTEXT))
                    .disabled(self.is_busy())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.new_file(&NewFile, window, cx)),
                    ),
            )
            .into_any_element()
        } else {
            let muted = theme.muted_foreground;
            // Row icons sit a step below muted text, so the names lead and
            // the column of icons stays in the background.
            let faint = muted.opacity(0.75);
            let guide = theme.sidebar_border;
            let row_radius = theme.radius;
            // A press on a row marks itself here before the press reaches
            // the space around the rows, which clears the selection so new
            // files and folders go to the top of the open folder.
            let row_pressed = Rc::new(Cell::new(false));
            let tree_press = self.tree_press.clone();
            let tree = self.tree.clone();
            let workspace = cx.weak_entity();
            let row_workspace = workspace.clone();
            let renaming = self
                .renaming
                .as_ref()
                .map(|renaming| (renaming.id.clone(), renaming.input.clone()));
            let renamed_label = self.renamed_label.clone();
            div()
                .id("folder-tree")
                .flex_1()
                .min_h_0()
                .pt_1()
                // A press that ends anywhere but in a click on its row
                // picked nothing, so the open document's row is selected
                // again. A click clears the press first.
                .on_mouse_up(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.end_tree_press(cx)),
                )
                .on_mouse_up_out(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.end_tree_press(cx)),
                )
                // Edit > Copy and Paste act on the tree while it has focus.
                .on_action(cx.listener(|this, _: &input::Copy, window, cx| {
                    this.copy_selected_entry(&CopyEntry, window, cx)
                }))
                .on_action(cx.listener(|this, _: &input::Paste, window, cx| {
                    this.paste_entry(&PasteEntry, window, cx)
                }))
                .on_mouse_down(gpui_kit::MouseButton::Left, {
                    let row_pressed = row_pressed.clone();
                    cx.listener(move |this, _, _, cx| {
                        if !row_pressed.replace(false) {
                            this.tree
                                .update(cx, |tree, cx| tree.set_selected_index(None, cx));
                        }
                    })
                })
                .child(
                    Tree::new(&self.tree, move |_, entry, selected, window, _| {
                        let item = entry.item();
                        let rem = window.rem_size();
                        let is_active = active.as_deref() == Some(item.id.as_ref());
                        // The field that edits this row's name, while it does.
                        let editing = renaming
                            .as_ref()
                            .filter(|(id, _)| *id == item.id)
                            .map(|(_, input)| input.clone());
                        // Folders carry a chevron; every row also carries a
                        // folder or note icon, as in Finder, so a note at the
                        // end of a folder reads apart from its sibling folders.
                        let chevron = (entry.is_folder() && !entry.is_disabled()).then(|| {
                            if entry.is_expanded() {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            }
                        });
                        let kind_icon = if entry.is_disabled() {
                            None
                        } else if entry.is_folder() {
                            Some(AssetIcon::Folder)
                        } else if is_markdown(Path::new(item.id.as_ref())) {
                            Some(AssetIcon::FileText)
                        } else {
                            Some(AssetIcon::File)
                        };
                        // Notes go without `.md`. An attachment keeps its
                        // extension, muted, so `photo.png` reads apart from
                        // a note named `photo`, and stays in sight when a
                        // long name is cut short.
                        let label = match &renamed_label {
                            Some((id, label)) if *id == item.id => label.as_ref(),
                            _ => item.label.as_ref(),
                        };
                        let (name, extension) = match split_extension(label) {
                            (stem, Some(extension))
                                if !entry.is_folder() && !entry.is_disabled() =>
                            {
                                if is_markdown(Path::new(label)) {
                                    (stem, None)
                                } else {
                                    (stem, Some(extension))
                                }
                            }
                            _ => (label.to_string(), None),
                        };
                        // A dragged note goes by its name alone, as its
                        // row shows it.
                        let stem = match &extension {
                            Some(extension) => format!("{name}{extension}"),
                            None => name.clone(),
                        };
                        // One slot per ancestor, each with a hairline under that
                        // ancestor's chevron, so a nested row reads as a branch.
                        let guides = (0..entry.depth()).map(|_| {
                            div()
                                .flex_none()
                                .w(rem * 1.25)
                                .h_7()
                                .pl(rem * 0.5)
                                .child(div().w(gpui_kit::px(1.)).h_full().bg(guide))
                        });
                        // A folder's placeholder row, such as "Empty", cannot be
                        // selected; a press on it selects the folder, where a new
                        // file would go.
                        let select_folder = entry.is_disabled().then(|| {
                            let folder = Path::new(item.id.as_ref()).parent().map(|path| {
                                SharedString::from(path.to_string_lossy().into_owned())
                            });
                            let tree = tree.clone();
                            let row_pressed = row_pressed.clone();
                            move |_: &gpui_kit::MouseDownEvent,
                                  _: &mut Window,
                                  cx: &mut gpui_kit::App| {
                                row_pressed.set(true);
                                tree.update(cx, |tree, cx| {
                                    let ix =
                                        folder.as_ref().and_then(|folder| tree.index_of(folder));
                                    tree.set_selected_index(ix, cx);
                                });
                            }
                        });
                        let row_pressed = row_pressed.clone();
                        let is_file = !entry.is_folder() && !entry.is_disabled();
                        let tree_press = tree_press.clone();
                        // A file opens on the click, or goes to a pane when
                        // dragged onto the sheet.
                        let open_file = {
                            let workspace = row_workspace.clone();
                            let path = PathBuf::from(item.id.as_ref());
                            move |_: &gpui_kit::ClickEvent,
                                  window: &mut Window,
                                  cx: &mut gpui_kit::App| {
                                workspace
                                    .update(cx, |this, cx| {
                                        this.tree_press.set(false);
                                        this.open_entry(path.clone(), window, cx);
                                    })
                                    .ok();
                            }
                        };
                        let dragged = DraggedFile {
                            path: PathBuf::from(item.id.as_ref()),
                            name: SharedString::from(stem),
                            press_offset: gpui_kit::Point::default(),
                        };
                        // A right-click focuses the tree, so the row's menu shows
                        // the tree's shortcuts and they work once it closes.
                        let focus_tree = {
                            let tree = tree.clone();
                            move |_: &gpui_kit::MouseDownEvent,
                                  window: &mut Window,
                                  cx: &mut gpui_kit::App| {
                                tree.update(cx, |tree, cx| tree.focus(window, cx));
                            }
                        };
                        ListItem::new(item.id.clone())
                            .on_mouse_down(gpui_kit::MouseButton::Left, {
                                let tree_press = tree_press.clone();
                                move |_, _, _| {
                                    row_pressed.set(true);
                                    tree_press.set(is_file);
                                }
                            })
                            .on_mouse_down(gpui_kit::MouseButton::Right, focus_tree)
                            .when(is_file && editing.is_none(), |this| {
                                this.on_click(open_file).on_drag(dragged, {
                                    let workspace = row_workspace.clone();
                                    move |file, press_offset, _, cx| {
                                        tree_press.set(false);
                                        // The press selected the row; a drag
                                        // is not a pick, so the selection
                                        // goes back to the open document
                                        // rather than opening this file here.
                                        // In place: scrolling would move the
                                        // tree under the pointer.
                                        workspace
                                            .update(cx, |this, cx| {
                                                this.dragging_file.set(file_kind(&file.path));
                                                this.select_open_file_in_tree(false, cx);
                                                cx.notify();
                                            })
                                            .ok();
                                        cx.new(|_| DraggedFile {
                                            press_offset,
                                            ..file.clone()
                                        })
                                    }
                                })
                            })
                            .h_7()
                            .mx_2()
                            .px_0()
                            .py_0()
                            .pl(rem * 0.25)
                            .pr_2()
                            .rounded(row_radius)
                            .text_sm()
                            .accessibility_label(item.label.clone())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .w_full()
                                    .min_w_0()
                                    .when_some(select_folder, |this, select_folder| {
                                        this.on_mouse_down(
                                            gpui_kit::MouseButton::Left,
                                            select_folder,
                                        )
                                    })
                                    .children(guides)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            // Fixed slots keep labels on one spine
                                            // whether or not a row has a chevron.
                                            .child(icon_slot().text_color(muted).children(
                                                chevron.map(|chevron| {
                                                    gpui_kit::component::Icon::new(chevron).xsmall()
                                                }),
                                            ))
                                            .children(kind_icon.map(|icon| {
                                                icon_slot()
                                                    .text_color(if selected {
                                                        muted
                                                    } else {
                                                        faint
                                                    })
                                                    .child(
                                                        gpui_kit::component::Icon::new(icon)
                                                            .small(),
                                                    )
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    // Name sits a little apart from
                                                    // its icon, as a label from its
                                                    // control.
                                                    .when(kind_icon.is_some(), |row| {
                                                        row.pl(rem * 0.125)
                                                    })
                                                    .when(is_active, |row| {
                                                        row.font_weight(FontWeight::MEDIUM)
                                                    })
                                                    .when(entry.is_disabled(), |row| {
                                                        row.text_color(muted)
                                                    })
                                                    .child(match editing {
                                                        Some(input) => div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            // Presses in the field are its
                                                            // own: the row would open the
                                                            // file, fold the folder or show
                                                            // its menu.
                                                            .on_any_mouse_down(|_, _, cx| {
                                                                cx.stop_propagation()
                                                            })
                                                            .on_action({
                                                                let workspace =
                                                                    row_workspace.clone();
                                                                move |_: &Escape, window, cx| {
                                                                    workspace
                                                                        .update(cx, |this, cx| {
                                                                            this.end_rename(
                                                                                window, cx,
                                                                            );
                                                                        })
                                                                        .ok();
                                                                }
                                                            })
                                                            // Small sets the row's text
                                                            // size; XSmall sets a smaller one.
                                                            .child(
                                                                Input::new(&input)
                                                                    .small()
                                                                    .aria_label("Name"),
                                                            )
                                                            .into_any_element(),
                                                        None => div()
                                                            .flex()
                                                            .min_w_0()
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .child(name.clone()),
                                                            )
                                                            .children(extension.map(|extension| {
                                                                div()
                                                                    .flex_none()
                                                                    .text_color(muted)
                                                                    .child(extension)
                                                            }))
                                                            .into_any_element(),
                                                    }),
                                            ),
                                    ),
                            )
                    })
                    .context_menu(move |_, entry, menu, _, _| {
                        let path = PathBuf::from(entry.item().id.as_ref());
                        let directory = entry_directory(entry);
                        let is_dir = entry.is_folder();
                        menu.item(entry_menu_item("Copy", CopyEntry, &workspace, {
                            let path = path.clone();
                            move |this, _, cx| this.set_copied_entry(path.clone(), cx)
                        }))
                        .item(
                            entry_menu_item(
                                "Paste",
                                PasteEntry,
                                &workspace,
                                move |this, window, cx| {
                                    this.paste_into(directory.clone(), window, cx)
                                },
                            )
                            .disabled(!can_paste),
                        )
                        .item(entry_menu_item("Duplicate", DuplicateEntry, &workspace, {
                            let path = path.clone();
                            move |this, window, cx| this.duplicate(path.clone(), window, cx)
                        }))
                        .item(entry_menu_item("Rename", RenameEntry, &workspace, {
                            let path = path.clone();
                            move |this, window, cx| {
                                this.start_rename(path.clone(), is_dir, window, cx)
                            }
                        }))
                        .separator()
                        .item(entry_menu_item("Copy Path", CopyEntryPath, &workspace, {
                            let path = path.clone();
                            move |_, _, cx| copy_path(&path, cx)
                        }))
                        .when(!is_dir, |menu| {
                            menu.item(entry_menu_item(
                                "Copy Markdown Link",
                                CopyEntryLink,
                                &workspace,
                                {
                                    let path = path.clone();
                                    move |this, window, cx| this.copy_link(&path, window, cx)
                                },
                            ))
                        })
                        .item(entry_menu_item(
                            "Reveal in Finder",
                            RevealEntry,
                            &workspace,
                            {
                                let path = path.clone();
                                move |_, _, cx| cx.reveal_path(&path)
                            },
                        ))
                        // Apart from the rest, as in Finder, so a slip of the
                        // pointer does not pick it.
                        .separator()
                        .item(entry_menu_item(
                            "Move to Trash",
                            TrashEntry,
                            &workspace,
                            move |this, window, cx| {
                                this.confirm_trash(path.clone(), is_dir, window, cx)
                            },
                        ))
                    }),
                )
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(controls_row)
            .children(header)
            .child(body)
            .into_any_element()
    }

    fn show_editor(&mut self, _: &ShowEditor, window: &mut Window, cx: &mut Context<Self>) {
        // In Zen, Editor and Preview switch what Zen shows; Split leaves it.
        if self.zen.is_some() {
            self.set_zen_view(ZenView::Editor, window, cx);
            return;
        }
        self.set_layout(LayoutMode::Editor, window, cx);
    }

    fn show_split(&mut self, _: &ShowSplit, window: &mut Window, cx: &mut Context<Self>) {
        self.set_layout(LayoutMode::Split, window, cx);
    }

    fn show_preview(&mut self, _: &ShowPreview, window: &mut Window, cx: &mut Context<Self>) {
        if self.zen.is_some() {
            self.set_zen_view(ZenView::Preview, window, cx);
            return;
        }
        self.set_layout(LayoutMode::Preview, window, cx);
    }

    /// Run the command for `mode`, so a click on the header's view switch
    /// does exactly what its shortcut does.
    fn show_layout(&mut self, mode: LayoutMode, window: &mut Window, cx: &mut Context<Self>) {
        match mode {
            LayoutMode::Editor => self.show_editor(&ShowEditor, window, cx),
            LayoutMode::Split => self.show_split(&ShowSplit, window, cx),
            LayoutMode::Preview => self.show_preview(&ShowPreview, window, cx),
        }
    }

    pub fn set_layout(&mut self, layout: LayoutMode, window: &mut Window, cx: &mut Context<Self>) {
        // Choosing a layout leaves Zen, even for the one Zen started from.
        self.exit_zen(window, cx);
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        self.sync_previews(cx);
        self.scroll_metrics
            .update(cx, |metrics, cx| metrics.set_layout(layout, cx));
        self.count_selection(cx);
        // Split matches the preview to the editor's scroll on its own.
        if layout == LayoutMode::Preview {
            let cursor = self.tab().editor.read(cx).cursor();
            self.tab()
                .preview
                .update(cx, |preview, cx| preview.reveal_offset(cursor, cx));
        }
        self.focus_content(window, cx);
        cx.notify();
    }

    fn toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = if cx.theme().is_dark() {
            Appearance::Light
        } else {
            Appearance::Dark
        };
        theme::set_appearance(appearance, window, cx);
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_discard_all(window, cx, |_, window, _| window.remove_window());
    }

    fn quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_discard_all(window, cx, |_, _, cx| cx.quit());
    }

    /// Ask before the platform closes a window with unsaved edits.
    fn install_close_guard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return true;
            };
            if this.read(cx).is_busy() {
                return false;
            }
            if !this.read(cx).tabs.iter().any(|tab| tab.document.is_dirty()) {
                return true;
            }
            this.update(cx, |this, cx| {
                this.confirm_discard_all(window, cx, |_, window, _| window.remove_window());
            });
            false
        });
    }

    /// Run `then` now, or after the user agrees to drop unsaved edits.
    fn confirm_discard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        if !self.tab().document.is_dirty() {
            then(self, window, cx);
            return;
        }
        let title = format!(
            "Discard changes to “{}”?",
            self.tab().document.display_name()
        );
        // The alert names this tab, so its answer applies to this tab even
        // if another was shown meanwhile, from the menu bar or Finder.
        let tab_id = self.tab().id;
        self.ask_to_discard(title.into(), window, cx, move |this, window, cx| {
            if this.return_to_tab(tab_id, window, cx) {
                then(this, window, cx);
            }
        });
    }

    /// Run `then` now, or after the user agrees to drop the unsaved edits in
    /// every tab. The first edited tab comes to the front, so the alert names
    /// what the window shows.
    fn confirm_discard_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        let edited: Vec<usize> = (0..self.tabs.len())
            .filter(|ix| self.tabs[*ix].document.is_dirty())
            .collect();
        let Some(&first) = edited.first() else {
            then(self, window, cx);
            return;
        };
        self.activate_tab(first, window, cx);
        if edited.len() == 1 {
            self.confirm_discard(window, cx, then);
        } else {
            let title = format!("Discard changes to {} documents?", edited.len());
            self.ask_to_discard(title.into(), window, cx, then);
        }
    }

    fn ask_to_discard(
        &mut self,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let this = cx.weak_entity();
        let then = Rc::new(then);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let then = then.clone();
            let cancel_view = this.clone();
            alert
                .title(title.clone())
                .description("Your unsaved edits will be lost.")
                .confirm()
                .ok_text("Discard changes")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_cancel(move |_, _, cx| {
                    cancel_view
                        .update(cx, |this, cx| this.sync_tree_selection(cx))
                        .ok();
                    true
                })
                .on_ok(move |_, window, cx| {
                    let then = then.clone();
                    this.update(cx, |this, cx| then(this, window, cx)).ok();
                    true
                })
        });
    }

    fn update_window_title(&self, window: &mut Window) {
        window.set_window_title(&format!("{} — Neon", self.tab().document.display_name()));
        // The close button's dot warns about edits in any tab.
        window.set_window_edited(self.tabs.iter().any(|tab| tab.document.is_dirty()));
    }

    /// The sheet's header doubles as the window's title bar: it names the
    /// document and whether it has unsaved edits, and its trailing edge holds
    /// Save, then the view controls, then Settings.
    fn render_sheet_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_dirty = self.tab().document.is_dirty();
        let rem = window.rem_size();
        // With two or more documents open, tabs take the title's place and
        // each marks its own unsaved edits.
        let tabbed = self.tabs.len() > 1;
        // The first tab's name lines up with the single title.
        let leading = if tabbed { rem * 0.375 } else { rem };
        // Where the sidebar leaves the window controls on this header, its
        // content starts after them. They do not follow the rem size.
        let leading = if window.is_fullscreen() {
            leading
        } else {
            leading.max(WINDOW_CONTROLS_END - self.sheet_start(window, cx))
        };
        let save_label = if self.tab().document.path().is_some() {
            "Save"
        } else {
            "Save…"
        };

        let (stem, extension) = split_extension(&self.tab().document.display_name());

        // Shown once there are edits to save, always in the same place: it
        // leads the trailing controls, so it appears without moving them.
        let save_button = is_dirty.then(|| {
            Button::new("save-file")
                .small()
                .outline()
                .label(save_label)
                .tooltip_with_action(save_label, &Save, Some(KEY_CONTEXT))
                .loading(self.save_task.is_some())
                .disabled(self.is_busy())
                .on_click(cx.listener(|this, _, window, cx| this.save(&Save, window, cx)))
        });
        // The single title, while no tabs take its place.
        let title = (!tabbed).then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .text_sm()
                .when_some(
                    self.folder.as_deref().filter(|_| !self.sidebar_visible),
                    |this, folder| {
                        this.child(
                            div()
                                .flex_shrink_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(file_name(folder)),
                        )
                        .child(
                            gpui_kit::component::Icon::new(IconName::ChevronRight)
                                .xsmall()
                                .flex_none()
                                .text_color(theme.muted_foreground),
                        )
                    },
                )
                .child(
                    // The name leads; its extension is recessive, so names that
                    // share a type still differ at a glance.
                    div()
                        .flex()
                        .flex_shrink_0()
                        .max_w_80()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(stem),
                        )
                        .when_some(extension, |this, extension| {
                            this.child(
                                div()
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(extension),
                            )
                        }),
                )
        });

        TitleBar::new()
            .h(rem * SHEET_HEADER_REMS)
            .pl(leading)
            .pr_2()
            // The sheet paints the surface, so its rounded corners stay clean.
            .bg(gpui_kit::transparent_black())
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .when(!self.sidebar_visible, |this| {
                        this.child(sidebar_toggle(false, cx))
                    })
                    .children(title)
                    .when(tabbed, |this| this.child(self.render_tab_strip(window, cx)))
                    .when(is_dirty && !tabbed, |this| {
                        // A dot and a word: the state does not rely on color.
                        // With tabs, each tab marks its own edits.
                        this.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(div().size_1p5().rounded_full().bg(theme.primary))
                                .child("Edited"),
                        )
                    }),
            )
            .child(
                // Save stands apart from the icon row: it acts on the
                // document, the icons on the view and the app.
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .children(save_button)
                    .child(
                        // The layouts, Zen and Settings share one row at one
                        // spacing, so the icons fall on an even rhythm. Quiet
                        // icon buttons, not a filled track: only the current
                        // layout carries a fill and full contrast, so the row
                        // never outweighs the title. The gap keeps a hovered
                        // neighbor's fill from merging with the current one.
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .children(LayoutMode::ALL.map(|mode| {
                                let current = mode == self.layout;
                                header_icon_button(
                                    mode.id(),
                                    mode.icon(),
                                    mode.label(),
                                    mode.action(),
                                    current,
                                    cx,
                                )
                                .toggled(current)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.show_layout(mode, window, cx);
                                    },
                                ))
                            }))
                            .child(zen_mode::enter_zen_button(cx))
                            .child(
                                header_icon_button(
                                    "settings",
                                    IconName::Settings,
                                    "Settings…",
                                    &OpenSettings,
                                    false,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_settings(&OpenSettings, window, cx)
                                    },
                                )),
                            ),
                    ),
            )
    }

    /// Records the width of the sidebar's switch and toggle as they lay
    /// out, so the sidebar never gets narrower than they need; see
    /// [`Self::sidebar_min_width`]. A change redraws the panes with the new
    /// minimum.
    fn measure_sidebar_controls(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let measured = self.sidebar_controls_width.clone();
        let workspace = cx.weak_entity();
        gpui_kit::canvas(
            move |bounds, _, cx| {
                if measured.replace(bounds.size.width) != bounds.size.width {
                    // Not while laying out: the panes take it next frame.
                    cx.defer(move |cx| {
                        workspace.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// The narrowest the sidebar gets: its usual minimum, or wider when its
    /// view switch and toggle need more room beside the window controls, as
    /// with every view of a folder in a Git repository.
    fn sidebar_min_width(&self, window: &Window) -> Pixels {
        let rem = window.rem_size();
        let controls = WINDOW_CONTROLS_END
            + rem * SIDEBAR_CONTROLS_INSET_REMS
            + self.sidebar_controls_width.get()
            + rem * SIDEBAR_CONTROLS_INSET_REMS;
        controls.max(rem * SIDEBAR_MIN_WIDTH_REMS)
    }

    /// The sidebar's width when open: the one it was left at, within its
    /// bounds.
    fn sidebar_width(&self, window: &Window, cx: &App) -> Pixels {
        let rem = window.rem_size();
        let min = self.sidebar_min_width(window);
        let max = (rem * SIDEBAR_MAX_WIDTH_REMS).max(min);
        // The group fits its panels to its width as it lays out, so a window
        // resized while the sidebar was hidden scales the width it returns
        // at. The group spans the window.
        let width = match self.panes.read(cx).sizes().as_slice() {
            &[sidebar, sheet] if sidebar + sheet > Pixels::ZERO => {
                sidebar * (window.viewport_size().width / (sidebar + sheet))
            }
            _ => rem * SIDEBAR_WIDTH_REMS,
        };
        width.max(min).min(max)
    }

    /// Whether the sidebar is on its way open or closed.
    fn sidebar_sliding(&self) -> bool {
        self.sidebar_shown != sidebar_target(self.sidebar_visible)
    }

    /// Where the sheet starts from the window's leading edge: after the
    /// sidebar, or one inset in without it.
    fn sheet_start(&self, window: &Window, cx: &App) -> Pixels {
        let shown = self.sidebar_shown;
        self.sidebar_width(window, cx) * shown + window.rem_size() * SHEET_INSET_REMS * (1. - shown)
    }

    /// The folder sidebar beside the document sheet. Without the sidebar the
    /// sheet stands alone, and the group's sizes wait untouched for its
    /// return: a group with one panel would forget the sidebar's width.
    fn render_panes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.sidebar_sliding() {
            return self.render_sliding_panes(window, cx);
        }
        if !self.sidebar_visible {
            return self.render_sheet(window, cx);
        }
        h_resizable("workspace-panes")
            .with_state(&self.panes)
            .with_handle_appearance(quiet_resize_handle())
            .child(
                resizable_panel()
                    .size(window.rem_size() * SIDEBAR_WIDTH_REMS)
                    .size_range({
                        let min = self.sidebar_min_width(window);
                        min..(window.rem_size() * SIDEBAR_MAX_WIDTH_REMS).max(min)
                    })
                    .child(
                        self.sidebar
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    ),
            )
            .child(
                resizable_panel()
                    .size_range(window.rem_size() * 20. ..Pixels::MAX)
                    .child(self.render_sheet(window, cx)),
            )
            .into_any_element()
    }

    /// The sidebar part way open. It slides in from the window's edge at its
    /// full width, cut off where it ends, so its rows keep their layout, and
    /// fades as it goes. Its controls pass under the window's rather than
    /// over them. On its way out it takes no clicks, and the resize handle
    /// waits for it to settle.
    fn render_sliding_panes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rem = window.rem_size();
        let shown = self.sidebar_shown;
        let width = self.sidebar_width(window, cx);
        let theme = cx.theme();
        div()
            .flex()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .w(width * shown)
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .h_full()
                            .w(width)
                            .opacity(shown)
                            .child(
                                self.sidebar
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                    )
                    .when(!window.is_fullscreen(), |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .w(WINDOW_CONTROLS_END)
                                .h(rem * (2. * SHEET_INSET_REMS + SHEET_HEADER_REMS))
                                .bg(theme.sidebar),
                        )
                    })
                    .when(!self.sidebar_visible, |this| {
                        this.child(div().absolute().inset_0().occlude())
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_sheet(window, cx)),
            )
            .into_any_element()
    }

    /// The width of `chars` characters of the editor's font, plus the
    /// editor's insets beside the text and, when line numbers show, the
    /// gutter `editor` needs, so the text keeps its measure with or without
    /// them. Zen hides line numbers, so its column never counts them.
    pub(super) fn editor_measure(
        &self,
        chars: f32,
        editor: &Entity<EditorState>,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Pixels {
        let typography = self.typography.read(cx);
        let font = gpui_kit::font(typography.editor_font(cx));
        let size = window.rem_size() * (typography.editor_size(cx) / 16.);
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&font);
        let ch = text_system.ch_width(font_id, size).unwrap_or(size * 0.6);
        let mut measure = ch * chars + crate::zen::TEXT_LEADING + crate::zen::TEXT_TRAILING;
        if self.line_numbers && self.zen.is_none() {
            // gpui-base sizes the gutter to a run of `+` signs, one per
            // digit, before the margin and fold lane that TEXT_LEADING
            // already counts.
            let digits = gutter_digits(editor.read(cx).text().lines_len());
            // Only the active editor is typed in, so only its count is
            // watched for a new digit.
            if editor == &self.tab().editor {
                self.gutter_digits.set(digits);
            }
            let digit = text_system
                .advance(font_id, size, '+')
                .map_or(ch, |advance| advance.width);
            measure += digit * digits as f32;
        }
        measure
    }

    /// The document panes: one, or two side by side while the sheet is
    /// split. While a file is dragged from the sidebar or Finder, each pane,
    /// or each half of a lone one, takes it.
    fn render_documents(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            // Files from Finder start no drag of ours; the first move of
            // theirs over the window brings up the drop zones.
            .on_drag_move::<ExternalPaths>(cx.listener(|this, _, _, cx| {
                if !this.dragging_paths.replace(true) {
                    cx.notify();
                }
            }))
            .child(self.render_document_panes(window, cx))
            .into_any_element()
    }

    fn render_document_panes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // A drag that ended anywhere, dropped or not, is over.
        if !cx.has_active_drag() {
            self.dragging_file.set(None);
            self.dragging_paths.set(false);
        }
        let dragged = self.dragging_file.get();
        let dragging = dragged.is_some() || self.dragging_paths.get();
        let attachment =
            self.dragging_paths.get() || dragged.is_some_and(|kind| kind != FileKind::Markdown);
        let (Some((_, active_side)), Some(other)) = (self.active_split(), self.other_pane_tab())
        else {
            let tab_id = self.tab().id;
            return div()
                .relative()
                .size_full()
                .child(self.render_document(self.tab(), Side::Left, window, cx))
                .when(dragging, |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .when(attachment, |this| {
                                this.child(self.link_drop_zone(tab_id, cx))
                            })
                            .when(!attachment, |this| {
                                this.child(self.drop_zone(Side::Left, cx))
                                    .child(self.drop_zone(Side::Right, cx))
                            }),
                    )
                })
                .into_any_element();
        };
        let (left, right) = match active_side {
            Side::Left => (self.tab(), other),
            Side::Right => (other, self.tab()),
        };
        // Room for both of Split's columns at their narrowest.
        let min_width = window.rem_size() * SPLIT_PANE_MIN_REMS;
        let border = cx.theme().border;
        let pane = |tab: &DocumentTab, side: Side, cx: &mut Context<Self>| {
            let focused = side == active_side;
            div()
                .relative()
                .size_full()
                .min_w_0()
                .when(side == Side::Right, |this| {
                    this.border_l_1().border_color(border)
                })
                // A press anywhere in the other pane, margins included,
                // focuses it before the press lands.
                .when(!focused, |this| {
                    this.capture_any_mouse_down(
                        cx.listener(|this, _, window, cx| this.focus_other_pane(window, cx)),
                    )
                })
                .child(self.render_document(tab, side, window, cx))
                .when(dragging, |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .when(attachment, |this| {
                                this.child(self.link_drop_zone(tab.id, cx))
                            })
                            .when(!attachment, |this| this.child(self.drop_zone(side, cx))),
                    )
                })
        };
        let left = pane(left, Side::Left, cx);
        let right = pane(right, Side::Right, cx);
        h_resizable("document-panes")
            .with_state(&self.pane_sizes)
            .with_handle_appearance(quiet_resize_handle())
            .child(
                resizable_panel()
                    .size_range(min_width..Pixels::MAX)
                    .child(left),
            )
            .child(
                resizable_panel()
                    .size_range(min_width..Pixels::MAX)
                    .child(right),
            )
            .into_any_element()
    }

    /// One pane's document in the window's layout: its editor, its
    /// preview, or both. Split mode divides them with a single hairline
    /// that the preview owns.
    fn render_document(
        &self,
        tab: &DocumentTab,
        side: Side,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Below this a pane cannot show a readable line of either source or
        // prose; it follows the rem size so zoom keeps the proportion. Beside
        // another document, Split's four columns make do with less.
        let beside_other = self.other_pane_tab().is_some();
        let min_pane_width = window.rem_size()
            * if beside_other {
                SPLIT_PANE_MIN_REMS / 2.
            } else {
                16.
            };
        let slot = side as usize;
        // Cached views keep their last frame until notified, so typing does
        // not re-render the preview, and preview updates skip the editor.
        let pane_style = || StyleRefinement::default().size_full();
        let editor = || {
            div()
                .size_full()
                .min_w_0()
                .child(tab.editor_pane.clone().cached(pane_style()))
        };
        let border = cx.theme().border;
        let preview = |divided: bool| {
            div()
                .size_full()
                .min_w_0()
                .when(divided, |this| this.border_l_1().border_color(border))
                .child(MarkdownPreview::pane(&tab.preview, cx))
        };
        match self.layout {
            // The editor's own inset already matches the preview's margin.
            LayoutMode::Editor if !self.readable_line_length => editor().into_any_element(),
            // Centered at a readable measure; the margins beside it scroll
            // the text too, so the pointer can rest anywhere.
            LayoutMode::Editor => {
                let margin = |id: &'static str| {
                    let editor = tab.editor.clone();
                    div()
                        .id((id, slot))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .on_scroll_wheel(move |event, _, cx| scroll_editor(&editor, event, cx))
                };
                div()
                    .flex()
                    .size_full()
                    .child(margin("editor-leading"))
                    .child(
                        div()
                            .w(self.editor_measure(EDITOR_MEASURE_CHARS, &tab.editor, window, cx))
                            .min_w_0()
                            .h_full()
                            .child(editor()),
                    )
                    .child(margin("editor-trailing"))
                    .into_any_element()
            }
            LayoutMode::Preview => preview(false).into_any_element(),
            LayoutMode::Split => h_resizable(("split", slot))
                .with_state(if beside_other {
                    &self.pane_columns[slot]
                } else {
                    &self.split
                })
                .with_handle_appearance(quiet_resize_handle())
                .child(
                    resizable_panel()
                        .size_range(min_pane_width..Pixels::MAX)
                        .child(editor()),
                )
                .child(
                    resizable_panel()
                        .size_range(min_pane_width..Pixels::MAX)
                        .child(preview(true)),
                )
                .into_any_element(),
        }
    }

    /// The document as one sheet: its header, the document panes, and a
    /// footer with facts about the text.
    fn render_sheet(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // A change or commit picked in the sidebar takes the document's
        // place; the document's panes are then not built at all.
        let panes = (!self.showing_diff()).then(|| self.render_documents(window, cx));

        let (header, panes, footer) = match panes {
            Some(panes) => (
                self.render_sheet_header(window, cx).into_any_element(),
                panes,
                self.render_sheet_footer(cx).into_any_element(),
            ),
            None => (
                self.render_diff_header(window, cx),
                self.render_diff_body(cx),
                self.render_diff_footer(cx),
            ),
        };
        let theme = cx.theme();
        div()
            .size_full()
            .min_w_0()
            .p(window.rem_size() * SHEET_INSET_REMS)
            // The sidebar's rows already end one inset short of its edge.
            .pl(window.rem_size() * SHEET_INSET_REMS * (1. - self.sidebar_shown))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .overflow_hidden()
                    .child(header)
                    .child(div().flex_1().min_h_0().child(panes))
                    .child(footer),
            )
            .into_any_element()
    }

    fn render_sheet_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.tab().editor_pane.read(cx);
        let position = self
            .tab()
            .editor
            .read(cx)
            .text()
            .offset_to_position(pane.caret_offset(cx));
        let vim = pane.vim_status();
        let theme = cx.theme();

        StatusBar::new()
            .bg(gpui_kit::transparent_black())
            .border_color(theme.border)
            .h_7()
            .py_0()
            .px_4()
            .gap_4()
            // Equal-width digits, so counts do not shift as they change.
            .font_features(tabular_nums())
            .left(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .when_some(
                        vim.filter(|_| self.layout.shows_editor()),
                        |this, (mode, pending)| {
                            this.child(crate::vim::mode_indicator(mode, pending, cx))
                        },
                    )
                    .when(self.layout.shows_editor(), |this| {
                        this.child(format!(
                            "Ln {}, Col {}",
                            position.line + 1,
                            position.character + 1
                        ))
                    })
                    .when(self.is_loading(), |this| this.child("Opening…"))
                    .when(self.save_task.is_some(), |this| this.child("Saving…")),
            )
            .right(self.word_count.clone())
            .right(self.scroll_metrics.clone())
    }
}

/// The sidebar as a cached view: it re-renders only when the workspace or
/// the file tree notifies, not on every keystroke's frame.
struct WorkspaceSidebar {
    workspace: gpui_kit::WeakEntity<Workspace>,
}

impl Render for WorkspaceSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.render_sidebar(window, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every change to what the sidebar shows redraws this view, so the
        // Outline view learns here whether it is on screen.
        if self.outline.read(cx).is_shown() != self.outline_shown() {
            cx.defer_in(window, |this, window, cx| {
                this.sync_outline_shown(window, cx)
            });
        }
        // Settings and Zen cover the sidebar, so it changes there unseen.
        let travel = !self.settings_open && self.zen.is_none();
        self.sidebar_shown = motion::spring(
            "sidebar-shown",
            sidebar_target(self.sidebar_visible),
            SIDEBAR_SPRING.with_travel(travel),
            window,
            cx,
        )
        .clamp(0., 1.);
        let content = if self.settings_open {
            let width = self.sidebar_width(window, cx);
            self.settings
                .update(cx, |settings, cx| settings.set_sidebar_width(width, cx));
            self.settings.clone().into_any_element()
        } else if self.zen.is_some() {
            self.render_zen(window, cx).into_any_element()
        } else {
            self.render_panes(window, cx)
        };
        let theme = cx.theme();
        div()
            .id("workspace")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                this.mouse_down = event.button == MouseButton::Left;
                this.clicked_placeholder = None;
            }))
            .capture_any_mouse_up(cx.listener(|this, _, _, cx| this.on_mouse_up(cx)))
            // A release outside the window or into a native menu never
            // arrives; a key press means the press is over.
            .capture_key_down(cx.listener(|this, _, _, _| this.mouse_down = false))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.slash_menu_shown(window, cx) {
                    cx.stop_propagation();
                    this.close_slash_menu(cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.slash_menu_shown(window, cx) {
                    cx.stop_propagation();
                    this.slash_menu.update(cx, |menu, cx| {
                        menu.move_selection(-1);
                        cx.notify();
                    });
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.slash_menu_shown(window, cx) {
                    cx.stop_propagation();
                    this.slash_menu.update(cx, |menu, cx| {
                        menu.move_selection(1);
                        cx.notify();
                    });
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                // Tab writes out the highlighted command, ready for an
                // argument, instead of inserting its template.
                if this.slash_menu_shown(window, cx) {
                    cx.stop_propagation();
                    this.accept_slash_command(true, window, cx);
                } else if this.on_list_item(window, cx) {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(Indent), cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if this.on_list_item(window, cx) {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(Outdent), cx);
                }
            }))
            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                if enter.shift || enter.secondary {
                    return;
                }
                if this.slash_menu_shown(window, cx) {
                    cx.stop_propagation();
                    this.accept_slash_command(false, window, cx);
                } else {
                    this.continue_list(window, cx);
                }
            }))
            .on_action(cx.listener(Self::new_file))
            .on_action(cx.listener(Self::new_tab))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::previous_tab))
            .on_action(cx.listener(Self::split_right))
            .on_action(cx.listener(Self::split_left))
            .on_action(cx.listener(|this, _: &FocusLeftPane, window, cx| {
                this.focus_pane(Side::Left, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusRightPane, window, cx| {
                this.focus_pane(Side::Right, window, cx)
            }))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::copy_selected_entry))
            .on_action(cx.listener(Self::paste_entry))
            .on_action(cx.listener(Self::duplicate_selected_entry))
            .on_action(cx.listener(Self::copy_selected_entry_path))
            .on_action(cx.listener(Self::copy_selected_entry_link))
            .on_action(cx.listener(Self::reveal_selected_entry))
            .on_action(cx.listener(Self::view_selected_entry))
            .on_action(cx.listener(Self::rename_selected_entry))
            .on_action(cx.listener(Self::trash_selected_entry))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(Self::open_linked_file))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::switch_folder))
            .on_action(cx.listener(Self::refresh_folder))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::close_settings))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::show_files))
            .on_action(cx.listener(Self::show_outline))
            .on_action(cx.listener(Self::show_changes))
            .on_action(cx.listener(Self::show_history))
            .on_action(cx.listener(Self::show_search))
            .on_action(cx.listener(Self::stage_all))
            .on_action(cx.listener(Self::unstage_all))
            .on_action(cx.listener(Self::commit))
            .on_action(cx.listener(Self::push))
            .on_action(cx.listener(Self::toggle_line_numbers))
            .on_action(cx.listener(Self::toggle_relative_line_numbers))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::reset_zoom))
            .on_action(cx.listener(|this, _: &ToggleBold, window, cx| {
                this.toggle_style(Style::Bold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleItalic, window, cx| {
                this.toggle_style(Style::Italic, window, cx);
            }))
            .on_action(cx.listener(Self::fix_lint_issues))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(|this, _: &ExportHtml, window, cx| {
                this.prompt_export(ExportFormat::Html, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ExportPdf, window, cx| {
                this.prompt_export(ExportFormat::Pdf, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ExportDocx, window, cx| {
                this.prompt_export(ExportFormat::Docx, window, cx)
            }))
            .on_action(cx.listener(Self::show_editor))
            .on_action(cx.listener(Self::show_split))
            .on_action(cx.listener(Self::show_preview))
            .on_action(cx.listener(Self::toggle_theme))
            .on_action(cx.listener(Self::toggle_zen))
            .on_action(cx.listener(Self::exit_zen_action))
            // Escape that nothing inside had a use for leaves Zen, or a diff.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.zen.is_some() {
                    this.exit_zen(window, cx);
                } else if this.showing_diff() {
                    this.close_diff(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(Self::quit))
            .relative()
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            .child(content)
            .when(window.is_fullscreen(), |this| {
                this.children(fullscreen_corners())
            })
    }
}

/// Black corners over the window's own in full screen, where macOS draws the
/// window square, so it reads as a rounded pane on the screen's black.
///
/// GPUI clips only to rectangles, so each corner is painted over the content
/// instead of clipped from it. A corner is a box laid one radius outside the
/// window on two sides, bordered one radius thick on those sides and rounded
/// by twice the radius between them. The border then sits outside the
/// window, and its inner edge is an arc of one radius inside it. The box is
/// four radii wide because GPUI caps a radius at half the box. The corners
/// take no mouse events, so clicks reach what is under them.
fn fullscreen_corners() -> [gpui_kit::Div; 4] {
    let radius = FULLSCREEN_CORNER_RADIUS;
    let corner = || {
        div()
            .absolute()
            .size(radius * 4.)
            .border_color(gpui_kit::black())
    };
    [
        corner()
            .top(-radius)
            .left(-radius)
            .border_t(radius)
            .border_l(radius)
            .rounded_tl(radius * 2.),
        corner()
            .top(-radius)
            .right(-radius)
            .border_t(radius)
            .border_r(radius)
            .rounded_tr(radius * 2.),
        corner()
            .bottom(-radius)
            .right(-radius)
            .border_b(radius)
            .border_r(radius)
            .rounded_br(radius * 2.),
        corner()
            .bottom(-radius)
            .left(-radius)
            .border_b(radius)
            .border_l(radius)
            .rounded_bl(radius * 2.),
    ]
}

/// One of the sheet header's icon buttons: quiet, in the muted color unless
/// `current` marks it as the layout in use.
fn header_icon_button(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    action: &dyn gpui_kit::Action,
    current: bool,
    cx: &Context<Workspace>,
) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(icon)
        .selected(current)
        .when(!current, |this| {
            this.text_color(cx.theme().muted_foreground)
        })
        .accessibility_label(label)
        .tooltip_with_action(label, action, Some(KEY_CONTEXT))
}

/// The sidebar's show/hide control. It sits at the sidebar's top trailing
/// corner while the sidebar shows, and in the sheet's header otherwise.
fn sidebar_toggle(sidebar_visible: bool, cx: &Context<Workspace>) -> Button {
    let (id, icon, label) = if sidebar_visible {
        ("hide-sidebar", IconName::PanelLeftClose, "Hide sidebar")
    } else {
        ("show-sidebar", IconName::PanelLeftOpen, "Show sidebar")
    };
    Button::new(id)
        .small()
        .ghost()
        .icon(icon)
        .accessibility_label(label)
        .tooltip_with_action(label, &ToggleSidebar, Some(KEY_CONTEXT))
        .on_click(
            cx.listener(|this, _, window, cx| this.toggle_sidebar(&ToggleSidebar, window, cx)),
        )
}

/// Scroll `editor` by a wheel turned over the margins beside it.
fn scroll_editor(
    editor: &Entity<EditorState>,
    event: &gpui_kit::ScrollWheelEvent,
    cx: &mut gpui_kit::App,
) {
    editor.update(cx, |editor, cx| {
        let Some(line_height) = editor.line_height() else {
            return;
        };
        let delta = event.delta.pixel_delta(line_height);
        let offset = editor.scroll_offset();
        editor.set_scroll_offset(gpui_kit::point(offset.x, offset.y + delta.y), cx);
    });
}

/// A one-rem square that centers a tree row's chevron or icon.
fn icon_slot() -> gpui_kit::Div {
    div()
        .flex_none()
        .size_4()
        .flex()
        .items_center()
        .justify_center()
}

/// A resize handle that stays out of sight until hovered or dragged, for
/// panes whose boundary is already drawn by a hairline or a gap.
/// Where the sidebar's spring rests: 1 open, 0 closed.
fn sidebar_target(visible: bool) -> f32 {
    if visible { 1. } else { 0. }
}

fn quiet_resize_handle() -> ResizeHandleRenderer {
    Rc::new(|handle, window, cx| {
        if handle.state() == ResizeHandleState::Idle {
            Some(div().into_any_element())
        } else {
            resize_handle_appearance()(handle, window, cx)
        }
    })
}

/// A sidebar placeholder that names what is missing and offers the action
/// that fills it.
fn sidebar_empty_state(
    icon: impl Into<gpui_kit::component::Icon>,
    title: &'static str,
    description: &'static str,
) -> Empty {
    Empty::new()
        .flex_none()
        .justify_start()
        .px_4()
        .pt_10()
        .header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(EmptyMediaVariant::Icon)
                        .child(icon.into().small()),
                )
                .title(EmptyTitle::new().child(title))
                .description(EmptyDescription::new().child(description)),
        )
}

/// Why `name` cannot name a new folder in `directory`, if it cannot. The
/// dialog says so in place, rather than failing after it closes.
fn name_problem(directory: &Path, name: &str) -> Option<SharedString> {
    if let Some(error) = name_error(name, true) {
        return Some(error.into());
    }
    directory
        .join(name)
        .exists()
        .then(|| format!("“{name}” already exists here.").into())
}

/// Why `path` cannot be renamed to `name`, if it cannot, so Enter can
/// leave the field open to fix it. The rename checks again before it runs,
/// in case the name was taken in between.
fn rename_problem(path: &Path, name: &str, is_dir: bool) -> Option<SharedString> {
    if let Some(error) = name_error(name, is_dir) {
        return Some(error.into());
    }
    is_taken(path, name).then(|| format!("“{name}” already exists here.").into())
}

/// `notes.md` as `notes` and `.md`, so the extension can recede. A name
/// with no stem before its dot, like `.env`, stays whole.
fn split_extension(name: &str) -> (String, Option<String>) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => {
            (stem.to_string(), Some(format!(".{extension}")))
        }
        _ => (name.to_string(), None),
    }
}

/// Where something pasted on `entry` goes: into a folder, beside a file.
/// An empty folder's "Empty" row sits inside the folder, so it pastes there.
fn entry_directory(entry: &TreeEntry) -> PathBuf {
    let path = Path::new(entry.item().id.as_ref());
    if entry.is_folder() {
        path.to_path_buf()
    } else {
        path.parent().unwrap_or(path).to_path_buf()
    }
}

/// Whether `tab` shows the file at `path`, or one inside the folder there.
fn shows_entry(tab: &DocumentTab, path: &Path) -> bool {
    tab.document
        .path()
        .is_some_and(|file| file.starts_with(path))
}

fn copy_path(path: &Path, cx: &mut gpui_kit::App) {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
        path.to_string_lossy().into_owned(),
    ));
}

/// A sidebar row's menu item: runs `run` on the workspace, and shows the
/// shortcut `action` has when the tree is focused.
fn entry_menu_item(
    label: &'static str,
    action: impl gpui_kit::Action,
    workspace: &gpui_kit::WeakEntity<Workspace>,
    run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> PopupMenuItem {
    let workspace = workspace.clone();
    PopupMenuItem::new(label)
        .action(Box::new(action))
        .on_click(move |_, window, cx| {
            workspace.update(cx, |this, cx| run(this, window, cx)).ok();
        })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// `12345` as `12,345`.
/// An error message as a sentence: capitalized, ending in one period.
pub(crate) fn sentence(message: &str) -> String {
    let message = message.trim().trim_end_matches('.');
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub(super) fn format_count(count: usize) -> String {
    let digits = count.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_counts_with_thousands_separators() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1,000");
        assert_eq!(format_count(1234567), "1,234,567");
    }
}
