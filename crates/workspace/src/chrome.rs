//! Shared sizing for window controls and navigation.
use crate::{KEY_CONTEXT, workspace::Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{Context, Rems, Styled as _, prelude::FluentBuilder as _, rems};

pub(crate) const PANE_HEADER_REMS: f32 = 30. / 16.;
pub(crate) const TAB_HEIGHT_REMS: f32 = 27. / 16.;

pub(crate) fn label_size() -> Rems {
    rems(13. / 16.)
}
pub(crate) fn status_size() -> Rems {
    rems(12. / 16.)
}
/// Subtle vertical hairline for chrome control groups (~1.3:1 in both themes).
pub(crate) fn divider_color(cx: &Context<Workspace>) -> gpui_kit::Hsla {
    cx.theme().muted_foreground.opacity(0.22)
}

pub(crate) fn icon_button(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    action: &dyn gpui_kit::Action,
    current: bool,
    cx: &Context<Workspace>,
) -> Button {
    icon_control(id, icon, label, current, cx).tooltip_with_action(label, action, Some(KEY_CONTEXT))
}

pub(crate) fn icon_control(
    id: &'static str,
    icon: impl Into<Icon>,
    label: &'static str,
    current: bool,
    cx: &Context<Workspace>,
) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .size_6()
        .icon(icon.into().small())
        .selected(current)
        .when(!current, |this| {
            this.text_color(cx.theme().muted_foreground)
        })
        .accessibility_label(label)
}
