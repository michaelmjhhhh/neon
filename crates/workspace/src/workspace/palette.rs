use super::{
    ExportDocx, ExportHtml, ExportPdf, FixLintIssues, NewFile, NewTab, NoteTarget, OpenFolder,
    OpenSettings, QuickOpen, ShowChanges, ShowEditor, ShowOutline, ShowPreview, ShowSearch,
    ShowSplit, SwitchFolder, ToggleSidebar, Workspace, file_name,
};
use crate::KEY_CONTEXT;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState, Rope};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _};
use gpui_kit::{
    Action, AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, FontWeight,
    HighlightStyle, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollStrategy, SharedString, Styled as _, StyledText, Task, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::FluentBuilder as _, uniform_list,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

gpui_kit::actions!(palette, [Choose, Previous, Next, OpenBeside]);

#[derive(Clone)]
enum Target {
    File(PathBuf),
    Command(fn() -> Box<dyn Action>),
    Heading(usize, u8),
}

pub(super) struct Entry {
    name: SharedString,
    detail: SharedString,
    key: String,
    target: Target,
}

impl Entry {
    fn file(path: PathBuf, root: &Path) -> Self {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let name = file_name(&path);
        let detail = relative
            .parent()
            .unwrap_or(Path::new(""))
            .to_string_lossy()
            .into_owned();
        Self {
            key: relative.to_string_lossy().to_lowercase(),
            name: name.into(),
            detail: detail.into(),
            target: Target::File(path),
        }
    }
}

pub(super) fn index_files(root: &Path, paths: Vec<PathBuf>) -> Arc<Vec<Entry>> {
    Arc::new(paths.into_iter().map(|p| Entry::file(p, root)).collect())
}

fn commands() -> Vec<Entry> {
    let command =
        |name: &'static str, alias: &'static str, action: fn() -> Box<dyn Action>| Entry {
            name: name.into(),
            detail: "".into(),
            key: format!("{} {alias}", name.to_lowercase()),
            target: Target::Command(action),
        };
    vec![
        command("New Tab", "新建标签", || Box::new(NewTab)),
        command("New File", "新建文件", || Box::new(NewFile)),
        command("Open Folder…", "打开文件夹", || Box::new(OpenFolder)),
        command("Switch Folder…", "切换文件夹", || {
            Box::new(SwitchFolder)
        }),
        command("Search in Folder", "搜索", || Box::new(ShowSearch)),
        command("Show Outline", "目录 大纲", || Box::new(ShowOutline)),
        command("Editor", "编辑", || Box::new(ShowEditor)),
        command("Split View", "分栏", || Box::new(ShowSplit)),
        command("Preview", "预览", || Box::new(ShowPreview)),
        command("Toggle Sidebar", "侧边栏", || Box::new(ToggleSidebar)),
        command("Fix Lint Issues", "format 格式化", || {
            Box::new(FixLintIssues)
        }),
        command("Export PDF…", "导出", || Box::new(ExportPdf)),
        command("Export HTML…", "导出", || Box::new(ExportHtml)),
        command("Export Word…", "docx 导出", || Box::new(ExportDocx)),
        command("Show Changes", "git 更改", || Box::new(ShowChanges)),
        command("Settings…", "设置", || Box::new(OpenSettings)),
    ]
}

fn subsequence(text: &str, query: &str) -> bool {
    if query.len() > text.len() {
        return false;
    }
    if query.is_ascii() {
        let mut rest = text.as_bytes();
        for byte in query.bytes() {
            let Some(at) = memchr::memchr(byte, rest) else {
                return false;
            };
            rest = &rest[at + 1..];
        }
        return true;
    }
    let mut chars = text.chars();
    query.chars().all(|ch| chars.any(|c| c == ch))
}

fn score(entry: &Entry, query: &str) -> Option<u8> {
    let key = &entry.key;
    let name = if matches!(entry.target, Target::File(_)) {
        key.rsplit('/').next().unwrap_or(key)
    } else {
        key
    };
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if subsequence(name, query) {
        Some(if name.contains(query) { 2 } else { 3 })
    } else if name != key && subsequence(key, query) {
        Some(4)
    } else {
        None
    }
}

fn search(entries: &[Entry], query: &str, recent: &HashMap<PathBuf, usize>) -> Vec<usize> {
    let Some(&last) = query.as_bytes().last() else {
        return (0..entries.len()).collect();
    };
    let mut ranked = Vec::new();
    for (ix, entry) in entries.iter().enumerate() {
        if memchr::memchr(last, entry.key.as_bytes()).is_none() {
            continue;
        }
        if let Some(rank) = score(entry, query) {
            let recency = match &entry.target {
                Target::File(path) => recent.get(path).copied().unwrap_or(usize::MAX),
                _ => 0,
            };
            ranked.push((rank, recency, ix));
        }
    }
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, _, ix)| ix).collect()
}

struct Palette {
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    files: Arc<Vec<Entry>>,
    recent: Arc<HashMap<PathBuf, usize>>,
    initial: Arc<Vec<Entry>>,
    commands: Arc<Vec<Entry>>,
    document: (u64, u64),
    source: Rope,
    outline: Option<Arc<markdown::Outline>>,
    position: usize,
    headings: Arc<OnceLock<Arc<Vec<Entry>>>>,
    entries: Arc<Vec<Entry>>,
    results: Rc<Vec<usize>>,
    query: String,
    selected: usize,
    scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
    pending_step: isize,
    pending_open: Option<bool>,
}

impl Workspace {
    pub(super) fn quick_open(
        &mut self,
        _: &QuickOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || self.is_busy() || self.folder_task.is_some() {
            return;
        }
        self.close_slash_menu(cx);
        let workspace = cx.weak_entity();
        let root = self.folder.as_deref().unwrap_or(Path::new(""));
        let mut recent = self.recent_files.clone();
        let mut known: HashSet<_> = recent.iter().cloned().collect();
        for tab in &self.tabs {
            if let Some(path) = tab.document.path()
                && known.insert(path.to_owned())
            {
                recent.push(path.to_owned());
            }
        }
        if recent.len() > 1 && recent.first().map(PathBuf::as_path) == self.tab().document.path() {
            recent.rotate_left(1);
        }
        let initial = index_files(root, recent.clone());
        let recent = Arc::new(
            recent
                .into_iter()
                .enumerate()
                .map(|(i, p)| (p, i))
                .collect(),
        );
        let files = if self.folder.is_some() {
            self.quick_files.clone()
        } else {
            initial.clone()
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search files, > commands, # headings")
        });
        let palette = cx.new(|cx| {
            cx.subscribe_in(
                &input,
                window,
                |this: &mut Palette, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.filter(window, cx);
                    }
                },
            )
            .detach();
            let mut palette = Palette {
                workspace,
                input: input.clone(),
                files,
                recent,
                initial,
                commands: Arc::new(commands()),
                document: (self.tab().id, self.tab().text_version),
                source: self.tab().editor.read(cx).text().clone(),
                outline: self.outline.read(cx).current(),
                position: self.outline_position(cx).unwrap_or_default(),
                headings: Arc::default(),
                entries: Arc::default(),
                results: Rc::default(),
                query: String::new(),
                selected: 0,
                scroll: UniformListScrollHandle::new(),
                task: None,
                pending_step: 0,
                pending_open: None,
            };
            palette.filter(window, cx);
            palette
        });
        window.open_dialog(cx, move |dialog, window, cx| {
            let palette = palette.clone();
            dialog
                .entrance(DialogEntrance::None)
                .close_button(false)
                .p_0()
                .w(window.rem_size() * 34.)
                .bg(cx.theme().popover)
                .border_color(cx.theme().input)
                .content(move |content, _, _| content.child(palette.clone()))
        });
        input.update(cx, |field, cx| field.focus(window, cx));
    }
}

impl Palette {
    fn filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.task = None;
        self.pending_open = None;
        self.pending_step = 0;
        let value = self.input.read(cx).value();
        let raw = value.trim_start();
        let cached = self.headings.get();
        let (items, term) = if let Some(q) = raw.strip_prefix('>') {
            (self.commands.clone(), q)
        } else if let Some(q) = raw.strip_prefix('#') {
            (cached.cloned().unwrap_or_default(), q)
        } else if raw.is_empty() && !self.initial.is_empty() {
            (self.initial.clone(), raw)
        } else {
            (self.files.clone(), raw)
        };
        self.query = term.trim().to_lowercase();
        self.entries = items.clone();
        self.results = Rc::default();
        self.selected = 0;
        cx.notify();
        let parse = raw.starts_with('#') && cached.is_none();
        if !parse && (items.len() < 256 || self.query.is_empty()) {
            let results = search(&items, &self.query, &self.recent);
            self.apply(results, cx);
            return;
        }
        let headings = self.headings.clone();
        let source = self.source.clone();
        let outline = self.outline.clone();
        let recent = self.recent.clone();
        let query = self.query.clone();
        let job = cx.background_spawn(async move {
            let items = if parse {
                headings
                    .get_or_init(|| {
                        let outline = outline.unwrap_or_else(|| {
                            Arc::new(markdown::Outline::parse(&source.to_string()))
                        });
                        Arc::new(
                            outline
                                .headings()
                                .iter()
                                .map(|h| Entry {
                                    name: h.text().clone().into(),
                                    detail: "".into(),
                                    key: h.text().to_lowercase(),
                                    target: Target::Heading(h.source_range().start, h.level()),
                                })
                                .collect(),
                        )
                    })
                    .clone()
            } else {
                items
            };
            let results = search(&items, &query, &recent);
            (items, results)
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let (items, results) = job.await;
            this.update_in(cx, |this, window, cx| {
                this.task = None;
                this.entries = items;
                this.apply(results, cx);
                if let Some(beside) = this.pending_open.take()
                    && this.input.read(cx).focus_handle(cx).is_focused(window)
                {
                    this.confirm(beside, window, cx);
                }
            })
            .ok();
        }));
    }

    fn apply(&mut self, results: Vec<usize>, cx: &mut Context<Self>) {
        if self.query.is_empty() && self.input.read(cx).value().trim() == "#" {
            self.selected = results.partition_point(|&i| {
                matches!(self.entries[i].target, Target::Heading(offset, _) if offset <= self.position)
            }).saturating_sub(1);
        }
        if !results.is_empty() {
            self.selected = (self.selected as isize + self.pending_step)
                .rem_euclid(results.len() as isize) as usize;
        }
        self.results = Rc::new(results);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.task.is_some() {
            self.pending_step += delta;
            return;
        }
        if self.results.is_empty() {
            return;
        }
        self.selected =
            (self.selected as isize + delta).rem_euclid(self.results.len() as isize) as usize;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn confirm(&mut self, beside: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        }) {
            return;
        }
        if self.task.is_some() {
            self.pending_open = Some(beside);
            return;
        }
        let Some(&ix) = self.results.get(self.selected) else {
            return;
        };
        let target = self.entries[ix].target.clone();
        window.close_dialog(cx);
        if let Target::Command(action) = target {
            window.dispatch_action(action(), cx);
            return;
        }
        self.workspace
            .update(cx, |ws, cx| match target {
                Target::File(path) => {
                    let target = if beside {
                        NoteTarget::Beside
                    } else {
                        NoteTarget::Tab
                    };
                    ws.open_note(path, target, window, cx);
                }
                Target::Heading(offset, _)
                    if self.document == (ws.tab().id, ws.tab().text_version) =>
                {
                    ws.go_to_source_offset(offset, window, cx)
                }
                _ => {}
            })
            .ok();
    }
}

fn highlighted(text: SharedString, query: &str) -> StyledText {
    let mut ranges = Vec::new();
    let mut chars = text.char_indices();
    for expected in query.chars() {
        let Some((i, ch)) = chars.find(|(_, ch)| ch.to_lowercase().next() == Some(expected)) else {
            return StyledText::new(text);
        };
        ranges.push((
            i..i + ch.len_utf8(),
            HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    StyledText::new(text).with_highlights(ranges)
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let radius = theme.radius;
        let value = self.input.read(cx).value();
        let raw = value.trim_start();
        let mode = if raw.starts_with('>') {
            "Commands"
        } else if raw.starts_with('#') {
            "Headings"
        } else if raw.is_empty() && !self.initial.is_empty() {
            "Recent files"
        } else {
            "Files"
        };
        let count = self.results.len();
        let rows = self.results.clone();
        let entries = self.entries.clone();
        let query = self.query.clone();
        let selected = self.selected;
        let palette = cx.weak_entity();
        let list = uniform_list("quick-results", count, move |range, window, _| {
            range
                .map(|row| {
                    let item = &entries[rows[row]];
                    let palette = palette.clone();
                    let icon = match item.target {
                        Target::File(_) => div().child(Icon::new(IconName::FileText).small()),
                        Target::Command(_) => div().child("›"),
                        Target::Heading(_, level) => div().text_xs().child(format!("H{level}")),
                    };
                    let shortcut = if let Target::Command(action) = item.target {
                        Kbd::binding_for_action(action().as_ref(), Some(KEY_CONTEXT), window)
                    } else {
                        None
                    };
                    let result = ListItem::new(("quick-result", row))
                        .h_9()
                        .px_2()
                        .py_0()
                        .rounded(radius)
                        .selected(row == selected)
                        .accessibility_label(item.name.clone())
                        .on_click(move |_, window, cx| {
                            palette
                                .update(cx, |this, cx| {
                                    this.selected = row;
                                    this.confirm(false, window, cx)
                                })
                                .ok();
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .w_full()
                                .min_w_0()
                                .child(icon.w_5().flex_none().text_color(muted))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(highlighted(item.name.clone(), &query)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .overflow_hidden()
                                        .text_ellipsis_start()
                                        .child(highlighted(item.detail.clone(), &query)),
                                )
                                .children(shortcut),
                        );
                    div().px_1p5().child(result).into_any_element()
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .h(window.rem_size() * 2.25 * count.min(8) as f32);
        let empty = if self.task.is_some() {
            "Searching…"
        } else if raw.starts_with('#') {
            "No matching headings"
        } else if raw.starts_with('>') {
            "No matching commands"
        } else if self.files.is_empty() {
            "Open a folder to search files"
        } else {
            "No matching files"
        };
        let hint = if raw.starts_with('>') {
            "↵ Run"
        } else if raw.starts_with('#') {
            "↵ Jump"
        } else {
            "⌘↵ Open beside    ↵ Open"
        };
        div()
            .key_context("QuickOpen")
            .flex()
            .flex_col()
            .w_full()
            .text_size(crate::chrome::label_size())
            .on_action(cx.listener(|this, _: &Choose, window, cx| this.confirm(false, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(
                cx.listener(|this, _: &OpenBeside, window, cx| this.confirm(true, window, cx)),
            )
            .child(
                div()
                    .h_12()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(Icon::new(IconName::Search).small().text_color(muted))
                    .child(
                        Input::new(&self.input)
                            .appearance(false)
                            .flex_1()
                            .min_w_0()
                            .aria_label("Quick Open"),
                    ),
            )
            .child(
                div()
                    .py_1p5()
                    .when(count > 0, |this| this.child(list))
                    .when(count == 0, |this| {
                        this.child(div().py_5().text_center().text_color(muted).child(empty))
                    }),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .h_8()
                    .text_xs()
                    .text_color(muted)
                    .child(mode)
                    .when(count > 0, |this| this.child(hint)),
            )
    }
}
