use std::rc::Rc;

use gpui_kit::component::input::{EditorState, Enter};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, Entity, FontWeight,
    GlobalElementId, HighlightStyle, InspectorElementId, InteractiveElement as _, IntoElement,
    LayoutId, MouseButton, ParentElement as _, Pixels, SharedString, Size, Style, Styled as _,
    StyledText, TextRun, WeakEntity, Window, deferred, div, point, prelude::FluentBuilder as _,
    relative,
};

use crate::slash_commands::{MenuItem, SlashMenu};

struct WidthBounds {
    min_em: f32,
    max_em: f32,
}

const MENU_TEXT_SCALE: f32 = 0.875;
const LIST_WIDTH: WidthBounds = WidthBounds {
    min_em: 12.,
    max_em: 24.,
};
const PREVIEW_WIDTH: WidthBounds = WidthBounds {
    min_em: 12.,
    max_em: 26.,
};
const MENU_GAP_EM: f32 = 0.25;
const VIEWPORT_MARGIN_EM: f32 = 0.5;

fn keep_editor_focus(window: &mut Window, cx: &mut App) {
    // EXTERNAL(gpui): prevent_default stops mouse-down from blurring the editor so it can receive Enter.
    window.prevent_default();
    cx.stop_propagation();
}

pub(crate) fn render(
    menu: &Entity<SlashMenu>,
    editor: &Entity<EditorState>,
    font: SharedString,
    text_size: Pixels,
    cx: &App,
) -> Option<AnyElement> {
    let (start, items, selected) = menu.read(cx).shown(editor.entity_id())?;
    let items: Rc<[MenuItem]> = items.into();
    let size = text_size * MENU_TEXT_SCALE;
    let menu = menu.clone();
    let build = move |stacked: bool, cx: &App| {
        let theme = cx.theme();
        let list = div()
            .popover_style(cx)
            .rounded(theme.radius_lg)
            .occlude()
            .min_w(size * LIST_WIDTH.min_em)
            .max_w(size * LIST_WIDTH.max_em)
            .p(size * 0.25)
            .flex()
            .flex_col()
            .text_size(size)
            .line_height(relative(1.4))
            .children(items.iter().enumerate().map(|(ix, item)| {
                let menu = menu.clone();
                div()
                    .id(ix)
                    .flex()
                    .items_baseline()
                    .gap(size * 0.5)
                    .px(size * 0.5)
                    .py(size * 0.25)
                    .rounded(theme.radius)
                    .whitespace_nowrap()
                    .map(|row| {
                        if ix == selected {
                            row.bg(theme.list_active).text_color(theme.foreground)
                        } else {
                            row.hover(|row| row.bg(theme.list_hover))
                        }
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        keep_editor_focus(window, cx);
                        menu.update(cx, |menu, _| menu.select(ix));
                        let enter = Enter {
                            secondary: false,
                            shift: false,
                        };
                        window.dispatch_action(Box::new(enter), cx);
                    })
                    .child(StyledText::new(item.label.clone()).with_highlights(
                        (item.matched > 0).then(|| {
                            let style = HighlightStyle {
                                color: Some(theme.primary),
                                font_weight: Some(FontWeight::SEMIBOLD),
                                ..Default::default()
                            };
                            (0..item.matched, style)
                        }),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(if ix == selected {
                                theme.foreground.opacity(0.75)
                            } else {
                                theme.muted_foreground
                            })
                            .child(item.detail.clone()),
                    )
            }));

        let item = &items[selected];
        let code_size = size * 0.9;
        let preview = div()
            .popover_style(cx)
            .rounded(theme.radius_lg)
            .occlude()
            .min_w(size * PREVIEW_WIDTH.min_em)
            .max_w(size * PREVIEW_WIDTH.max_em)
            .p(size * 0.75)
            .flex()
            .flex_col()
            .gap(size * 0.5)
            .child(
                div()
                    .overflow_hidden()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(code_size)
                    .children(item.preview.lines().map(|line| {
                        div()
                            .h(code_size * 1.5)
                            .whitespace_nowrap()
                            .child(line.to_string())
                    })),
            )
            .when_some(item.hint, |preview, hint| {
                preview.child(
                    div()
                        .text_size(size)
                        .line_height(relative(1.4))
                        .text_color(theme.muted_foreground)
                        .child(hint_text(hint, theme.foreground)),
                )
            });

        div()
            .flex()
            .when(stacked, |this| this.flex_col())
            .items_start()
            .gap(size * MENU_GAP_EM)
            .text_color(theme.popover_foreground)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                keep_editor_focus(window, cx);
            })
            .child(list)
            .child(preview)
            .into_any_element()
    };
    let popup = CaretPopup {
        editor: editor.downgrade(),
        start,
        font,
        text_size,
        size,
        build: Box::new(build),
        content: None,
    };
    // EXTERNAL(gpui): Wrapped in `deferred(...)` so prepaint runs after `EditorState` records its caret geometry for the current frame.
    Some(deferred(popup).with_priority(1).into_any_element())
}

fn hint_text(hint: &str, example: gpui_kit::Hsla) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for (ix, part) in hint.split('`').enumerate() {
        if ix % 2 == 1 {
            let style = HighlightStyle {
                color: Some(example),
                ..Default::default()
            };
            highlights.push((text.len()..text.len() + part.len(), style));
        }
        text.push_str(part);
    }
    StyledText::new(text).with_highlights(highlights)
}

type BuildMenu = Box<dyn Fn(bool, &App) -> AnyElement>;

struct CaretAnchor {
    left: Pixels,
    top: Pixels,
    bottom: Pixels,
}

struct CaretPopup {
    editor: WeakEntity<EditorState>,
    start: usize,
    font: SharedString,
    text_size: Pixels,
    size: Pixels,
    build: BuildMenu,
    content: Option<AnyElement>,
}

impl CaretPopup {
    fn anchor(&self, editor: &EditorState, window: &mut Window) -> Option<CaretAnchor> {
        let geometry = editor.prepaint_caret_geometry()?;
        let caret = geometry.cursor_bounds();
        let top = caret.origin.y + geometry.scroll_offset().y;
        let cursor = editor.cursor();
        let typed = if self.start <= cursor {
            editor.text().slice(self.start..cursor).to_string()
        } else {
            String::new()
        };
        let run = TextRun {
            len: typed.len(),
            font: gpui_kit::font(self.font.clone()),
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let typed_width = window
            .text_system()
            .shape_line(typed.into(), self.text_size, &[run], None)
            .width;
        let left = (caret.origin.x - typed_width).max(geometry.input_bounds().origin.x);
        Some(CaretAnchor {
            left,
            top,
            bottom: top + geometry.line_height(),
        })
    }
}

impl Element for CaretPopup {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(Style::default(), [], cx), ())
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
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let Some(anchor) = self.anchor(editor.read(cx), window) else {
            return;
        };
        let viewport = window.viewport_size();
        let (gap, margin) = (self.size * MENU_GAP_EM, self.size * VIEWPORT_MARGIN_EM);
        let side_by_side = self.size * (LIST_WIDTH.max_em + MENU_GAP_EM + PREVIEW_WIDTH.max_em);
        let stacked = side_by_side + margin * 2. > viewport.width;
        let mut content = (self.build)(stacked, cx);
        let size: Size<Pixels> = content.layout_as_root(
            Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::MinContent,
            },
            window,
            cx,
        );
        let x = anchor
            .left
            .min(viewport.width - margin - size.width)
            .max(margin);
        let below = anchor.bottom + gap;
        let y = if below + size.height + margin <= viewport.height {
            below
        } else {
            anchor.top - gap - size.height
        };
        let y = y.min(viewport.height - margin - size.height).max(margin);
        content.prepaint_at(point(x, y), window, cx);
        self.content = Some(content);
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
        if let Some(content) = self.content.as_mut() {
            content.paint(window, cx);
        }
    }
}

impl IntoElement for CaretPopup {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}
