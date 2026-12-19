mod change_tree;
mod chrome;
mod commit_graph;
mod default_app;
mod document_file;
mod editor_pane;
mod file_icons;
mod find_bar;
mod folder;
mod folder_search;
mod git;
mod highlighter;
mod image_viewer;
mod inline_format;
mod input_source;
#[cfg(feature = "diagnostics")]
mod latency_bench;
mod list_continuation;
mod list_guides;
mod present_now;
mod preview_sync;
mod recent_folders;
mod scroll_anchor;
mod scroll_metrics;
mod session_file;
mod settings;
mod settings_file;
mod slash_commands;
mod slash_menu;
mod theme;
mod typography;
mod vim;
mod word_count;
mod workspace;

use gpui_kit::component::TitleBar;
use gpui_kit::{App, KeyBinding, TitlebarOptions, WindowOptions, point, px};

use workspace::{folder_switcher, palette};

pub use document_file::DocumentFile;
#[cfg(feature = "diagnostics")]
pub use latency_bench::LatencyBench;
pub use recent_folders::{
    RecentFolder, labels as recent_folder_labels, load as load_recent_folders,
    observe as observe_recent_folders, recent as recent_folders,
};
pub use session_file::{Session, load as load_session, saved as saved_session};
pub use settings_file::load as load_settings;
#[cfg(feature = "memory-bench")]
pub use workspace::MemoryBench;
pub use workspace::{
    ClearRecentFolders, CloseSettings, CloseTab, CloseWindow, Commit, ExportDocx,
    ExportHtml, ExportPdf, FixLintIssues, FocusLeftPane, FocusRightPane, LayoutMode, NewFile,
    NewFolder, NewTab, NextTab, Open, OpenFolder, OpenRecentFolder, OpenSettings, PreviousTab,
    QuickOpen, Quit, RefreshFolder, ResetZoom, Save, SaveAs, ShowEditor, ShowPreview, ShowSplit, SplitLeft,
    SplitRight, SwitchFolder, ToggleBold, ToggleItalic, ToggleLineNumbers,
    ToggleRelativeLineNumbers, ToggleSidebar, ToggleTheme, ToggleVimMode, Workspace,
    ZoomIn, ZoomOut,
};
pub use workspace::{
    Push, ShowChanges, ShowFiles, ShowHistory, ShowOutline, ShowSearch, StageAll, UnstageAll,
};

const KEY_CONTEXT: &str = "Workspace";
const TREE_KEY_CONTEXT: &str = "Workspace > Tree";
// EXTERNAL(gpui): `>` has lower precedence than `&&`, and `!` does not descend past `>` without parentheses.
const TREE_OUTSIDE_INPUT_KEY_CONTEXT: &str = "(Workspace > Tree) && !Input";

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        CircleQuestionMark,
        Columns2,
        FilePlus,
        FolderPlus,
        FolderX,
        GitBranch,
        GitCompare,
        GitGraph,
        ImageOff,
        Keyboard,
        Lightbulb,
        PenLine,
        Pin,
        PinOff,
        Quote,
        Regex,
        TableOfContents,
        WholeWord,
    ]
);

pub struct Assets;

impl gpui_kit::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = file_icons::asset(path) {
            return Ok(Some(bytes.into()));
        }
        match ExtraIcons.load(path)? {
            Some(data) => Ok(Some(data)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(
            file_icons::ICONS
                .iter()
                .filter(|name| name.starts_with(path))
                .map(|name| (*name).into()),
        );
        Ok(paths)
    }
}
const SETTINGS_KEY_CONTEXT: &str = "Settings";
const INPUT_KEY_CONTEXT: &str = "Input";
const SEARCH_FIELD_KEY_CONTEXT: &str = "SearchField > Input";
const TRAFFIC_LIGHT_OFFSET_X_PX: f32 = 12.;
const TRAFFIC_LIGHT_OFFSET_Y_PX: f32 = 13.;

pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            traffic_light_position: Some(point(
                px(TRAFFIC_LIGHT_OFFSET_X_PX),
                px(TRAFFIC_LIGHT_OFFSET_Y_PX),
            )),
            ..TitleBar::title_bar_options()
        }),
        ..TitleBar::window_options()
    }
}

pub fn init(cx: &mut App) {
    theme::install(cx);
    cx.on_action(|_: &ClearRecentFolders, cx| recent_folders::clear(cx));
    cx.on_action(|_: &ToggleVimMode, cx| {
        settings_file::update(cx, |settings| settings.vim_mode = !settings.vim_mode)
    });
    cx.on_app_quit(|_| {
        input_source::restore();
        async {}
    })
    .detach();
    markdown_preview::init(cx);
    cx.bind_keys([
        KeyBinding::new("secondary-n", NewFile, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-n", NewFolder, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-c", workspace::CopyEntry, Some(TREE_KEY_CONTEXT)),
        KeyBinding::new("secondary-v", workspace::PasteEntry, Some(TREE_KEY_CONTEXT)),
        KeyBinding::new(
            "space",
            workspace::ViewEntry,
            Some(TREE_OUTSIDE_INPUT_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "left",
            image_viewer::PreviousImage,
            Some(image_viewer::KEY_CONTEXT),
        ),
        KeyBinding::new(
            "right",
            image_viewer::NextImage,
            Some(image_viewer::KEY_CONTEXT),
        ),
        KeyBinding::new("enter", workspace::RenameEntry, Some(TREE_KEY_CONTEXT)),
        KeyBinding::new(
            "secondary-backspace",
            workspace::TrashEntry,
            Some(TREE_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "alt-secondary-c",
            workspace::CopyEntryPath,
            Some(TREE_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "alt-secondary-r",
            workspace::RevealEntry,
            Some(TREE_KEY_CONTEXT),
        ),
        KeyBinding::new("secondary-k", QuickOpen, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", palette::Choose, Some("QuickOpen > Input")),
        KeyBinding::new("up", palette::Previous, Some("QuickOpen > Input")),
        KeyBinding::new("down", palette::Next, Some("QuickOpen > Input")),
        KeyBinding::new("secondary-enter", palette::OpenBeside, Some("QuickOpen > Input")),
        KeyBinding::new("secondary-shift-o", OpenFolder, Some(KEY_CONTEXT)),
        // EXTERNAL(gpui-kit): menus show an action's first binding while tooltips show its last, so keep a single binding.
        KeyBinding::new("secondary-shift-p", SwitchFolder, Some(KEY_CONTEXT)),
        KeyBinding::new(
            "secondary-enter",
            folder_switcher::OpenInNewWindow,
            Some(folder_switcher::FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "secondary-p",
            folder_switcher::TogglePinned,
            Some(folder_switcher::FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "secondary-backspace",
            folder_switcher::RemoveFromList,
            Some(folder_switcher::FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new("secondary-,", OpenSettings, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", CloseSettings, Some(SETTINGS_KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-b", ToggleSidebar, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-e", ShowFiles, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-g", ShowChanges, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-secondary-1", ShowOutline, Some(KEY_CONTEXT)),
        // EXTERNAL(gpui-kit): Input binds secondary-shift-f to Replace, so override it in INPUT_KEY_CONTEXT and rebind Replace.
        KeyBinding::new("secondary-shift-f", ShowSearch, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-f", ShowSearch, Some(INPUT_KEY_CONTEXT)),
        KeyBinding::new(
            "alt-secondary-f",
            gpui_kit::component::input::Replace,
            Some(INPUT_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "enter",
            workspace::SelectNextMatch,
            Some(SEARCH_FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "down",
            workspace::SelectNextMatch,
            Some(SEARCH_FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "shift-enter",
            workspace::SelectPreviousMatch,
            Some(SEARCH_FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "up",
            workspace::SelectPreviousMatch,
            Some(SEARCH_FIELD_KEY_CONTEXT),
        ),
        KeyBinding::new("secondary-p", Push, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-l", ToggleLineNumbers, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-secondary-v", ToggleVimMode, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-=", ZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-+", ZoomIn, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary--", ZoomOut, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-0", ResetZoom, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-b", ToggleBold, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-i", ToggleItalic, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-shift-f", FixLintIssues, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-o", Open, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-s", Save, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-s", SaveAs, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-1", ShowEditor, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-2", ShowSplit, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-3", ShowPreview, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-t", NewTab, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-w", CloseTab, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-w", CloseWindow, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-tab", NextTab, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-}", NextTab, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-d", SplitRight, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-shift-d", SplitLeft, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-secondary-left", FocusLeftPane, Some(KEY_CONTEXT)),
        KeyBinding::new("alt-secondary-right", FocusRightPane, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-{", PreviousTab, Some(KEY_CONTEXT)),
        KeyBinding::new("secondary-q", Quit, None),
    ]);
    // EXTERNAL(gpui): later keybindings take precedence, so Vim bindings register after GPUI Kit's Input bindings.
    cx.bind_keys(vim::bindings());
}

#[cfg(test)]
mod tests {
    use gpui_kit::{KeyBindingContextPredicate, KeyContext};

    use super::TREE_OUTSIDE_INPUT_KEY_CONTEXT;

    #[test]
    fn space_in_the_tree_leaves_a_name_field_alone() {
        let predicate = KeyBindingContextPredicate::parse(TREE_OUTSIDE_INPUT_KEY_CONTEXT).unwrap();
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect()
        };
        assert!(predicate.depth_of(&stack(&["Workspace", "Tree"])).is_some());
        assert!(
            predicate
                .depth_of(&stack(&["Workspace", "Tree", "Input"]))
                .is_none()
        );
        assert!(
            predicate
                .depth_of(&stack(&["Workspace", "SearchField", "Input"]))
                .is_none()
        );
    }
}
