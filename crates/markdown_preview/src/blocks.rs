use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

fn tabular_nums() -> FontFeatures {
    static TNUM: OnceLock<FontFeatures> = OnceLock::new();
    TNUM.get_or_init(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, Bounds, ElementId, Entity, FontFeatures, FontStyle, FontWeight,
    HighlightStyle, Hsla, InteractiveElement as _, InteractiveText, IntoElement, LineLayout,
    ObjectFit, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    StrikethroughStyle, Styled as _, StyledImage as _, StyledText, TextAlign, TextLayout,
    UnderlineStyle, WeakEntity, WrapBoundary, WrappedLineLayout, canvas, div, fill, img, point,
    prelude::FluentBuilder as _, px, relative, rems, size,
};
use markdown::{
    Block, BlockKind, Callout, CalloutTone, CodeBlock, ColumnAlignment, Footnote, Heading, Image,
    InlineStyle, InlineText, MarkdownList, Property, Table, TocEntry,
};

use crate::MarkdownPreview;
use crate::code_highlight::CodeHighlights;
use crate::image_cache::PreviewImageCache;

const MAX_READING_WIDTH_REMS: f32 = 38.;
const BODY_LINE_HEIGHT: f32 = 1.62;
const NOTE_LINE_HEIGHT: f32 = 1.5;
const TABLE_CELL_MIN_REMS: f32 = 6.;
const TOC_INDENT_REMS: f32 = 1.25;

pub(crate) struct BlockLayout {
    pub(crate) font_family: SharedString,
    pub(crate) inline_code_family: SharedString,
    pub(crate) note_reference_family: SharedString,
    pub(crate) font_scale: f32,
    pub(crate) readable_line_length: bool,
    pub(crate) side_padding: Pixels,
    pub(crate) code_highlights: Arc<CodeHighlights>,
    pub(crate) preview: WeakEntity<MarkdownPreview>,
}

pub(crate) fn render_block(
    block: &Block,
    row_id: u64,
    list_items: Option<Range<usize>>,
    base_dir: Option<&Arc<Path>>,
    image_cache: &Entity<PreviewImageCache>,
    layout: &BlockLayout,
    cx: &mut App,
) -> AnyElement {
    let BlockLayout {
        font_family,
        inline_code_family,
        note_reference_family,
        font_scale,
        readable_line_length,
        side_padding,
        code_highlights,
        preview,
    } = layout;
    let font_scale = *font_scale;
    let mut renderer = BlockRenderer::new(base_dir, image_cache, code_highlights, preview, cx);
    renderer.font_scale = font_scale;
    renderer.palette.inline_code_font_family = inline_code_family.clone();
    renderer.palette.note_reference_font_family = note_reference_family.clone();
    let (content, continues_list) = match (block.kind(), list_items) {
        (BlockKind::List(list), Some(items)) => {
            let continues = items.end < list.items().len();
            (renderer.render_list_items(list, items), continues)
        }
        (kind, _) => (renderer.render_kind(kind), false),
    };
    let heading_level = match block.kind() {
        BlockKind::Heading(heading) => Some(heading.level()),
        _ => None,
    };
    let is_note = matches!(block.kind(), BlockKind::Footnote(_));

    div()
        .id(("block", row_id))
        .font_family(font_family.clone())
        .text_size(rems(font_scale))
        .w_full()
        .flex()
        .justify_center()
        .px(*side_padding)
        .child(
            div()
                .w_full()
                .when(*readable_line_length, |this| {
                    this.max_w(rems(MAX_READING_WIDTH_REMS * font_scale))
                })
                .map(|this| {
                    if continues_list {
                        this.pb_1()
                    } else if heading_level == Some(1) {
                        this.pb_3()
                    } else if heading_level.is_some() || is_note {
                        this.pb_2()
                    } else {
                        this.pb(rems(0.875 * font_scale))
                    }
                })
                .child(content),
        )
        .into_any_element()
}

struct Palette {
    foreground: Hsla,
    muted: Hsla,
    muted_foreground: Hsla,
    border: Hsla,
    link: Hsla,
    primary: Hsla,
    highlight: Hsla,
    highlight_opacity: f32,
    code_chip: Hsla,
    info: Hsla,
    success: Hsla,
    warning: Hsla,
    danger: Hsla,
    table_head: Hsla,
    code_background: Hsla,
    quote_border: Hsla,
    radius: Pixels,
    radius_lg: Pixels,
    ui_font_family: SharedString,
    mono_font_family: SharedString,
    inline_code_font_family: SharedString,
    note_reference_font_family: SharedString,
    task_done_bg: Hsla,
}

struct BlockRenderer<'a> {
    base_dir: Option<&'a Arc<Path>>,
    image_cache: &'a Entity<PreviewImageCache>,
    code_highlights: &'a CodeHighlights,
    preview: &'a WeakEntity<MarkdownPreview>,
    palette: Palette,
    next_id: usize,
    font_scale: f32,
    line_height: f32,
}

impl<'a> BlockRenderer<'a> {
    fn new(
        base_dir: Option<&'a Arc<Path>>,
        image_cache: &'a Entity<PreviewImageCache>,
        code_highlights: &'a CodeHighlights,
        preview: &'a WeakEntity<MarkdownPreview>,
        cx: &App,
    ) -> Self {
        let theme = cx.theme();
        let highlight_opacity = if theme.is_dark() { 0.3 } else { 0.18 };
        Self {
            base_dir,
            image_cache,
            code_highlights,
            preview,
            palette: Palette {
                foreground: theme.foreground,
                muted: theme.muted,
                muted_foreground: theme.muted_foreground,
                border: theme.border,
                link: theme.link,
                primary: theme.primary,
                highlight: theme.primary.opacity(highlight_opacity),
                highlight_opacity,
                code_chip: theme
                    .foreground
                    .opacity(if theme.is_dark() { 0.1 } else { 0.07 }),
                info: theme.info,
                success: theme.success,
                warning: theme.warning,
                danger: theme.danger,
                table_head: theme.foreground.opacity(0.045),
                code_background: theme.foreground.opacity(0.04),
                quote_border: theme.foreground.opacity(0.24),
                radius: theme.radius,
                radius_lg: theme.radius_lg,
                ui_font_family: theme.font_family.clone(),
                mono_font_family: theme.mono_font_family.clone(),
                inline_code_font_family: theme.mono_font_family.clone(),
                note_reference_font_family: theme.font_family.clone(),
                task_done_bg: theme.muted_foreground.opacity(if theme.is_dark() {
                    0.2
                } else {
                    0.16
                }),
            },
            next_id: 0,
            font_scale: 1.,
            line_height: BODY_LINE_HEIGHT,
        }
    }

    fn next_id(&mut self, kind: &'static str) -> ElementId {
        self.next_id += 1;
        (kind, self.next_id).into()
    }

    fn render_kind(&mut self, kind: &BlockKind) -> AnyElement {
        match kind {
            BlockKind::Heading(heading) => self.render_heading(heading),
            BlockKind::Paragraph(text) => self.render_paragraph(text),
            BlockKind::Image(image) => self.render_image(image),
            BlockKind::Code(code) => self.render_code(code),
            BlockKind::Quote(children) => self.render_quote(children),
            BlockKind::Callout(callout) => self.render_callout(callout),
            BlockKind::FrontMatter(properties) => self.render_properties(properties),
            BlockKind::List(list) => self.render_list(list),
            BlockKind::Table(table) => self.render_table(table),
            BlockKind::Footnote(note) => self.render_footnote(note),
            BlockKind::Html(html) => self.render_html(html),
            BlockKind::TableOfContents(entries) => self.render_contents(entries),
            BlockKind::Rule => div()
                .w_full()
                .my_4()
                .border_b_1()
                .border_color(self.palette.border)
                .into_any_element(),
        }
    }

    fn render_children(&mut self, children: &[BlockKind]) -> AnyElement {
        let children: Vec<_> = children.iter().map(|kind| self.render_kind(kind)).collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .min_w_0()
            .children(children)
            .into_any_element()
    }

    fn render_item_children(&mut self, children: &[BlockKind]) -> AnyElement {
        let mut column = div().flex().flex_col().min_w_0();
        for (ix, kind) in children.iter().enumerate() {
            let nested_list = matches!(kind, BlockKind::List(_));
            let element = self.render_kind(kind);
            column = column.child(
                div()
                    .when(ix > 0, |this| {
                        if nested_list {
                            this.mt_1()
                        } else {
                            this.mt_3()
                        }
                    })
                    .child(element),
            );
        }
        column.into_any_element()
    }

    fn render_heading(&mut self, heading: &Heading) -> AnyElement {
        let text = self.render_inline(heading.text());
        let level = heading.level();
        let scale = self.font_scale;
        div()
            .font_weight(match level {
                1..=4 => FontWeight::SEMIBOLD,
                _ => FontWeight::MEDIUM,
            })
            .map(|this| match level {
                1 => this
                    .pt(rems(0.5 * scale))
                    .line_height(relative(1.25))
                    .text_size(rems(1.625 * scale)),
                2 => this
                    .pt(rems(scale))
                    .line_height(relative(1.3))
                    .text_size(rems(1.3125 * scale)),
                3 => this
                    .pt(rems(0.75 * scale))
                    .line_height(relative(1.35))
                    .text_size(rems(1.125 * scale)),
                4 => this
                    .pt(rems(0.625 * scale))
                    .line_height(relative(1.4))
                    .text_size(rems(1.0625 * scale)),
                5 => this
                    .pt(rems(0.625 * scale))
                    .line_height(relative(1.4))
                    .text_size(rems(scale)),
                _ => this
                    .pt(rems(0.625 * scale))
                    .line_height(relative(1.4))
                    .text_size(rems(0.9375 * scale))
                    .text_color(self.palette.muted_foreground),
            })
            .child(text)
            .into_any_element()
    }

    fn render_paragraph(&mut self, text: &InlineText) -> AnyElement {
        div()
            .line_height(relative(self.line_height))
            .child(self.render_inline(text))
            .into_any_element()
    }

    fn render_inline(&mut self, text: &InlineText) -> AnyElement {
        let palette = &self.palette;
        let highlights = text
            .runs()
            .iter()
            .map(|run| (run.range(), highlight_style(run.style(), palette)));
        let family_overrides = text.runs().iter().filter_map(|run| {
            if run.style().contains(InlineStyle::CODE) {
                Some((run.range(), palette.inline_code_font_family.clone()))
            } else if run.style().contains(InlineStyle::FOOTNOTE) {
                Some((run.range(), palette.note_reference_font_family.clone()))
            } else {
                None
            }
        });
        let styled = StyledText::new(SharedString::from(text.text().clone()))
            .with_highlights(highlights)
            .with_font_family_overrides(family_overrides);
        let backgrounds = run_backgrounds(text, palette);
        let layout = styled.layout().clone();
        let radius = palette.radius * 0.75;

        let element = if text.links().is_empty() {
            styled.into_any_element()
        } else {
            let ranges = text.links().iter().map(|link| link.range()).collect();
            let urls: Vec<Arc<str>> = text.links().iter().map(|link| link.url().clone()).collect();
            let base_dir = self.base_dir.cloned();
            let preview = self.preview.clone();
            InteractiveText::new(self.next_id("inline"), styled)
                .on_click(ranges, move |ix, window, cx| {
                    open_link(&urls[ix], base_dir.as_deref(), &preview, window, cx);
                })
                .into_any_element()
        };
        if backgrounds.is_empty() {
            return element;
        }
        // EXTERNAL(gpui): StyledText run backgrounds are square and fill the line height; paint rounded chips on a canvas behind the text.
        let source = text.text().clone();
        div()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        paint_run_backgrounds(&layout, &source, &backgrounds, radius, window);
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(element)
            .into_any_element()
    }

    fn render_image(&mut self, image: &Image) -> AnyElement {
        let alt = SharedString::from(image.alt().clone());
        let url = SharedString::from(image.url().clone());
        let palette = &self.palette;
        let (foreground, muted, muted_foreground, border, radius) = (
            palette.foreground,
            palette.muted,
            palette.muted_foreground,
            palette.border,
            palette.radius_lg,
        );
        let font_scale = self.font_scale;
        let fallback = move || {
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .rounded(radius)
                .border_1()
                .border_color(border)
                .bg(muted.opacity(0.5))
                .text_size(rems(0.875 * font_scale))
                .text_color(muted_foreground)
                .child(
                    Icon::new(AssetIcon::ImageOff)
                        .small()
                        .text_color(muted_foreground),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .when(!alt.is_empty(), |this| {
                            this.child(div().text_color(foreground).child(alt.clone()))
                        })
                        .child(
                            div()
                                .truncate()
                                .child(SharedString::from(format!("Couldn’t load {url}"))),
                        ),
                )
                .into_any_element()
        };
        match resolve_image(image.url(), self.base_dir.map(|dir| &**dir)) {
            Some(source) => img(source)
                .image_cache(self.image_cache)
                .max_w_full()
                .object_fit(ObjectFit::ScaleDown)
                .with_fallback(fallback)
                .into_any_element(),
            None => fallback(),
        }
    }

    fn render_code(&mut self, code: &CodeBlock) -> AnyElement {
        let scroll_id = self.next_id("code");
        let copy_id = self.next_id("copy-code");
        let palette = &self.palette;
        let copy = gpui_kit::component::clipboard::Clipboard::new(copy_id)
            .value(SharedString::from(code.code().clone()))
            .accessibility_label("Copy code")
            .tooltip("Copy code");
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .rounded(palette.radius_lg)
            .border_1()
            .border_color(palette.border)
            .bg(palette.code_background)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .pl_4()
                    .pr_2()
                    .pt_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(palette.ui_font_family.clone())
                            .font_weight(FontWeight::MEDIUM)
                            .text_xs()
                            .text_color(palette.muted_foreground)
                            .children(
                                code.language()
                                    .map(|language| SharedString::from(language.clone())),
                            ),
                    )
                    .child(copy.xsmall()),
            )
            .child(
                div()
                    .id(scroll_id)
                    .flex()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .px_4()
                    .pt_1()
                    .pb_3()
                    .font_family(palette.mono_font_family.clone())
                    .text_size(rems(0.8125 * self.font_scale))
                    .line_height(relative(1.6))
                    .whitespace_nowrap()
                    .child(div().flex_none().child(self.render_code_text(code))),
            )
            .into_any_element()
    }

    fn render_code_text(&self, code: &CodeBlock) -> AnyElement {
        let text = SharedString::from(code.code().clone());
        match self.code_highlights.get(code) {
            Some(tokens) => StyledText::new(text)
                .with_highlights(tokens.iter().cloned())
                .into_any_element(),
            None => text.into_any_element(),
        }
    }

    fn render_callout(&mut self, callout: &Callout) -> AnyElement {
        let (color, icon) = callout_look(callout.tone(), &self.palette);
        let highlight = std::mem::replace(
            &mut self.palette.highlight,
            color.opacity(self.palette.highlight_opacity + 0.1),
        );
        let title = match callout.title() {
            Some(title) => self.render_inline(title),
            None => SharedString::from(capitalized(callout.kind())).into_any_element(),
        };
        let children =
            (!callout.children().is_empty()).then(|| self.render_children(callout.children()));
        self.palette.highlight = highlight;
        let palette = &self.palette;
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_4()
            .py_3()
            .rounded(palette.radius_lg)
            .border_1()
            .border_color(color.opacity(0.18))
            .bg(color.opacity(0.075))
            .line_height(relative(self.line_height))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(icon.small().text_color(color))
                    .child(div().min_w_0().child(title)),
            )
            .children(children)
            .into_any_element()
    }

    fn render_properties(&mut self, properties: &[Property]) -> AnyElement {
        let palette = &self.palette;
        let rows = properties.iter().map(|property| {
            div()
                .flex()
                .flex_row()
                .w_full()
                .gap_4()
                .child(
                    div()
                        .flex_none()
                        .w(relative(0.3))
                        .max_w(rems(7.))
                        .truncate()
                        .text_color(palette.muted_foreground)
                        .child(SharedString::from(property.key().clone())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(SharedString::from(property.value().clone())),
                )
        });
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap_1()
            .pb_4()
            .border_b_1()
            .border_color(palette.border)
            .text_size(rems(0.8125 * self.font_scale))
            .line_height(relative(1.5))
            .children(rows)
            .into_any_element()
    }

    fn render_quote(&mut self, children: &[BlockKind]) -> AnyElement {
        let children = self.render_children(children);
        div()
            .pl_4()
            .border_l_2()
            .border_color(self.palette.quote_border)
            .text_color(self.palette.muted_foreground)
            .child(children)
            .into_any_element()
    }

    fn render_list(&mut self, list: &MarkdownList) -> AnyElement {
        self.render_list_items(list, 0..list.items().len())
    }

    fn render_list_items(&mut self, list: &MarkdownList, range: Range<usize>) -> AnyElement {
        let first_item = range.start;
        let lane = match list.start() {
            Some(start) => {
                let last = start.saturating_add(list.items().len().saturating_sub(1) as u64);
                let digits = last.checked_ilog10().unwrap_or(0) + 1;
                (digits as f32 * 0.6 + 0.5) * self.font_scale
            }
            None => self.font_scale,
        }
        .max(1.);
        let items: Vec<_> = list.items()[range]
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let marker = match (item.task(), list.start()) {
                    (Some(checked), _) => div()
                        .mt(rems((self.line_height * self.font_scale - 1.) / 2.))
                        .child(self.render_task_marker(checked))
                        .into_any_element(),
                    (None, Some(start)) => div()
                        .text_color(self.palette.muted_foreground)
                        .child(SharedString::from(format!(
                            "{}.",
                            start + (first_item + ix) as u64
                        )))
                        .into_any_element(),
                    (None, None) => div()
                        .text_color(self.palette.muted_foreground)
                        .child("•")
                        .into_any_element(),
                };
                let done = item.task() == Some(true);
                let content = self.render_item_children(item.children());
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .line_height(relative(self.line_height))
                    .when(done, |this| this.text_color(self.palette.muted_foreground))
                    .child(
                        div()
                            .flex_none()
                            .w(rems(lane))
                            .flex()
                            .justify_end()
                            .child(marker),
                    )
                    .child(div().flex_1().min_w_0().child(content))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(items)
            .into_any_element()
    }

    fn render_task_marker(&self, checked: bool) -> AnyElement {
        let palette = &self.palette;
        div()
            .size_4()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .map(|this| {
                if checked {
                    this.bg(palette.task_done_bg).child(
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(palette.muted_foreground),
                    )
                } else {
                    this.border_1().border_color(palette.quote_border)
                }
            })
            .into_any_element()
    }

    fn render_table(&mut self, table: &Table) -> AnyElement {
        let alignments = table.alignments().to_vec();
        let header = self.render_table_row(table.header(), &alignments, true);
        let rows: Vec<_> = table
            .rows()
            .iter()
            .map(|row| self.render_table_row(row, &alignments, false))
            .collect();
        let min_width = rems(TABLE_CELL_MIN_REMS * alignments.len() as f32);
        div()
            .id(self.next_id("table"))
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .rounded(self.palette.radius_lg)
            .border_1()
            .border_color(self.palette.border)
            .child(div().w_full().min_w(min_width).child(header).children(rows))
            .into_any_element()
    }

    fn render_table_row(
        &mut self,
        cells: &[InlineText],
        alignments: &[ColumnAlignment],
        is_header: bool,
    ) -> AnyElement {
        let cells: Vec<_> = alignments
            .iter()
            .enumerate()
            .map(|(ix, alignment)| {
                let content = cells.get(ix).map(|cell| self.render_inline(cell));
                div()
                    .flex_1()
                    .min_w(rems(TABLE_CELL_MIN_REMS))
                    .px_3()
                    .py_2()
                    .map(|this| match alignment {
                        ColumnAlignment::Center => this.text_center(),
                        ColumnAlignment::Right => this.text_right(),
                        ColumnAlignment::Left | ColumnAlignment::None => this,
                    })
                    .children(content)
            })
            .collect();
        div()
            .flex()
            .flex_row()
            .when(is_header, |this| {
                this.bg(self.palette.table_head)
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!is_header, |this| {
                this.border_t_1().border_color(self.palette.border)
            })
            .children(cells)
            .into_any_element()
    }

    fn render_footnote(&mut self, note: &Footnote) -> AnyElement {
        let body_line_height = std::mem::replace(&mut self.line_height, NOTE_LINE_HEIGHT);
        let children = self.render_children(note.children());
        self.line_height = body_line_height;
        let palette = &self.palette;
        let number = div()
            .flex()
            .flex_none()
            .justify_end()
            .min_w(rems(1.5 * self.font_scale))
            .line_height(relative(NOTE_LINE_HEIGHT))
            .text_color(palette.muted_foreground)
            .font_features(tabular_nums())
            .child(SharedString::from(format!("{}.", note.number())));
        let row = div()
            .flex()
            .flex_row()
            .gap_2()
            .child(number)
            .child(div().flex_1().min_w_0().child(children));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(rems(0.875 * self.font_scale))
            .when(note.starts_notes(), |this| {
                this.pt_2().child(
                    div()
                        .w(rems(4. * self.font_scale))
                        .border_t_1()
                        .border_color(palette.border),
                )
            })
            .child(row)
            .into_any_element()
    }

    fn render_contents(&mut self, entries: &[TocEntry]) -> AnyElement {
        let palette = &self.palette;
        let label = div()
            .text_size(rems(0.875 * self.font_scale))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.muted_foreground)
            .child("Contents");
        if entries.is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label)
                .child(
                    div()
                        .text_color(palette.muted_foreground)
                        .child("Headings you add appear here."),
                )
                .into_any_element();
        }
        let depths = markdown::indent_levels(entries.iter().map(TocEntry::level));
        let (link, foreground) = (palette.link, palette.foreground);
        let rows: Vec<_> = entries
            .iter()
            .zip(depths)
            .map(|(entry, depth)| {
                let anchor = entry.anchor().clone();
                let preview = self.preview.clone();
                div()
                    .id(self.next_id("contents-entry"))
                    .pl(rems(TOC_INDENT_REMS * self.font_scale * depth as f32))
                    .text_color(foreground)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(link))
                    .on_click(move |_, _, cx| {
                        preview
                            .update(cx, |preview, cx| preview.reveal_heading(&anchor, cx))
                            .ok();
                    })
                    .child(SharedString::from(entry.text().clone()))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .line_height(relative(self.line_height))
            .child(label)
            .child(div().flex().flex_col().children(rows))
            .into_any_element()
    }

    fn render_html(&mut self, html: &Arc<str>) -> AnyElement {
        div()
            .font_family(self.palette.mono_font_family.clone())
            .text_size(rems(0.875 * self.font_scale))
            .text_color(self.palette.muted_foreground)
            .child(SharedString::from(html.clone()))
            .into_any_element()
    }
}

fn highlight_style(style: InlineStyle, palette: &Palette) -> HighlightStyle {
    let mut highlight = HighlightStyle::default();
    if style.contains(InlineStyle::STRONG) {
        highlight.font_weight = Some(FontWeight::BOLD);
    }
    if style.contains(InlineStyle::EMPHASIS) {
        highlight.font_style = Some(FontStyle::Italic);
    }
    if style.contains(InlineStyle::STRIKETHROUGH) {
        highlight.strikethrough = Some(StrikethroughStyle {
            thickness: px(1.),
            color: Some(palette.foreground),
        });
    }
    if style.contains(InlineStyle::LINK) {
        highlight.underline = Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(palette.primary),
            wavy: false,
        });
    }
    highlight
}

fn callout_look(tone: CalloutTone, palette: &Palette) -> (Hsla, Icon) {
    match tone {
        CalloutTone::Tip => (palette.success, Icon::new(AssetIcon::Lightbulb)),
        CalloutTone::Success => (palette.success, Icon::new(IconName::CircleCheck)),
        CalloutTone::Question => (palette.warning, Icon::new(AssetIcon::CircleQuestionMark)),
        CalloutTone::Warning => (palette.warning, Icon::new(IconName::TriangleAlert)),
        CalloutTone::Danger => (palette.danger, Icon::new(IconName::CircleX)),
        CalloutTone::Quote => (palette.muted_foreground, Icon::new(AssetIcon::Quote)),
        CalloutTone::Note => (palette.info, Icon::new(IconName::Info)),
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[derive(Clone)]
pub(crate) struct InlineFamilies {
    pub(crate) code: SharedString,
    pub(crate) note: SharedString,
}

// EXTERNAL(macos): System serif fonts such as Charter lack superscripts ⁴–⁹; Georgia includes all ten.
const NOTE_REFERENCE_ALTERNATES: [&str; 1] = ["Georgia"];

pub(crate) fn note_reference_family(text_family: &SharedString, cx: &App) -> SharedString {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    let text_system = cx.text_system();
    let has_digits = |family: &SharedString, installed: bool| {
        let font_id = text_system.resolve_font(&gpui_kit::font(family.clone()));
        // EXTERNAL(gpui): `resolve_font` returns a fallback font instead of failing for uninstalled families.
        if installed
            && text_system
                .get_font_for_id(font_id)
                .is_none_or(|font| font.family != *family)
        {
            return false;
        }
        DIGITS
            .iter()
            .all(|&digit| text_system.advance(font_id, px(16.), digit).is_ok())
    };
    if has_digits(text_family, false) {
        return text_family.clone();
    }
    NOTE_REFERENCE_ALTERNATES
        .iter()
        .map(|family| SharedString::from(*family))
        .find(|family| has_digits(family, true))
        .unwrap_or_else(|| text_family.clone())
}

// EXTERNAL(gpui): StyledText shapes a line at one font size; match body x-height via an installed monospace alternate.
const INLINE_CODE_ALTERNATES: [&str; 1] = ["PT Mono"];

pub(crate) fn inline_code_family(
    text_family: &SharedString,
    mono_family: &SharedString,
    cx: &App,
) -> SharedString {
    let text_system = cx.text_system();
    let size = px(100.);
    let x_height = |family: &SharedString, installed: bool| {
        let font_id = text_system.resolve_font(&gpui_kit::font(family.clone()));
        // EXTERNAL(gpui): `resolve_font` returns a fallback font instead of failing for uninstalled families.
        if installed && text_system.get_font_for_id(font_id)?.family != *family {
            return None;
        }
        Some(text_system.x_height(font_id, size) / size)
    };
    let Some(text) = x_height(text_family, false).filter(|height| *height > 0.) else {
        return mono_family.clone();
    };
    let distance = |height: f32| (height / text).ln().abs();
    let mut best_family = mono_family.clone();
    let mut best_distance = x_height(mono_family, false).map_or(f32::MAX, distance);
    for family in INLINE_CODE_ALTERNATES {
        let family = SharedString::from(family);
        if let Some(height) = x_height(&family, true)
            && distance(height) < best_distance
        {
            best_family = family;
            best_distance = distance(height);
        }
    }
    best_family
}

fn run_backgrounds(text: &InlineText, palette: &Palette) -> Vec<(Range<usize>, Hsla)> {
    let mut backgrounds: Vec<(Range<usize>, Hsla)> = Vec::new();
    for run in text.runs() {
        let tint = if run.style().contains(InlineStyle::HIGHLIGHT) {
            palette.highlight
        } else if run.style().contains(InlineStyle::CODE) {
            palette.code_chip
        } else {
            continue;
        };
        match backgrounds.last_mut() {
            Some((range, last)) if *last == tint && range.end == run.range().start => {
                range.end = run.range().end;
            }
            _ => backgrounds.push((run.range(), tint)),
        }
    }
    backgrounds
}

struct LineStart {
    byte_offset: usize,
    visual_row: usize,
}

// EXTERNAL(gpui): `TextLayout::position_for_index` omits alignment offsets; compute aligned spans from `WrappedLineLayout`.
fn paint_run_backgrounds(
    layout: &TextLayout,
    text: &str,
    backgrounds: &[(Range<usize>, Hsla)],
    radius: Pixels,
    window: &mut gpui_kit::Window,
) {
    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let align = window.text_style().text_align;
    let height = line_height * 0.78;
    let inset = (line_height - height) / 2.;
    let pad = px(3.);

    let lines = layout.line_layouts();
    let mut starts = Vec::with_capacity(lines.len());
    let (mut offset, mut row) = (0, 0);
    for line in &lines {
        starts.push(LineStart {
            byte_offset: offset,
            visual_row: row,
        });
        offset += line.len() + 1;
        row += line.wrap_boundaries.len() + 1;
    }

    for (range, color) in backgrounds {
        let first = starts
            .partition_point(|start| start.byte_offset <= range.start)
            .saturating_sub(1);
        for (line, start) in lines.iter().zip(&starts).skip(first) {
            if start.byte_offset >= range.end {
                break;
            }
            let local = range.start.saturating_sub(start.byte_offset)
                ..(range.end - start.byte_offset).min(line.len());
            let Some(line_text) = text.get(start.byte_offset..start.byte_offset + line.len())
            else {
                break;
            };
            let mut chip = |row: usize, x_range: Range<Pixels>| {
                let y = bounds.top() + line_height * (start.visual_row + row) as f32 + inset;
                let quad = Bounds::new(
                    point(bounds.left() + x_range.start - pad, y),
                    size(x_range.end - x_range.start + pad * 2., height),
                );
                window.paint_quad(fill(quad, *color).corner_radii(radius));
            };
            line_spans(line, line_text, local, bounds.size.width, align, &mut chip);
        }
    }
}

fn line_spans(
    line: &WrappedLineLayout,
    text: &str,
    range: Range<usize>,
    width: Pixels,
    align: TextAlign,
    span: &mut impl FnMut(usize, Range<Pixels>),
) {
    let shaped = &line.unwrapped_layout;
    let glyph = |boundary: &WrapBoundary| &shaped.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
    let boundary = |ix: usize| glyph(&line.wrap_boundaries[ix]);
    let rows = line.wrap_boundaries.len() + 1;
    let row_start = |row: usize| match row {
        0 => (0, Pixels::ZERO),
        row => (boundary(row - 1).index, boundary(row - 1).position.x),
    };
    let row_end = |row: usize| {
        if row + 1 < rows {
            (boundary(row).index, boundary(row).position.x)
        } else {
            (shaped.len, shaped.width)
        }
    };

    let mut row = line
        .wrap_boundaries
        .partition_point(|boundary| glyph(boundary).index <= range.start);
    while row < rows {
        let (start_ix, start_x) = row_start(row);
        let (end_ix, end_x) = row_end(row);
        if start_ix >= range.end {
            break;
        }
        let from = range.start.max(start_ix);
        let mut to = range.end.min(end_ix);
        // EXTERNAL(gpui): Wrapped rows retain the trailing wrap whitespace in their glyph index range.
        if row + 1 < rows && to == end_ix && from < to {
            to = from + text[from..to].trim_end().len();
        }
        if from < to {
            let left = match align {
                TextAlign::Left => Pixels::ZERO,
                TextAlign::Center => (width - (end_x - start_x)) / 2.,
                TextAlign::Right => width - (end_x - start_x),
            };
            span(
                row,
                left + x_for_index(shaped, from) - start_x
                    ..left + x_for_index(shaped, to) - start_x,
            );
        }
        row += 1;
    }
}

fn x_for_index(line: &LineLayout, index: usize) -> Pixels {
    let run = line
        .runs
        .partition_point(|run| run.glyphs.last().is_none_or(|glyph| glyph.index < index));
    line.runs
        .get(run)
        .and_then(|run| {
            let glyph = run.glyphs.partition_point(|glyph| glyph.index < index);
            run.glyphs.get(glyph)
        })
        .map_or(line.width, |glyph| glyph.position.x)
}

fn has_scheme(url: &str) -> bool {
    !url.contains(char::is_whitespace)
        && url.split_once(':').is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

fn link_path(url: &str) -> Option<PathBuf> {
    let path = url
        .split(['#', '?'])
        .next()
        .filter(|path| !path.is_empty())?;
    Some(PathBuf::from(markdown::percent_decoded(path).into_owned()))
}

fn resolve_path(url: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    let path = link_path(url)?;
    if path.is_absolute() {
        Some(path)
    } else {
        base_dir.map(|dir| dir.join(path))
    }
}

fn resolve_image(url: &str, base_dir: Option<&Path>) -> Option<gpui_kit::ImageSource> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Some(SharedString::from(url.to_string()).into());
    }
    if has_scheme(url) {
        return None;
    }
    resolve_path(url, base_dir).map(Into::into)
}

fn open_link(
    url: &str,
    base_dir: Option<&Path>,
    preview: &WeakEntity<MarkdownPreview>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    if let Some(fragment) = url.strip_prefix('#') {
        let found = preview
            .update(cx, |preview, cx| preview.reveal_heading(fragment, cx))
            .unwrap_or(true);
        if !found && !fragment.is_empty() {
            window.push_notification(
                Notification::info(format!(
                    "This note has no heading “{}”.",
                    markdown::percent_decoded(fragment)
                )),
                cx,
            );
        }
        return;
    }
    if has_scheme(url) {
        cx.open_url(url);
        return;
    }
    let Some(link) = link_path(url) else {
        return;
    };
    if is_markdown_path(&link) {
        let path = resolve_path(url, base_dir).unwrap_or_else(|| link.clone());
        let heading = url
            .split_once('#')
            .map(|(_, fragment)| fragment.to_string())
            .filter(|fragment| !fragment.is_empty());
        window.dispatch_action(
            Box::new(crate::OpenLinkedFile {
                path,
                link,
                heading,
            }),
            cx,
        );
    } else if let Some(path) = resolve_path(url, base_dir) {
        cx.open_with_system(&path);
    }
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_url_schemes_but_not_windows_drives_or_paths() {
        assert!(has_scheme("https://example.com"));
        assert!(has_scheme("mailto:me@example.com"));
        assert!(!has_scheme("notes/today.md"));
        assert!(!has_scheme("Re: meeting.md"));
        assert!(!has_scheme("C:\\notes.md"));
    }

    #[test]
    fn resolves_relative_paths_against_the_document() {
        let base = Path::new("/docs");
        assert_eq!(
            resolve_path("img/cat.png", Some(base)),
            Some(PathBuf::from("/docs/img/cat.png"))
        );
        assert_eq!(
            resolve_path("other.md#section", Some(base)),
            Some(PathBuf::from("/docs/other.md"))
        );
        assert_eq!(resolve_path("cat.png", None), None);
        assert_eq!(
            resolve_path("My%20Notes/caf%C3%A9.md", Some(base)),
            Some(PathBuf::from("/docs/My Notes/café.md"))
        );
        assert_eq!(
            resolve_path("100%25%zz.md", Some(base)),
            Some(PathBuf::from("/docs/100%%zz.md"))
        );
        assert_eq!(
            resolve_path("/abs/cat.png", None),
            Some(PathBuf::from("/abs/cat.png"))
        );
    }
}
