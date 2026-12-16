//! Settings: sections in a sidebar on the window chrome, the chosen section
//! on the document sheet, in one reading-width column.

mod shortcuts;

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::Select;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, ThemeConfig,
    TitleBar, try_parse_color,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, relative,
    rems,
};

use crate::SETTINGS_KEY_CONTEXT;
use crate::default_app::{self, Handler};
use crate::settings_file;
use crate::theme::{self, Appearance};
use crate::typography::{Pane, Typography};
use crate::workspace::{
    CloseSettings, LayoutMode, SHEET_INSET_REMS, SIDEBAR_WIDTH_REMS, TITLE_BAR_REMS,
};

/// The reading column's maximum width: wide enough for labels, controls, and choice cards.
const COLUMN_REMS: f32 = 42.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Typography,
    Editor,
    Shortcuts,
}

impl Section {
    const ALL: [Self; 4] = [
        Self::Appearance,
        Self::Typography,
        Self::Editor,
        Self::Shortcuts,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Typography => "Typography",
            Self::Editor => "Editor",
            Self::Shortcuts => "Shortcuts",
        }
    }

    fn icon(self) -> AssetIcon {
        match self {
            Self::Appearance => AssetIcon::Palette,
            Self::Typography => AssetIcon::ALargeSmall,
            Self::Editor => AssetIcon::FileText,
            Self::Shortcuts => AssetIcon::Keyboard,
        }
    }
}

/// The saved line-numbers setting changed; the window applies it at once.
pub(crate) struct LineNumbersChanged(pub(crate) bool);

/// The saved relative-line-numbers setting changed; the window applies it
/// at once.
pub(crate) struct RelativeLineNumbersChanged(pub(crate) bool);

pub(crate) struct SettingsView {
    /// The workspace sidebar's width, so the sheet's edge stays put as
    /// Settings opens. Unset, the sidebar's default.
    sidebar_width: Option<gpui_kit::Pixels>,
    section: Section,
    typography: Entity<Typography>,
    /// The saved setting, not a window's temporary toggle.
    line_numbers: bool,
    relative_line_numbers: bool,
    readable_line_length: bool,
    linting: bool,
    lint_issues: bool,
    lint_on_save: bool,
    attachments_in_assets: bool,
    vim_mode: bool,
    absolute_line_numbers_in_insert: bool,
    /// The layout new windows open in.
    default_layout: LayoutMode,
    /// The app Finder opens Markdown files in; `None` when Neon can't be it.
    markdown_handler: Option<Handler>,
    /// macOS's confirmation to make Neon that app is showing.
    asking_default_app: bool,
    /// Filters the Shortcuts section by command name.
    shortcut_query: Entity<InputState>,
    shortcuts: Vec<shortcuts::Group>,
    focus_handle: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<LineNumbersChanged> for SettingsView {}
impl EventEmitter<RelativeLineNumbersChanged> for SettingsView {}

impl SettingsView {
    pub(crate) fn new(
        typography: Entity<Typography>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shortcut_query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts"));
        let subscriptions = [
            cx.subscribe(&shortcut_query, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Toggle Vim Mode flips the setting while this may be showing.
            settings_file::observe(cx, |this, cx| {
                let vim_mode = settings_file::vim_mode(cx);
                if this.vim_mode != vim_mode {
                    this.vim_mode = vim_mode;
                    cx.notify();
                }
            }),
        ];
        let saved = settings_file::saved(cx);
        Self {
            sidebar_width: None,
            section: Section::Appearance,
            typography,
            line_numbers: saved.line_numbers,
            relative_line_numbers: saved.relative_line_numbers,
            readable_line_length: saved.readable_line_length,
            linting: saved.linting,
            lint_issues: saved.lint_issues,
            lint_on_save: saved.lint_on_save,
            attachments_in_assets: saved.attachments_in_assets,
            vim_mode: saved.vim_mode,
            absolute_line_numbers_in_insert: saved.absolute_line_numbers_in_insert,
            default_layout: saved.default_layout,
            // Read when Settings opens: asking macOS on every new window
            // would slow it down for a row that may never be seen.
            markdown_handler: None,
            asking_default_app: false,
            shortcut_query,
            // Built on first open so launching a window does not walk every keybinding.
            shortcuts: Vec::new(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn set_sidebar_width(&mut self, width: gpui_kit::Pixels, cx: &mut Context<Self>) {
        if self.sidebar_width != Some(width) {
            self.sidebar_width = Some(width);
            cx.notify();
        }
    }

    /// Keep picker entities only while their settings section is visible.
    pub(crate) fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Another window may have changed the saved settings since this opened.
        if open {
            if self.shortcuts.is_empty() {
                self.shortcuts = shortcuts::all(cx);
            }
            let saved = settings_file::saved(cx);
            self.line_numbers = saved.line_numbers;
            self.relative_line_numbers = saved.relative_line_numbers;
            self.readable_line_length = saved.readable_line_length;
            self.linting = saved.linting;
            self.lint_issues = saved.lint_issues;
            self.lint_on_save = saved.lint_on_save;
            self.attachments_in_assets = saved.attachments_in_assets;
            self.vim_mode = saved.vim_mode;
            self.absolute_line_numbers_in_insert = saved.absolute_line_numbers_in_insert;
            self.default_layout = saved.default_layout;
            // The user may have picked another app in Finder since.
            self.markdown_handler = default_app::current();
        }
        self.typography.update(cx, |typography, cx| {
            if open && self.section == Section::Typography {
                typography.show_pickers(window, cx);
            } else {
                typography.hide_pickers();
            }
        });
    }

    pub(crate) fn focus_current(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section == Section::Shortcuts {
            self.shortcut_query
                .update(cx, |query, cx| query.focus(window, cx));
        } else {
            self.focus_handle.focus(window, cx);
        }
    }

    /// The settings navigation keeps the file sidebar's width.
    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(self
                .sidebar_width
                .unwrap_or_else(|| window.rem_size() * SIDEBAR_WIDTH_REMS))
            .h_full()
            .text_color(theme.sidebar_foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h_8()
                    .mx_2()
                    .pl_1()
                    .text_size(crate::chrome::label_size())
                    .font_weight(FontWeight::MEDIUM)
                    .child("Settings"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .pt_1()
                    .px_2()
                    .children(Section::ALL.map(|section| {
                        let selected = section == self.section;
                        let muted = cx.theme().muted_foreground;
                        let foreground = cx.theme().sidebar_foreground;
                        Button::new(section.title())
                            .ghost()
                            .small()
                            .w_full()
                            .h_7()
                            // Icons start under the "Settings" title.
                            .px_1()
                            .selected(selected)
                            .accessibility_label(section.title())
                            .child(
                                div()
                                    .flex()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .text_size(crate::chrome::label_size())
                                    .child(
                                        Icon::new(section.icon()).small().text_color(if selected {
                                            foreground
                                        } else {
                                            muted
                                        }),
                                    )
                                    .child(
                                        div()
                                            .when(selected, |this| {
                                                this.font_weight(FontWeight::MEDIUM)
                                            })
                                            .child(section.title()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.section = section;
                                this.focus_current(window, cx);
                                this.set_open(true, window, cx);
                                cx.notify();
                            }))
                    })),
            )
    }

    /// The active settings section on the document sheet.
    fn render_sheet(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.section {
            Section::Appearance => self.render_appearance(cx).into_any_element(),
            Section::Typography => self.render_typography(cx).into_any_element(),
            Section::Editor => self.render_editor(cx).into_any_element(),
            Section::Shortcuts => self.render_shortcuts(cx),
        };
        let search = (self.section == Section::Shortcuts).then(|| self.shortcut_filter(cx));
        let column = || {
            div()
                .flex()
                .flex_col()
                .w_full()
                .max_w(rems(COLUMN_REMS))
                .px_8()
        };
        let theme = cx.theme();
        let inset = window.rem_size() * SHEET_INSET_REMS;
        div().flex_1().min_w_0().h_full().pr(inset).pb(inset).child(
            div()
                .flex()
                .flex_col()
                .size_full()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            column()
                                .pt_6()
                                .pb_4()
                                .gap_3()
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(self.section.title()),
                                )
                                .children(search),
                        ),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        div()
                            .id(("settings-scroll", self.section as usize))
                            .size_full()
                            .overflow_y_scrollbar()
                            .child(column().pt_6().pb_12().child(body)),
                    ),
                ),
        )
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = theme::appearance(cx);
        let light = Palette::from_config(&cx.theme().light_theme, cx);
        let dark = Palette::from_config(&cx.theme().dark_theme, cx);
        section(
            "Theme",
            Some("System follows the appearance set in macOS."),
            None,
            div()
                .flex()
                .gap_3()
                .children(Appearance::ALL.map(|appearance| {
                    let selected = appearance == current;
                    let thumbnail = match appearance {
                        Appearance::System => split_thumbnail(&light, &dark),
                        Appearance::Light => light.thumbnail(),
                        Appearance::Dark => dark.thumbnail(),
                    };
                    choice_card(
                        appearance.label(),
                        format!("{} appearance", appearance.label()),
                        selected,
                        thumbnail,
                        cx,
                    )
                    .on_click(move |_, window, cx| {
                        theme::set_appearance(appearance, window, cx);
                    })
                })),
        )
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = Palette::current(cx);
        let default_view = section(
            "Default view",
            Some("New windows open in this view. ⌘1, ⌘2 and ⌘3 switch it in a window."),
            None,
            div().flex().gap_3().children(LayoutMode::ALL.map(|layout| {
                choice_card(
                    layout.label(),
                    format!("Open in {}", layout.label()),
                    layout == self.default_layout,
                    palette.layout_thumbnail(layout),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.default_layout = layout;
                    settings_file::update(cx, |settings| settings.default_layout = layout);
                    cx.notify();
                }))
            })),
        );
        // One row inside a shared settings card, matching Typography and Shortcuts.
        let card = |rows: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .overflow_hidden()
                .children(rows.into_iter().enumerate().map(|(ix, row)| {
                    div()
                        .flex()
                        .flex_col()
                        .when(ix > 0, |this| {
                            this.child(div().mx_4().h_px().bg(theme.border))
                        })
                        .child(row)
                }))
        };
        let muted = theme.muted_foreground;
        let switch_row = |label: &'static str,
                          description: Option<&'static str>,
                          disabled: bool,
                          switch: Switch| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .min_h_12()
                .px_4()
                .py_2p5()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .when(disabled, |this| this.text_color(muted))
                                .child(label),
                        )
                        .when_some(description, |this, description| {
                            this.child(div().text_xs().text_color(muted).child(description))
                        }),
                )
                .child(switch.disabled(disabled).accessibility_label(label))
                .into_any_element()
        };
        let line_numbers = section(
            "Line numbers",
            Some(
                "Show line numbers in the editor gutter. ⇧⌘L toggles them for the current window.",
            ),
            None,
            card(vec![
                switch_row(
                    "Show line numbers",
                    None,
                    false,
                    Switch::new("line-numbers")
                        .checked(self.line_numbers)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.line_numbers = *checked;
                            settings_file::update(cx, |settings| settings.line_numbers = *checked);
                            cx.emit(LineNumbersChanged(*checked));
                            cx.notify();
                        })),
                ),
                switch_row(
                    "Relative line numbers",
                    Some("Count lines from the cursor so motions like 5j land on line 5."),
                    !self.line_numbers,
                    Switch::new("relative-line-numbers")
                        .checked(self.relative_line_numbers)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.relative_line_numbers = *checked;
                            settings_file::update(cx, |settings| {
                                settings.relative_line_numbers = *checked
                            });
                            cx.emit(RelativeLineNumbersChanged(*checked));
                            cx.notify();
                        })),
                ),
            ]),
        );
        let line_length = section(
            "Line length",
            Some(
                "Center notes in a comfortable reading column instead of spanning the full window width.",
            ),
            None,
            card(vec![switch_row(
                "Readable line length",
                None,
                false,
                Switch::new("readable-line-length")
                    .checked(self.readable_line_length)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.readable_line_length = *checked;
                        // Every window follows the saved setting.
                        settings_file::update(cx, |settings| {
                            settings.readable_line_length = *checked
                        });
                        cx.notify();
                    })),
            )]),
        );
        let mut vim_rows = vec![switch_row(
            "Use Vim keys in the editor",
            None,
            false,
            Switch::new("vim-mode")
                .checked(self.vim_mode)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.vim_mode = *checked;
                    // Every window follows the saved setting.
                    settings_file::update(cx, |settings| settings.vim_mode = *checked);
                    cx.notify();
                })),
        )];
        // Off, there is no Insert mode for the option to follow.
        if self.vim_mode {
            vim_rows.push(switch_row(
                "Absolute line numbers in Insert mode",
                None,
                false,
                Switch::new("absolute-line-numbers-in-insert")
                    .checked(self.absolute_line_numbers_in_insert)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.absolute_line_numbers_in_insert = *checked;
                        // Every window follows the saved setting.
                        settings_file::update(cx, |settings| {
                            settings.absolute_line_numbers_in_insert = *checked
                        });
                        cx.notify();
                    })),
            ));
        }
        let vim_mode = section(
            "Vim keys",
            Some(
                "Navigate and edit with Vim motions (i to insert, v to select, Esc for Normal). \
                 Toggle with ⌃⌘V.",
            ),
            None,
            card(vim_rows),
        );
        let attachments = section(
            "Attachments",
            Some(
                "Images and files pasted or dropped into a note are copied here, \
                 and the note links to them.",
            ),
            None,
            card(vec![switch_row(
                "Save in an assets folder beside the note",
                None,
                false,
                Switch::new("attachments-in-assets")
                    .checked(self.attachments_in_assets)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.attachments_in_assets = *checked;
                        settings_file::update(cx, |settings| {
                            settings.attachments_in_assets = *checked
                        });
                        cx.notify();
                    })),
            )]),
        );
        let mut lint_rows = vec![switch_row(
            "Lint notes",
            None,
            false,
            Switch::new("linting")
                .checked(self.linting)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.linting = *checked;
                    settings_file::update(cx, |settings| settings.linting = *checked);
                    cx.notify();
                })),
        )];
        // Off, nothing is linted, so the options below would do nothing.
        if self.linting {
            lint_rows.push(switch_row(
                "Mark issues in the editor",
                None,
                false,
                Switch::new("lint-issues")
                    .checked(self.lint_issues)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.lint_issues = *checked;
                        settings_file::update(cx, |settings| settings.lint_issues = *checked);
                        cx.notify();
                    })),
            ));
            lint_rows.push(switch_row(
                "Fix spacing on save",
                None,
                false,
                Switch::new("lint-on-save")
                    .checked(self.lint_on_save)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.lint_on_save = *checked;
                        settings_file::update(cx, |settings| settings.lint_on_save = *checked);
                        cx.notify();
                    })),
            ));
            if let Some(shortcut) = self.shortcut("Fix lint issues") {
                lint_rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .h_12()
                        .px_4()
                        .child(div().text_sm().child("Fix lint issues in the note"))
                        .child(shortcut_keys(shortcut, cx))
                        .into_any_element(),
                );
            }
        }
        let linting = section(
            "Linting",
            Some(
                "Rules come from a .neonlint.toml in the note’s folder or above it, \
                 or from lint.toml beside Neon’s settings.",
            ),
            None,
            card(lint_rows),
        );
        let success = theme.success;
        let default_app = self.markdown_handler.clone().map(|handler| {
            let (label, is_neon) = match handler {
                Handler::Neon => ("Neon is the default app for Markdown files".into(), true),
                Handler::Other(Some(app)) => (
                    SharedString::from(format!("Markdown files open in {app}")),
                    false,
                ),
                Handler::Other(None) => ("No default app set for Markdown files".into(), false),
            };
            section(
                "Default app",
                Some("Choose which app opens Markdown files from Finder."),
                None,
                card(vec![
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .min_h_12()
                        .px_4()
                        .py_2p5()
                        .child(div().text_sm().child(label))
                        .map(|this| {
                            if is_neon {
                                this.child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(muted)
                                        .child(
                                            Icon::new(IconName::Check).small().text_color(success),
                                        )
                                        .child("Default"),
                                )
                            } else {
                                this.child(
                                    Button::new("make-default-app")
                                        .small()
                                        .outline()
                                        .label("Make Default")
                                        .accessibility_label(
                                            "Make Neon the default app for Markdown files",
                                        )
                                        .loading(self.asking_default_app)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.make_default_app(cx)),
                                        ),
                                )
                            }
                        })
                        .into_any_element(),
                ]),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_6()
            .children(default_app)
            .child(default_view)
            .child(line_numbers)
            .child(line_length)
            .child(vim_mode)
            .child(attachments)
            .child(linting)
    }

    /// Ask macOS to open Markdown files with Neon, then show what the user
    /// chose in its confirmation.
    fn make_default_app(&mut self, cx: &mut Context<Self>) {
        self.asking_default_app = true;
        cx.notify();
        let answered = default_app::make_default();
        cx.spawn(async move |this, cx| {
            answered.await;
            this.update(cx, |this, cx| {
                this.asking_default_app = false;
                this.markdown_handler = default_app::current();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The keys of the command the Shortcuts section names `label`, if it
    /// has any.
    fn shortcut(&self, label: &str) -> Option<&shortcuts::Shortcut> {
        self.shortcuts
            .iter()
            .flat_map(|group| &group.shortcuts)
            .find(|shortcut| shortcut.label == label)
    }

    /// Keep the filter above the scrolling list so it stays available in every group.
    fn shortcut_filter(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let theme = cx.theme();
        let search = Input::new(&self.shortcut_query)
            .small()
            .prefix(
                Icon::new(IconName::Search)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .cleanable(true)
            .aria_label("Search shortcuts");
        // Escape clears the search first, then closes Settings.
        div()
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.shortcut_query.read(cx).value().is_empty() {
                    cx.propagate();
                    return;
                }
                this.shortcut_query
                    .update(cx, |query, cx| query.set_value("", window, cx));
                cx.notify();
            }))
            .child(search)
    }

    fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.shortcut_query.read(cx).value().to_string();
        let groups = shortcuts::filter(&self.shortcuts, &query);
        let theme = cx.theme();
        if groups.is_empty() {
            div()
                .py_8()
                .text_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("No shortcuts match “{}”.", query.trim()))
                .into_any_element()
        } else {
            let row_hover = theme.list_hover;
            div()
                .flex()
                .flex_col()
                .gap_6()
                .children(groups.into_iter().map(|(group, shortcuts)| {
                    let rows = shortcuts.into_iter().map(|shortcut| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .h_8()
                            .mx_1()
                            .px_3()
                            .rounded(theme.radius)
                            .hover(move |style| style.bg(row_hover))
                            .child(div().min_w_0().truncate().text_sm().child(shortcut.label))
                            .child(shortcut_keys(shortcut, cx))
                    });
                    section(
                        group.title,
                        group.description,
                        None,
                        div()
                            .flex()
                            .flex_col()
                            .py_1()
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.muted)
                            .overflow_hidden()
                            .children(rows),
                    )
                }))
                .into_any_element()
        }
    }

    fn render_typography(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().gap_6().children(
            Pane::ALL
                .into_iter()
                .filter_map(|pane| self.render_pane(pane, cx)),
        )
    }

    /// One pane's sample, font and size, as a card of rows.
    fn render_pane(&self, pane: Pane, cx: &mut Context<Self>) -> Option<AnyElement> {
        let typography = self.typography.read(cx);
        let font = typography.font(pane, cx);
        let size = typography.size(pane, cx);
        let font_state = typography.font_state(pane)?.clone();
        let size_state = typography.size_state(pane)?.clone();
        let is_default = typography.is_default(pane, cx);
        let title = pane.title();
        let (description, sample) = match pane {
            Pane::Editor => ("The Markdown source.", "# A place for your ideas"),
            Pane::Preview => (
                "The formatted document. Code keeps its monospace font.",
                "A place for your ideas",
            ),
        };
        let reset = (!is_default).then(|| {
            Button::new(SharedString::from(format!("reset-{title}")))
                .xsmall()
                .outline()
                .label("Reset")
                .accessibility_label(format!("Reset {title} typography"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.typography
                        .update(cx, |typography, cx| typography.reset(pane, window, cx));
                }))
                .into_any_element()
        });
        let theme = cx.theme();
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .h_12()
                .px_4()
                .child(div().text_sm().child(label))
                // A Select sizes against its wrapper, so it gets a definite one.
                .child(div().flex_none().w(rems(14.)).child(control))
        };

        let pane = section(
            title,
            Some(description),
            reset,
            div()
                .flex()
                .flex_col()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(
                    // Drawn on the document surface so it previews the
                    // change where it will land.
                    div()
                        .flex()
                        .items_center()
                        .min_h_20()
                        .px_4()
                        .py_4()
                        .bg(theme.background)
                        .border_b_1()
                        .border_color(theme.border)
                        .font_family(font)
                        .text_size(rems(size / 16.))
                        .child(sample),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .bg(theme.muted)
                        .child(row(
                            "Font",
                            Select::new(&font_state)
                                .small()
                                .menu_width(rems(16.))
                                .accessibility_label(format!("{title} font"))
                                .w_full()
                                .into_any_element(),
                        ))
                        .child(div().mx_4().h_px().bg(theme.border))
                        .child(row(
                            "Size",
                            Select::new(&size_state)
                                .small()
                                .accessibility_label(format!("{title} size"))
                                .w_full()
                                .into_any_element(),
                        )),
                ),
        )
        .into_any_element();
        Some(pane)
    }
}

/// Every key bound to `shortcut`, each drawn as outlined keycaps.
fn shortcut_keys(shortcut: &shortcuts::Shortcut, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let border = theme.input;
    let text = theme.foreground.opacity(0.88);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .children(shortcut.keys.iter().map(|chord| {
            div()
                .flex()
                .items_center()
                .gap_0p5()
                .children(chord.iter().map(|key| {
                    Kbd::new(key.clone())
                        .outline()
                        .border_color(border)
                        .text_color(text)
                        .px_1p5()
                }))
        }))
}

/// A titled block of the column: a heading with an optional short description,
/// an optional action at the trailing edge, then its content.
fn section(
    title: &'static str,
    description: Option<&'static str>,
    action: Option<AnyElement>,
    content: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    // Shrinks with the column, so a long description wraps.
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .children(description.map(SectionDescription)),
                )
                .children(action),
        )
        .child(content)
}

/// A choice drawn as a miniature above its name, as in the Appearance
/// section; the chosen one is outlined in the accent color.
fn choice_card(
    label: &'static str,
    accessibility_label: String,
    selected: bool,
    thumbnail: AnyElement,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    Button::new(label)
        .ghost()
        .flex_1()
        .h_auto()
        .p_1p5()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if selected {
            theme.border
        } else {
            gpui_kit::transparent_black()
        })
        .when(selected, |this| this.bg(theme.muted))
        .accessibility_label(accessibility_label)
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .h(rems(5.5))
                        .rounded(theme.radius)
                        .overflow_hidden()
                        .map(|this| {
                            if selected {
                                this.border_2().border_color(theme.primary)
                            } else {
                                this.border_1().border_color(theme.input)
                            }
                        })
                        .child(thumbnail),
                )
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_sm()
                        .when(selected, |this| {
                            this.font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                        })
                        .when(!selected, |this| this.text_color(theme.muted_foreground))
                        .child(label),
                ),
        )
}

/// Muted supporting text, colored at render time from the active theme.
#[derive(IntoElement)]
struct SectionDescription(&'static str);

impl gpui_kit::RenderOnce for SectionDescription {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(self.0)
    }
}

/// The colors of one Neon theme, for drawing a miniature of its window.
struct Palette {
    chrome: Hsla,
    sheet: Hsla,
    border: Hsla,
    text: Hsla,
    faint: Hsla,
    accent: Hsla,
}

impl Palette {
    /// The active theme's colors.
    fn current(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            chrome: theme.sidebar,
            sheet: theme.background,
            border: theme.border,
            text: theme.foreground,
            faint: theme.muted_foreground.opacity(0.5),
            accent: theme.primary,
        }
    }

    /// The document sheet in a layout. Every pane holds the same short
    /// document: in the source its title is one more grey line, in the
    /// preview it is a darker heading.
    fn layout_thumbnail(&self, layout: LayoutMode) -> AnyElement {
        let line = |width: f32| {
            div()
                .h(rems(0.2))
                .w(relative(width))
                .rounded_full()
                .bg(self.faint)
        };
        let pane = |title: gpui_kit::Div| {
            div()
                .flex()
                .flex_col()
                .justify_center()
                .flex_1()
                .min_w_0()
                .gap(rems(0.4))
                .px(rems(0.75))
                .child(title)
                .children([0.95, 0.85, 0.9, 0.6].map(line))
        };
        let source = || pane(line(0.5));
        let preview = || {
            pane(
                div()
                    .h(rems(0.3))
                    .w(relative(0.55))
                    .rounded_full()
                    .bg(self.text.opacity(0.75)),
            )
        };
        div()
            .flex()
            .size_full()
            .bg(self.sheet)
            .map(|this| match layout {
                LayoutMode::Editor => this.child(source()),
                LayoutMode::Preview => this.child(preview()),
                LayoutMode::Split => this
                    .child(source())
                    .child(
                        div()
                            .flex_none()
                            .w_px()
                            .h_full()
                            .bg(self.faint.opacity(0.45)),
                    )
                    .child(preview()),
            })
            .into_any_element()
    }

    /// Read a theme's own colors, falling back to the active theme's for any
    /// the theme leaves out.
    fn from_config(config: &ThemeConfig, cx: &App) -> Self {
        let theme = cx.theme();
        let colors = &config.colors;
        let parse = |value: &Option<SharedString>, fallback: Hsla| {
            value
                .as_deref()
                .and_then(|value| try_parse_color(value).ok())
                .unwrap_or(fallback)
        };
        let text = parse(&colors.foreground, theme.foreground);
        Self {
            chrome: parse(&colors.sidebar, theme.sidebar),
            sheet: parse(&colors.background, theme.background),
            border: parse(&colors.border, theme.border),
            text,
            faint: parse(&colors.muted_foreground, theme.muted_foreground).opacity(0.5),
            accent: parse(&colors.primary, theme.primary),
        }
    }

    /// A window in miniature: a sidebar on the chrome and a sheet with a
    /// heading, lines of text and the accent caret.
    fn thumbnail(&self) -> AnyElement {
        let line = |width: f32, color: Hsla| {
            div()
                .h(rems(0.25))
                .w(relative(width))
                .rounded_full()
                .bg(color)
        };
        div()
            .flex()
            .size_full()
            .bg(self.chrome)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(relative(0.28))
                    .gap(rems(0.3))
                    .pt(rems(0.9))
                    .px(rems(0.4))
                    .child(line(0.8, self.faint))
                    .child(line(0.6, self.faint))
                    .child(line(0.7, self.faint)),
            )
            .child(
                div().flex_1().py(rems(0.3)).pr(rems(0.3)).child(
                    div()
                        .flex()
                        .flex_col()
                        .size_full()
                        .gap(rems(0.3))
                        .p(rems(0.5))
                        .rounded(rems(0.25))
                        .border_1()
                        .border_color(self.border)
                        .bg(self.sheet)
                        .child(line(0.5, self.text))
                        .child(line(0.9, self.faint))
                        .child(line(0.75, self.faint))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(rems(0.15))
                                .child(line(0.4, self.faint).flex_none())
                                .child(div().w(rems(0.1)).h(rems(0.5)).bg(self.accent)),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// The light miniature with its right half drawn in dark.
fn split_thumbnail(light: &Palette, dark: &Palette) -> AnyElement {
    div()
        .relative()
        .size_full()
        .child(light.thumbnail())
        .child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(relative(0.5))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(relative(2.))
                        .child(dark.thumbnail()),
                ),
        )
        .into_any_element()
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shortcuts.is_empty() {
            self.shortcuts = shortcuts::all(cx);
        }
        div()
            .id("settings")
            .key_context(SETTINGS_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .flex()
            .size_full()
            .flex_col()
            .child(
                TitleBar::new()
                    .h(window.rem_size() * TITLE_BAR_REMS)
                    .bg(gpui_kit::transparent_black())
                    .border_color(gpui_kit::transparent_black())
                    .pr(window.rem_size() * SHEET_INSET_REMS)
                    .child(
                        div().flex().flex_1().justify_end().child(
                            Button::new("close-settings")
                                .small()
                                .label("Done")
                                .tooltip_with_action(
                                    "Close settings",
                                    &CloseSettings,
                                    Some(SETTINGS_KEY_CONTEXT),
                                )
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloseSettings), cx)
                                }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(window, cx))
                    .child(self.render_sheet(window, cx)),
            )
    }
}
