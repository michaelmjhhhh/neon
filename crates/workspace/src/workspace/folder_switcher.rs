//! Switch Folder: a searchable list of the folders Moonlit has opened, to open
//! one again without Finder, as Obsidian's vault switcher and Zed's Open
//! Recent do.
//!
//! Pinned folders lead, then the others, most recently opened first. The
//! folder this window shows is left out, so Return right away goes back to
//! the folder before it. Return switches this window; Command-Return opens a
//! new one. Either way, a folder another window shows brings that window
//! forward instead; see `OpenRecentFolder`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, WindowExt as _,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, SharedString, Styled as _, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::{OpenFolder, OpenRecentFolder, SwitchFolder, Workspace, home_dir};
use crate::recent_folders::{self, Label, RecentFolder};

/// Approximate column budget for a row's inline path before leading segments
/// collapse behind `…/`.
const MAX_LOCATION_COLS: usize = 42;

gpui_kit::actions!(
    folder_switcher,
    [OpenInNewWindow, TogglePinned, RemoveFromList]
);

/// The switcher, around its search field and list.
pub(crate) const KEY_CONTEXT: &str = "FolderSwitcher";
/// The switcher's search field. Its bindings win over the field's own, as
/// Command-Delete, which would otherwise delete to the start of the line.
pub(crate) const FIELD_KEY_CONTEXT: &str = "FolderSwitcher > Input";

/// What the open switcher needs to find a row's folder and act on it.
#[derive(Clone)]
struct Switcher {
    state: Entity<CommandState>,
    workspace: WeakEntity<Workspace>,
    /// The folder this window shows, left off the list.
    current: Option<PathBuf>,
    /// Folders that were not there when the switcher opened. Checked once,
    /// off the main thread: a folder on a network drive that is no longer
    /// connected can take seconds to answer. Empty until the check ends.
    missing: Rc<RefCell<HashSet<PathBuf>>>,
    /// The folder just pinned or unpinned, until the highlight has moved
    /// with it to its new group: until then the highlighted position holds
    /// another folder.
    pinning: Rc<RefCell<Option<PathBuf>>>,
}

impl Switcher {
    /// The list's groups, each with its heading. Empty groups are left out,
    /// so a group's position is the section of its rows' `IndexPath`s.
    fn sections(&self, cx: &App) -> Vec<(&'static str, Vec<RecentFolder>)> {
        let (pinned, recent): (Vec<_>, Vec<_>) = recent_folders::recent(cx)
            .into_iter()
            .filter(|folder| Some(folder.path()) != self.current.as_deref())
            .partition(RecentFolder::is_pinned);
        [("Pinned", pinned), ("Recent", recent)]
            .into_iter()
            .filter(|(_, folders)| !folders.is_empty())
            .collect()
    }

    fn folder_at(&self, index: IndexPath, cx: &App) -> Option<RecentFolder> {
        let sections = self.sections(cx);
        sections.get(index.section)?.1.get(index.row).cloned()
    }

    fn selected(&self, cx: &App) -> Option<RecentFolder> {
        let index = self.state.read(cx).selected_index()?;
        self.folder_at(index, cx)
    }

    fn open(&self, folder: &RecentFolder, new_window: bool, window: &mut Window, cx: &mut App) {
        let path = folder.path().to_path_buf();
        // Checked again: the folder may be gone, or back, since the list
        // was checked.
        if !path.is_dir() {
            window.push_notification(
                Notification::warning(format!(
                    "Couldn’t find “{}”. It may have moved, or be on a drive that isn’t connected.",
                    recent_folders::display_path(&path, home_dir().as_deref())
                )),
                cx,
            );
            return;
        }
        // Closed first, so focus is back in the workspace and the action
        // reaches the app from there.
        window.close_dialog(cx);
        window.dispatch_action(Box::new(OpenRecentFolder { path, new_window }), cx);
    }

    fn toggle_pinned(&self, folder: &RecentFolder, window: &mut Window, cx: &mut App) {
        recent_folders::set_pinned(folder.path(), !folder.is_pinned(), cx);
        // The row moves to the other group. Once the list is drawn with it
        // there, keep it highlighted.
        let (switcher, path) = (self.clone(), folder.path().to_path_buf());
        *self.pinning.borrow_mut() = Some(path.clone());
        window.on_next_frame(move |window, cx| {
            let index =
                switcher
                    .sections(cx)
                    .iter()
                    .enumerate()
                    .find_map(|(section, (_, folders))| {
                        let row = folders.iter().position(|folder| folder.path() == path)?;
                        Some(IndexPath::new(row).section(section))
                    });
            switcher.state.update(cx, |state, cx| {
                state.set_selected_index(index, window, cx);
            });
            *switcher.pinning.borrow_mut() = None;
        });
        window.refresh();
    }

    fn remove(&self, folder: &RecentFolder, window: &mut Window, cx: &mut App) {
        recent_folders::remove(folder.path(), cx);
        window.refresh();
    }

    /// One row: the folder's name, its location quietly inline beside it, and
    /// hover-revealed Pin and Remove shortcuts in a dedicated trailing lane so
    /// pointing at a row never hides where the folder lives. Two folders named
    /// `notes` read apart by their parents: `~/work` and `~/personal`; see
    /// `recent_folders::compact_location`.
    fn row(&self, folder: &RecentFolder, label: Label, cx: &App) -> CommandItem {
        let path = folder.path().to_path_buf();
        let missing = self.missing.borrow().contains(&path);
        let home = home_dir();
        let shown_path: SharedString = recent_folders::display_path(&path, home.as_deref()).into();
        let (rest, parents) = recent_folders::compact_location(
            &path,
            label.parents.as_deref(),
            home.as_deref(),
            MAX_LOCATION_COLS,
        );
        let (rest, parents) = (SharedString::from(rest), SharedString::from(parents));
        let name = SharedString::from(label.name.clone());
        let group: SharedString = format!("folder-row-{}", path.display()).into();
        let pin_id: SharedString = format!("folder-pin-{}", path.display()).into();
        let remove_id: SharedString = format!("folder-remove-{}", path.display()).into();
        let switcher = self.clone();
        let folder = folder.clone();
        let muted = cx.theme().muted_foreground;
        CommandItem::new()
            // Searched by name and by path, so `work/notes` finds one of two
            // folders named `notes`.
            .label(label.to_string())
            .keywords([shown_path])
            .child(move |window, _| {
                let (pin_icon, pin_label) = if folder.is_pinned() {
                    (AssetIcon::PinOff, "Unpin")
                } else {
                    (AssetIcon::Pin, "Pin")
                };
                let icon = if missing {
                    Icon::new(AssetIcon::FolderX)
                } else {
                    Icon::new(IconName::Folder)
                };
                let has_parents = !parents.is_empty();
                div()
                    .group(group.clone())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(icon.small().flex_none().text_color(muted))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_shrink(1.)
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(missing, |this| this.text_color(muted))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .flex_shrink(10.)
                                    .min_w_0()
                                    .overflow_hidden()
                                    .when(missing && has_parents, |this| {
                                        this.min_w(window.rem_size() * 8.5)
                                    })
                                    .when(missing && !has_parents, |this| {
                                        this.min_w(window.rem_size() * 6.5)
                                    })
                                    .when(has_parents && !missing, |this| {
                                        this.min_w(window.rem_size() * 5.)
                                    })
                                    .text_xs()
                                    .text_color(muted)
                                    .when(missing, |this| {
                                        this.child(div().flex_none().child("Not found in\u{a0}"))
                                    })
                                    .when(!rest.is_empty(), |this| {
                                        this.child(
                                            div()
                                                .min_w_0()
                                                .flex_shrink(1000.)
                                                .truncate()
                                                .text_ellipsis_start()
                                                .child(rest.clone()),
                                        )
                                    })
                                    .when(has_parents, |this| {
                                        this.child(
                                            div()
                                                .min_w_0()
                                                .flex_shrink(1.)
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(parents.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_0p5()
                            .pl_2()
                            .invisible()
                            .group_hover(group.clone(), |style| style.visible())
                            .child(
                                Button::new(pin_id.clone())
                                    .ghost()
                                    .xsmall()
                                    .icon(pin_icon)
                                    .accessibility_label(pin_label)
                                    .tooltip_with_action(
                                        pin_label,
                                        &TogglePinned,
                                        // From the focused search
                                        // field: a tooltip resolves
                                        // a binding in one context,
                                        // and these bind in two.
                                        None,
                                    )
                                    .on_click({
                                        let (switcher, folder) = (switcher.clone(), folder.clone());
                                        move |_, window, cx| {
                                            // Not the row's click,
                                            // which opens it.
                                            cx.stop_propagation();
                                            switcher.toggle_pinned(&folder, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(remove_id.clone())
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .accessibility_label("Remove from list")
                                    .tooltip_with_action("Remove from list", &RemoveFromList, None)
                                    .on_click({
                                        let (switcher, folder) = (switcher.clone(), folder.clone());
                                        move |_, window, cx| {
                                            cx.stop_propagation();
                                            switcher.remove(&folder, window, cx);
                                        }
                                    }),
                            ),
                    )
            })
    }

    fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let all = recent_folders::recent(cx);
        let labels = recent_folders::label_parts(&all);
        let label_of = |path: &Path| {
            all.iter()
                .position(|folder| folder.path() == path)
                .map(|ix| labels[ix].clone())
                .unwrap_or_default()
        };
        let sections = self.sections(cx);
        let has_folders = !sections.is_empty();
        // The dialog draws the border; the list paints the fill, so it takes
        // the border's inner radius or its square corners show past the curve.
        let mut command = Command::new(&self.state)
            .bordered(false)
            .rounded(cx.theme().radius_lg - px(1.))
            .max_h(window.rem_size() * 24.)
            .placeholder("Search folders");
        for (heading, folders) in sections {
            command = command.group(
                CommandGroup::new().label(heading).items(
                    folders
                        .iter()
                        .map(|folder| self.row(folder, label_of(folder.path()), cx)),
                ),
            );
        }
        let switcher = self.clone();
        div()
            .key_context(KEY_CONTEXT)
            .on_action({
                let switcher = self.clone();
                move |_: &OpenInNewWindow, window, cx| {
                    if let Some(folder) = switcher.selected(cx) {
                        switcher.open(&folder, true, window, cx);
                    }
                }
            })
            .on_action({
                let switcher = self.clone();
                move |_: &TogglePinned, window, cx| {
                    if let Some(folder) = switcher.selected(cx) {
                        switcher.toggle_pinned(&folder, window, cx);
                    }
                }
            })
            .on_action({
                let switcher = self.clone();
                move |_: &RemoveFromList, window, cx| {
                    if let Some(folder) = switcher.selected(cx) {
                        switcher.remove(&folder, window, cx);
                    }
                }
            })
            .child(
                command
                    .on_confirm(move |index, window, cx| {
                        if let Some(folder) = switcher.folder_at(index, cx) {
                            switcher.open(&folder, false, window, cx);
                        }
                    })
                    .empty({
                        let workspace = self.workspace.clone();
                        move |_, _, cx| {
                            let muted = cx.theme().muted_foreground;
                            let can_open = workspace.upgrade().is_some_and(|workspace| {
                                let workspace = workspace.read(cx);
                                workspace.folder_task.is_none() && !workspace.is_busy()
                            });
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_1p5()
                                .py_6()
                                .text_size(crate::chrome::label_size())
                                .child(if has_folders {
                                    "No matching folders"
                                } else {
                                    "No other folders yet"
                                })
                                .when(!has_folders, |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child("Folders you open appear here."),
                                    )
                                })
                                .child(
                                    div().pt_1p5().child(
                                        Button::new("open-folder-from-switcher")
                                            .outline()
                                            .small()
                                            .disabled(!can_open)
                                            .label("Open folder…")
                                            .on_click(|_, window, cx| {
                                                window.close_dialog(cx);
                                                window.dispatch_action(Box::new(OpenFolder), cx);
                                            }),
                                    ),
                                )
                        }
                    })
                    .when(has_folders, |command| {
                        let switcher = self.clone();
                        command.footer(move |state, _, cx| {
                            // Names what Command-P does to the highlighted
                            // row, as its own button does.
                            let pinning = switcher.pinning.borrow().clone();
                            let folder = match pinning {
                                Some(path) => recent_folders::recent(cx)
                                    .into_iter()
                                    .find(|folder| folder.path() == path),
                                None => state
                                    .selected_index()
                                    .and_then(|index| switcher.folder_at(index, cx)),
                            };
                            let Some(folder) = folder else {
                                return div().into_any_element();
                            };
                            let pin_label = if folder.is_pinned() { "Unpin" } else { "Pin" };
                            let theme = cx.theme();
                            let primary_border = theme.input;
                            let secondary_border = theme.input.opacity(0.65);
                            let primary_fg = theme.foreground;
                            let muted_fg = theme.muted_foreground;
                            let hint = |keys: &str, label: &'static str, primary: bool| {
                                let (border, fg) = if primary {
                                    (primary_border, primary_fg)
                                } else {
                                    (secondary_border, muted_fg)
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .children(Keystroke::parse(keys).ok().map(|stroke| {
                                        Kbd::new(stroke)
                                            .outline()
                                            .border_color(border)
                                            .text_color(fg)
                                            .px_1p5()
                                    }))
                                    .child(
                                        div()
                                            .text_color(fg)
                                            .when(primary, |this| {
                                                this.font_weight(FontWeight::MEDIUM)
                                            })
                                            .child(label),
                                    )
                            };
                            // Opening on the leading side, changing the list
                            // on the trailing side.
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_x_4()
                                .gap_y_1()
                                .px_3()
                                .py_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .child(hint("enter", "Open", true))
                                .child(hint("secondary-enter", "New window", false))
                                .child(
                                    div()
                                        .flex()
                                        .gap_x_4()
                                        .ml_auto()
                                        .child(hint("secondary-p", pin_label, false))
                                        .child(hint("secondary-backspace", "Remove", false)),
                                )
                                .into_any_element()
                        })
                    }),
            )
    }
}

/// How many recent folders the sidebar offers while no folder is open. The
/// rest are a step away in Switch Folder.
const SIDEBAR_RECENT_COUNT: usize = 5;

impl Workspace {
    /// The first few folders on the list, under the sidebar's Open Folder
    /// button while no folder is open; nothing when the list is empty.
    pub(super) fn render_recent_folders(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = self.folder_task.is_none() && !self.is_busy();
        let all = recent_folders::recent(cx);
        let labels = recent_folders::label_parts(&all);
        let theme = cx.theme();
        let (muted, radius) = (theme.muted_foreground, theme.radius);
        let rem = window.rem_size();
        let more = all.len() > SIDEBAR_RECENT_COUNT;
        let this = cx.weak_entity();
        let row = |id: SharedString, icon: Icon, label: Label| {
            ListItem::new(id)
                .h_7()
                .px_0()
                .py_0()
                .pl(rem * 0.5)
                .pr(rem * 0.5)
                .rounded(radius)
                .text_size(crate::chrome::label_size())
                .disabled(!enabled)
                .accessibility_label(label.to_string())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .min_w_0()
                        .child(icon.small().flex_none().text_color(muted))
                        .child(div().flex_shrink(1.).min_w_0().truncate().child(label.name))
                        .children(label.parents.map(|parents| {
                            div()
                                .flex_shrink(10.)
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(parents)
                        })),
                )
        };
        div()
            .when(!all.is_empty(), |list| {
                list.flex()
                    .flex_col()
                    .self_stretch()
                    .text_left()
                    .mt_6()
                    .child(
                        div()
                            .pl(rem * 0.5)
                            .pb_1()
                            .text_xs()
                            .text_color(muted)
                            .child("Recent"),
                    )
                    .children(all.iter().zip(labels).take(SIDEBAR_RECENT_COUNT).map(
                        |(folder, label)| {
                            let path = folder.path().to_path_buf();
                            let pinned = folder.is_pinned();
                            row(
                                format!("recent-folder-{}", path.display()).into(),
                                Icon::new(IconName::Folder),
                                label,
                            )
                            // Pinned folders lead the list; the pin says why.
                            .suffix(move |_, _| {
                                div().when(pinned, |this| {
                                    this.child(Icon::new(AssetIcon::Pin).xsmall().text_color(muted))
                                })
                            })
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(OpenRecentFolder {
                                        path: path.clone(),
                                        new_window: false,
                                    }),
                                    cx,
                                );
                            })
                        },
                    ))
                    .when(more, |list| {
                        list.child(
                            row(
                                "more-recent-folders".into(),
                                // In the icons' slot, so its label lines up
                                // with theirs.
                                Icon::new(IconName::Ellipsis),
                                Label {
                                    name: "More…".into(),
                                    parents: None,
                                },
                            )
                            .on_click(move |_, window, cx| {
                                this.update(cx, |this, cx| {
                                    this.switch_folder(&SwitchFolder, window, cx)
                                })
                                .ok();
                            }),
                        )
                    })
            })
            .into_any_element()
    }

    pub(super) fn switch_folder(
        &mut self,
        _: &SwitchFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let switcher = Switcher {
            state: cx.new(|cx| CommandState::new(window, cx)),
            workspace: cx.weak_entity(),
            current: self.folder.clone(),
            missing: Rc::default(),
            pinning: Rc::default(),
        };
        let paths: Vec<PathBuf> = recent_folders::recent(cx)
            .iter()
            .map(|folder| folder.path().to_path_buf())
            .collect();
        let check = cx.background_spawn(async move {
            paths
                .into_iter()
                .filter(|path| !path.is_dir())
                .collect::<HashSet<_>>()
        });
        let missing = switcher.missing.clone();
        cx.spawn_in(window, async move |this, cx| {
            *missing.borrow_mut() = check.await;
            this.update_in(cx, |_, window, _| window.refresh()).ok();
        })
        .detach();
        let state = switcher.state.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let switcher = switcher.clone();
            let theme = cx.theme();
            dialog
                .close_button(false)
                .p_0()
                .w(window.rem_size() * 34.)
                .bg(theme.popover)
                .border_color(theme.input)
                .content(move |content, window, cx| content.child(switcher.render(window, cx)))
        });
        // The dialog takes focus as it opens; hand it to the search field.
        state.update(cx, |state, cx| state.focus(window, cx));
    }
}
