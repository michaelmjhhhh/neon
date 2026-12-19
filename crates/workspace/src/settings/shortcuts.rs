use gpui_kit::component::input::{
    Copy, Cut, Indent, IndentInline, Outdent, OutdentInline, Paste, Redo, Replace, Search,
    SelectAll, Undo,
};
use gpui_kit::{Action, App, AsKeystroke as _, KeyBinding, Keystroke};
use markdown_preview::{
    ScrollDown, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop, ScrollUp,
};

use crate::workspace::folder_switcher::{OpenInNewWindow, RemoveFromList, TogglePinned};
use crate::workspace::{
    CloseSettings, CloseTab, CloseWindow, CopyEntry, CopyEntryPath, FixLintIssues,
    FocusLeftPane, FocusRightPane, NewFile, NewFolder, NewTab, NextTab, Open, OpenFolder,
    OpenSettings, PasteEntry, PreviousTab, Push, QuickOpen, Quit, RenameEntry, ResetZoom, RevealEntry, Save,
    SaveAs, SelectNextMatch, SelectPreviousMatch, ShowChanges, ShowEditor, ShowFiles, ShowOutline,
    ShowPreview, ShowSearch, ShowSplit, SplitLeft, SplitRight, SwitchFolder, ToggleBold,
    ToggleItalic, ToggleLineNumbers, ToggleRelativeLineNumbers, ToggleSidebar, ToggleVimMode,
    TrashEntry, ViewEntry, ZoomIn, ZoomOut,
};

pub(super) struct Group {
    pub(super) title: &'static str,
    pub(super) description: Option<&'static str>,
    pub(super) shortcuts: Vec<Shortcut>,
}

pub(super) struct Shortcut {
    pub(super) label: &'static str,
    pub(super) keys: Vec<Vec<Keystroke>>,
}

struct ShortcutRow {
    label: &'static str,
    actions: Vec<Box<dyn Action>>,
}

struct ShortcutGroupSpec {
    title: &'static str,
    description: Option<&'static str>,
    rows: Vec<ShortcutRow>,
}

fn rows(cx: &App) -> [ShortcutGroupSpec; 10] {
    let row = |label: &'static str, actions: &[&dyn Action]| ShortcutRow {
        label,
        actions: actions.iter().map(|action| action.boxed_clone()).collect(),
    };
    // EXTERNAL(gpui-kit): binds these actions without exporting their Rust types.
    let named_row = |label: &'static str, name: &str| {
        let action = cx.build_action(name, None);
        debug_assert!(action.is_ok(), "GPUI Kit no longer registers {name}");
        ShortcutRow {
            label,
            actions: action.into_iter().collect(),
        }
    };
    [
        ShortcutGroupSpec {
            title: "Moonlit",
            description: None,
            rows: vec![
                row("Settings", &[&OpenSettings]),
                row("Close settings", &[&CloseSettings]),
                row("Quit Moonlit", &[&Quit]),
            ],
        },
        ShortcutGroupSpec {
            title: "File",
            description: None,
            rows: vec![
                row("New tab", &[&NewTab]),
                row("New file", &[&NewFile]),
                row("New folder", &[&NewFolder]),
                row("Quick open", &[&QuickOpen]),
                row("Open file", &[&Open]),
                row("Open folder", &[&OpenFolder]),
                row("Switch folder", &[&SwitchFolder]),
                row("Save", &[&Save]),
                row("Save as", &[&SaveAs]),
                row("Close tab", &[&CloseTab]),
                row("Close window", &[&CloseWindow]),
            ],
        },
        ShortcutGroupSpec {
            title: "Edit",
            description: None,
            rows: vec![
                row("Undo", &[&Undo]),
                row("Redo", &[&Redo]),
                row("Cut", &[&Cut]),
                row("Copy", &[&Copy]),
                row("Paste", &[&Paste]),
                row("Select all", &[&SelectAll]),
                row("Bold", &[&ToggleBold]),
                row("Italic", &[&ToggleItalic]),
                row("Fix lint issues", &[&FixLintIssues]),
                row("Find", &[&Search]),
                row("Find and replace", &[&Replace]),
                row("Indent", &[&IndentInline, &Indent]),
                row("Outdent", &[&OutdentInline, &Outdent]),
                named_row("Add cursor above", "input::AddCursorAbove"),
                named_row("Add cursor below", "input::AddCursorBelow"),
            ],
        },
        ShortcutGroupSpec {
            title: "View",
            description: None,
            rows: vec![
                row("Editor", &[&ShowEditor]),
                row("Split", &[&ShowSplit]),
                row("Preview", &[&ShowPreview]),
                row("Toggle line numbers", &[&ToggleLineNumbers]),
                row(
                    "Toggle relative line numbers",
                    &[&ToggleRelativeLineNumbers],
                ),
                row("Toggle Vim mode", &[&ToggleVimMode]),
                row("Zoom in", &[&ZoomIn]),
                row("Zoom out", &[&ZoomOut]),
                row("Actual size", &[&ResetZoom]),
            ],
        },
        ShortcutGroupSpec {
            title: "Tabs and panes",
            description: None,
            rows: vec![
                row("Show next tab", &[&NextTab]),
                row("Show previous tab", &[&PreviousTab]),
                row("New pane on right", &[&SplitRight]),
                row("New pane on left", &[&SplitLeft]),
                row("Focus left pane", &[&FocusLeftPane]),
                row("Focus right pane", &[&FocusRightPane]),
            ],
        },
        ShortcutGroupSpec {
            title: "Sidebar",
            description: None,
            rows: vec![
                row("Toggle sidebar", &[&ToggleSidebar]),
                row("Files", &[&ShowFiles]),
                row("Outline", &[&ShowOutline]),
                row("Search", &[&ShowSearch]),
                row("Changes", &[&ShowChanges]),
                row("Push", &[&Push]),
            ],
        },
        ShortcutGroupSpec {
            title: "Search",
            description: Some("While the search field has focus."),
            rows: vec![
                row("Next match", &[&SelectNextMatch]),
                row("Previous match", &[&SelectPreviousMatch]),
            ],
        },
        ShortcutGroupSpec {
            title: "Switch Folder",
            description: Some("While Switch Folder is open."),
            rows: vec![
                row("Open in new window", &[&OpenInNewWindow]),
                row("Pin or unpin", &[&TogglePinned]),
                row("Remove from list", &[&RemoveFromList]),
            ],
        },
        ShortcutGroupSpec {
            title: "File list",
            description: Some("While the file list has focus."),
            rows: vec![
                row("Copy", &[&CopyEntry]),
                row("Paste", &[&PasteEntry]),
                row("Rename", &[&RenameEntry]),
                row("Show image or open file", &[&ViewEntry]),
                row("Copy path", &[&CopyEntryPath]),
                row("Reveal in Finder", &[&RevealEntry]),
                row("Move to Trash", &[&TrashEntry]),
            ],
        },
        ShortcutGroupSpec {
            title: "Preview",
            description: Some("While the preview has focus."),
            rows: vec![
                row("Scroll up", &[&ScrollUp]),
                row("Scroll down", &[&ScrollDown]),
                row("Page up", &[&ScrollPageUp]),
                row("Page down", &[&ScrollPageDown]),
                row("Go to top", &[&ScrollToTop]),
                row("Go to bottom", &[&ScrollToBottom]),
            ],
        },
    ]
}

pub(super) fn all(cx: &App) -> Vec<Group> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let bindings: Vec<&KeyBinding> = keymap.bindings().collect();
    rows(cx)
        .into_iter()
        .filter_map(|group| {
            let shortcuts: Vec<_> = group
                .rows
                .into_iter()
                .filter_map(|row| {
                    let mut keys: Vec<Vec<Keystroke>> = Vec::new();
                    for action in &row.actions {
                        for binding in keymap.bindings_for_action(action.as_ref()) {
                            if is_overridden(binding, &bindings) {
                                continue;
                            }
                            let key: Vec<_> = binding
                                .keystrokes()
                                .iter()
                                .map(|key| key.as_keystroke().clone())
                                .collect();
                            if !keys.contains(&key) {
                                keys.push(key);
                            }
                        }
                    }
                    (!keys.is_empty()).then_some(Shortcut {
                        label: row.label,
                        keys,
                    })
                })
                .collect();
            (!shortcuts.is_empty()).then_some(Group {
                title: group.title,
                description: group.description,
                shortcuts,
            })
        })
        .collect()
}

// EXTERNAL(gpui): bindings_for_action includes bindings shadowed by later bindings in the same context.
fn is_overridden(binding: &KeyBinding, bindings: &[&KeyBinding]) -> bool {
    let Some(ix) = bindings
        .iter()
        .position(|other| std::ptr::eq(*other, binding))
    else {
        return false;
    };
    bindings[ix + 1..].iter().any(|later| {
        later.keystrokes() == binding.keystrokes()
            && later.predicate() == binding.predicate()
            && !later.action().partial_eq(binding.action())
    })
}

pub(super) fn filter<'a>(groups: &'a [Group], query: &str) -> Vec<(&'a Group, Vec<&'a Shortcut>)> {
    let query = query.trim().to_lowercase();
    groups
        .iter()
        .filter_map(|group| {
            let title_matches = group.title.to_lowercase().contains(&query);
            let shortcuts: Vec<_> = group
                .shortcuts
                .iter()
                .filter(|shortcut| title_matches || shortcut.label.to_lowercase().contains(&query))
                .collect();
            (!shortcuts.is_empty()).then_some((group, shortcuts))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_keys_a_later_binding_takes_in_the_same_context() {
        let replace = KeyBinding::new("cmd-shift-f", Replace, Some("Input"));
        let elsewhere = KeyBinding::new("cmd-shift-f", Replace, Some("Editor"));
        let search = KeyBinding::new("cmd-shift-f", ShowSearch, Some("Input"));
        let moved = KeyBinding::new("alt-cmd-f", Replace, Some("Input"));
        let bindings = [&replace, &elsewhere, &search, &moved];

        assert!(is_overridden(&replace, &bindings));
        assert!(!is_overridden(&elsewhere, &bindings));
        assert!(!is_overridden(&search, &bindings));
        assert!(!is_overridden(&moved, &bindings));
    }
}
