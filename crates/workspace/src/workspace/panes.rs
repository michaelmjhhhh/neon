use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render,
    SharedString, Styled as _, Window, div, px,
};

use super::tabs::DocumentTab;
use super::{SplitLeft, SplitRight, Workspace};
use crate::LayoutMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

impl Side {
    pub(super) fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PaneSplit {
    pub(super) left: u64,
    pub(super) right: u64,
    pub(super) focused: Side,
}

impl PaneSplit {
    pub(super) fn side_of(&self, id: u64) -> Option<Side> {
        if id == self.left {
            Some(Side::Left)
        } else if id == self.right {
            Some(Side::Right)
        } else {
            None
        }
    }

    pub(super) fn id(&self, side: Side) -> u64 {
        match side {
            Side::Left => self.left,
            Side::Right => self.right,
        }
    }
}

#[derive(Clone)]
pub(super) struct DraggedFile {
    pub(super) path: PathBuf,
    pub(super) name: SharedString,
    pub(super) press_offset: Point<Pixels>,
}

impl Render for DraggedFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let chip = div()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_md()
            .text_sm()
            .text_color(theme.popover_foreground)
            .child(self.name.clone());
        // EXTERNAL(gpui): drag visuals originate at the dragged element's corner rather than the pointer, so offset by press_offset.
        div()
            .pl(self.press_offset.x + px(12.))
            .pt(self.press_offset.y + px(8.))
            .child(chip)
    }
}

impl Workspace {
    pub(super) fn split_right(
        &mut self,
        _: &SplitRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_pane(Side::Right, window, cx);
    }

    pub(super) fn split_left(
        &mut self,
        _: &SplitLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_pane(Side::Left, window, cx);
    }

    fn split_pane(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.set_settings_open(false, window, cx);
        if self.showing_diff() {
            self.close_diff(window, cx);
        }
        let current = self.tab().id;
        let ix = self.push_tab(window, cx);
        let new = self.tabs[ix].id;
        self.pair(new, side, current);
        self.show_tab_id(new, window, cx);
    }

    pub(super) fn split_index_of(&self, id: u64) -> Option<usize> {
        self.splits
            .iter()
            .position(|split| split.side_of(id).is_some())
    }

    pub(super) fn active_split(&self) -> Option<(PaneSplit, Side)> {
        let id = self.tab().id;
        let split = self.splits[self.split_index_of(id)?];
        Some((split, split.side_of(id)?))
    }

    pub(super) fn other_pane_tab(&self) -> Option<&DocumentTab> {
        let (split, side) = self.active_split()?;
        let other = split.id(side.opposite());
        self.tabs.iter().find(|tab| tab.id == other)
    }

    fn pair(&mut self, focused: u64, side: Side, other: u64) {
        self.unpair(focused);
        self.unpair(other);
        let (left, right) = match side {
            Side::Left => (focused, other),
            Side::Right => (other, focused),
        };
        let active = self.tab().id;
        let position = |tabs: &[DocumentTab], id| tabs.iter().position(|tab| tab.id == id);
        let (Some(left_ix), Some(right_ix)) =
            (position(&self.tabs, left), position(&self.tabs, right))
        else {
            return;
        };
        let at = left_ix.min(right_ix);
        let (first, second) = if left_ix < right_ix {
            (right_ix, left_ix)
        } else {
            (left_ix, right_ix)
        };
        let mut removed = [self.tabs.remove(first), self.tabs.remove(second)];
        if removed[0].id != right {
            removed.swap(0, 1);
        }
        let [right_tab, left_tab] = removed;
        self.tabs.insert(at, right_tab);
        self.tabs.insert(at, left_tab);
        self.active_tab = position(&self.tabs, active).unwrap_or_default();
        self.splits.push(PaneSplit {
            left,
            right,
            focused: side,
        });
    }

    pub(super) fn unpair(&mut self, id: u64) {
        if let Some(ix) = self.split_index_of(id) {
            self.splits.remove(ix);
        }
    }

    fn show_tab_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) {
            self.active_tab = ix;
            self.show_active_tab(window, cx);
        }
    }

    pub(super) fn focus_other_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self
            .other_pane_tab()
            .and_then(|other| self.tabs.iter().position(|tab| tab.id == other.id))
        else {
            return;
        };
        self.activate_tab(ix, window, cx);
    }

    pub(super) fn focus_pane(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_split()
            .is_some_and(|(_, active_side)| active_side != side)
        {
            self.focus_other_pane(window, cx);
        }
    }

    pub(super) fn on_pane_focused(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .other_pane_tab()
            .is_some_and(|other| other.id == tab_id)
        {
            self.focus_other_pane(window, cx);
        }
    }

    pub(super) fn drop_file(
        &mut self,
        path: PathBuf,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dragging_file.set(None);
        if self.is_busy() {
            return;
        }
        let open = self.tab_id_of_path(&path);
        let beside = match self.active_split() {
            Some((split, _)) => {
                let (here, there) = (split.id(side), split.id(side.opposite()));
                if open == Some(here) {
                    self.show_tab_id(here, window, cx);
                    return;
                }
                if open == Some(there) {
                    self.pair(there, side, here);
                    self.show_tab_id(there, window, cx);
                    return;
                }
                if open.is_none() && self.is_blank(here, cx) {
                    self.show_tab_id(here, window, cx);
                    self.open_path(path, window, cx);
                    return;
                }
                there
            }
            None if open == Some(self.tab().id) => return,
            None if open.is_none() && self.is_blank(self.tab().id, cx) => {
                self.open_path(path, window, cx);
                return;
            }
            None => self.tab().id,
        };
        let target = match open {
            Some(id) => id,
            None => {
                let ix = self.push_tab(window, cx);
                self.tabs[ix].id
            }
        };
        self.pair(target, side, beside);
        self.show_tab_id(target, window, cx);
        if self.tab().document.path().is_none() {
            self.open_path(path, window, cx);
        }
    }

    pub(super) fn prepare_note_tab(
        &mut self,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if beside && let Some((split, side)) = self.active_split() {
            let other = side.opposite();
            if self.is_blank(split.id(other), cx) {
                self.focus_pane(other, window, cx);
            } else {
                self.split_pane(other, window, cx);
            }
        } else if !self.is_blank(self.tab().id, cx) {
            if beside {
                self.split_pane(Side::Right, window, cx);
            } else {
                self.new_tab(&super::NewTab, window, cx);
            }
        }
    }

    fn is_blank(&self, id: u64, cx: &gpui_kit::App) -> bool {
        self.tabs.iter().any(|tab| {
            tab.id == id
                && tab.document.path().is_none()
                && !tab.document.is_dirty()
                && tab.editor.read(cx).text().len() == 0
        })
    }

    fn tab_id_of_path(&self, path: &std::path::Path) -> Option<u64> {
        self.tab_index_of_path(path).map(|ix| self.tabs[ix].id)
    }

    pub(super) fn sync_previews(&self, cx: &mut Context<Self>) {
        let shown = !self.settings_open && self.layout != LayoutMode::Editor;
        let split = shown && self.layout == LayoutMode::Split;
        let active = self.tab().id;
        let other = self.other_pane_tab().map(|tab| tab.id);
        for tab in &self.tabs {
            let on = shown && (tab.id == active || Some(tab.id) == other);
            tab.preview.update(cx, |preview, cx| {
                if on {
                    preview.set_compact(split, cx);
                }
                preview.set_active(on, cx);
            });
            tab.editor_pane
                .update(cx, |pane, cx| pane.set_sync_preview(on && split, cx));
        }
        if !shown {
            self.outline
                .update(cx, |outline, cx| outline.resume_if_pending(cx));
        }
    }

    pub(super) fn drop_zone(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let tint = cx.theme().drop_target;
        div()
            .flex_1()
            .h_full()
            .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(tint))
            .on_drop(cx.listener(move |this, file: &DraggedFile, window, cx| {
                this.drop_file(file.path.clone(), side, window, cx);
            }))
    }
}
