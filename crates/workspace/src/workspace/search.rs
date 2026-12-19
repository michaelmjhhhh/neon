use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, Rope, RopeExt as _};
use gpui_kit::component::input::{RangeDecoration, RangeDecorationCollection, RangeDecorationStyle};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement as _, ScrollStrategy, SharedString,
    Styled as _, StyledText, Subscription, Task, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, uniform_list,
};

use super::{
    NewTab, OpenFolder, SidebarView, Workspace, disclosure_slot, file_name, format_count,
    sentence, sidebar_empty_state, split_extension,
};
use crate::KEY_CONTEXT;
use crate::folder::markdown_files;
use crate::folder_search::{
    FileMatches, LineMatch, MAX_MATCHES, Query, SearchOptions, locate, search_files,
};

gpui_kit::actions!(
    workspace,
    [ShowSearch, SelectNextMatch, SelectPreviousMatch]
);

pub(crate) const FIELD_KEY_CONTEXT: &str = "SearchField";

const DEBOUNCE: Duration = Duration::from_millis(150);
const FIRST_BATCH: usize = 32;
const MAX_BATCH: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct MatchId {
    path: PathBuf,
    line: usize,
    columns: Range<usize>,
}

impl MatchId {
    fn new(path: &Path, found: &LineMatch) -> Self {
        Self {
            path: path.to_path_buf(),
            line: found.line,
            columns: found.columns.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MatchIndex {
    file_ix: usize,
    match_ix: usize,
}

#[derive(Clone, Copy, Debug)]
enum StepDirection {
    Forward,
    Backward,
}

struct SearchBatchSummary {
    match_count: usize,
    truncated: bool,
}

#[derive(Clone, Copy, Debug)]
enum Row {
    File { file_ix: usize, expanded: bool },
    Match(MatchIndex),
}

pub(super) struct Search {
    query: Entity<InputState>,
    options: SearchOptions,
    ran: Option<Query>,
    problem: Option<SharedString>,
    results: Rc<Vec<FileMatches>>,
    match_count: usize,
    truncated: bool,
    task: Option<Task<()>>,
    stale: bool,
    debouncing: bool,
    outdated: bool,
    cancelled: Arc<AtomicBool>,
    pending_step: Option<StepDirection>,
    collapsed: HashSet<PathBuf>,
    rows: Rc<Vec<Row>>,
    selected: Option<MatchId>,
    pending_reveal: Option<MatchId>,
    highlight: Option<(RangeDecorationCollection, Subscription)>,
    list_scroll: UniformListScrollHandle,
    _subscription: Subscription,
}

impl Search {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscription =
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search.stale = true;
                    this.run_search(Some(DEBOUNCE), window, cx);
                }
            });
        Self {
            query,
            options: SearchOptions::default(),
            ran: None,
            problem: None,
            results: Rc::default(),
            match_count: 0,
            truncated: false,
            task: None,
            stale: false,
            debouncing: false,
            outdated: false,
            cancelled: Arc::default(),
            pending_step: None,
            collapsed: HashSet::new(),
            rows: Rc::default(),
            selected: None,
            pending_reveal: None,
            highlight: None,
            list_scroll: UniformListScrollHandle::new(),
            _subscription: subscription,
        }
    }

    fn clear_highlight(&mut self, cx: &mut Context<Workspace>) {
        if let Some((highlight, _)) = self.highlight.take() {
            highlight.dispose(cx);
        }
    }

    fn clear_results(&mut self) {
        self.ran = None;
        self.results = Rc::default();
        self.match_count = 0;
        self.truncated = false;
        self.pending_step = None;
        self.rows = Rc::default();
    }

    fn add_results(&mut self, batch: Vec<FileMatches>, replace: bool) {
        let results = Rc::make_mut(&mut self.results);
        if replace {
            results.clear();
            self.match_count = 0;
            self.truncated = false;
        }
        for mut file in batch {
            let room = MAX_MATCHES - self.match_count;
            if file.matches.len() > room {
                file.matches.truncate(room);
                self.truncated = true;
            }
            if file.matches.is_empty() {
                break;
            }
            self.match_count += file.matches.len();
            results.push(file);
        }
        self.rebuild_rows();
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::with_capacity(self.results.len() + self.match_count);
        for (file_ix, file) in self.results.iter().enumerate() {
            let expanded = !self.collapsed.contains(&file.path);
            rows.push(Row::File { file_ix, expanded });
            if expanded {
                rows.extend(
                    (0..file.matches.len())
                        .map(|match_ix| Row::Match(MatchIndex { file_ix, match_ix })),
                );
            }
        }
        self.rows = Rc::new(rows);
    }

    fn selected_index(&self) -> Option<MatchIndex> {
        let selected = self.selected.as_ref()?;
        let file_ix = self
            .results
            .iter()
            .position(|file| file.path == selected.path)?;
        let match_ix = self.results[file_ix]
            .matches
            .iter()
            .position(|found| found.line == selected.line && found.columns == selected.columns)?;
        Some(MatchIndex { file_ix, match_ix })
    }

    fn step(&self, direction: StepDirection) -> Option<MatchIndex> {
        let total = self.results.len();
        if total == 0 {
            return None;
        }
        let Some(MatchIndex { file_ix, match_ix }) = self.selected_index() else {
            return Some(match direction {
                StepDirection::Forward => MatchIndex {
                    file_ix: 0,
                    match_ix: 0,
                },
                StepDirection::Backward => MatchIndex {
                    file_ix: total - 1,
                    match_ix: self.results[total - 1].matches.len() - 1,
                },
            });
        };
        let count = self.results[file_ix].matches.len();
        Some(match (direction, match_ix) {
            (StepDirection::Forward, ix) if ix + 1 < count => MatchIndex {
                file_ix,
                match_ix: ix + 1,
            },
            (StepDirection::Forward, _) => MatchIndex {
                file_ix: (file_ix + 1) % total,
                match_ix: 0,
            },
            (StepDirection::Backward, 0) => {
                let file_ix = (file_ix + total - 1) % total;
                MatchIndex {
                    file_ix,
                    match_ix: self.results[file_ix].matches.len() - 1,
                }
            }
            (StepDirection::Backward, ix) => MatchIndex {
                file_ix,
                match_ix: ix - 1,
            },
        })
    }

    fn row_of(&self, target: MatchIndex) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, Row::Match(index) if *index == target))
    }
}

impl Workspace {
    pub(super) fn show_search(
        &mut self,
        _: &ShowSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_sidebar_view(SidebarView::Search, window, cx);
        let query = self.search.query.clone();
        let selection = self
            .layout
            .shows_editor()
            .then(|| self.tab().editor.read(cx).selected_text().to_string())
            .filter(|text| !text.trim().is_empty() && !text.contains('\n'))
            .map(|text| {
                if self.search.options.regex {
                    regex::escape(&text)
                } else {
                    text
                }
            });
        if let Some(text) = selection
            && *query.read(cx).value() != *text
        {
            query.update(cx, |query, cx| query.set_value(text, window, cx));
            self.search.stale = true;
            self.run_search(None, window, cx);
        }
        query.update(cx, |query, cx| {
            query.focus(window, cx);
            query.select_all(window, cx);
        });
    }

    pub(super) fn refresh_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.query.read(cx).value().is_empty() {
            return;
        }
        if self.search_shown() {
            self.run_search(None, window, cx);
        } else {
            self.search.outdated = true;
        }
    }

    pub(super) fn catch_up_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_shown() {
            self.search.clear_highlight(cx);
        } else if self.search.outdated {
            self.run_search(None, window, cx);
        }
    }

    fn search_shown(&self) -> bool {
        self.sidebar_visible && self.sidebar_view == SidebarView::Search
    }

    fn run_search(&mut self, delay: Option<Duration>, window: &mut Window, cx: &mut Context<Self>) {
        let search = &mut self.search;
        search.clear_highlight(cx);
        search.pending_reveal = None;
        search.cancelled.store(true, Ordering::Relaxed);
        search.cancelled = Arc::default();
        search.outdated = false;
        search.debouncing = delay.is_some();
        let text = search.query.read(cx).value().to_string();
        let query = match Query::new(&text, search.options) {
            Ok(query) => query,
            Err(problem) => {
                search.problem = Some(problem.into());
                search.clear_results();
                search.task = None;
                search.stale = false;
                cx.notify();
                return;
            }
        };
        search.problem = None;
        let (Some(query), Some(folder)) = (query, self.folder.clone()) else {
            search.clear_results();
            search.task = None;
            search.stale = false;
            cx.notify();
            return;
        };
        let unsaved_ropes: Vec<(PathBuf, Rope)> = self
            .tabs
            .iter()
            .filter(|tab| tab.document.is_dirty())
            .filter_map(|tab| {
                let path = tab.document.path()?.to_path_buf();
                Some((path, tab.editor.read(cx).text().clone()))
            })
            .collect();
        let cancelled = self.search.cancelled.clone();
        self.search.task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
                this.update(cx, |this, _| this.search.debouncing = false)
                    .ok();
            }
            let (listing, unsaved) = cx
                .background_spawn(async move {
                    let unsaved: HashMap<PathBuf, String> = unsaved_ropes
                        .into_iter()
                        .map(|(path, rope)| (path, rope.to_string()))
                        .collect();
                    (markdown_files(&folder), Arc::new(unsaved))
                })
                .await;
            let files = match listing {
                Ok(files) => Arc::new(files),
                Err(error) => {
                    this.update(cx, |this, cx| {
                        let message = sentence(&error.to_string());
                        this.search.problem =
                            Some(format!("Couldn’t read the folder. {message}").into());
                        this.search.clear_results();
                        this.search.task = None;
                        this.search.stale = false;
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let query = Arc::new(query);
            let (mut start, mut batch, mut found) = (0, FIRST_BATCH, 0);
            loop {
                let end = (start + batch).min(files.len());
                let limit = MAX_MATCHES - found;
                let results = cx
                    .background_spawn({
                        let (query, files) = (query.clone(), files.clone());
                        let (unsaved, cancelled) = (unsaved.clone(), cancelled.clone());
                        async move {
                            search_files(&query, &files[start..end], &unsaved, limit, &cancelled)
                        }
                    })
                    .await;
                let landed = this.update_in(cx, |this, window, cx| {
                    this.land_search_results(results, start == 0, &query, window, cx)
                });
                let Ok(summary) = landed else {
                    return;
                };
                found = summary.match_count;
                start = end;
                batch = (batch * 2).min(MAX_BATCH);
                if start >= files.len() || summary.truncated {
                    break;
                }
            }
            this.update(cx, |this, cx| {
                let search = &mut this.search;
                search.task = None;
                search.pending_step = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Workspace {
    fn land_search_results(
        &mut self,
        results: Vec<FileMatches>,
        replace: bool,
        query: &Query,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SearchBatchSummary {
        let search = &mut self.search;
        if replace {
            search.ran = Some(query.clone());
            search.stale = false;
        }
        let changed = replace || !results.is_empty();
        search.add_results(results, replace);
        if search.match_count > 0
            && let Some(direction) = search.pending_step.take()
            && let Some(index) = search.step(direction)
        {
            self.pick_search_match(index, window, cx);
        }
        if changed {
            cx.notify();
        }
        SearchBatchSummary {
            match_count: self.search.match_count,
            truncated: self.search.truncated,
        }
    }

    fn step_search_match(
        &mut self,
        direction: StepDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = &mut self.search;
        if search.stale || (search.task.is_some() && search.match_count == 0) {
            search.pending_step = Some(direction);
            if search.stale && (search.task.is_none() || search.debouncing) {
                self.run_search(None, window, cx);
            }
            return;
        }
        if let Some(index) = self.search.step(direction) {
            self.pick_search_match(index, window, cx);
        }
    }

    fn pick_search_match(
        &mut self,
        index: MatchIndex,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self
            .search
            .results
            .get(index.file_ix)
            .and_then(|file| Some(MatchId::new(&file.path, file.matches.get(index.match_ix)?)))
        else {
            return;
        };
        self.search.selected = Some(found.clone());
        if self.search.collapsed.remove(&found.path) {
            self.search.rebuild_rows();
        }
        if let Some(row) = self.search.row_of(index) {
            self.search
                .list_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
        self.open_search_match(found, window, cx);
    }

    fn open_search_match(&mut self, found: MatchId, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let field = self.search.query.focus_handle(cx);
        let from_field = field.is_focused(window);
        self.search.pending_reveal = None;
        if self.tab().document.path() == Some(found.path.as_path()) {
            self.reveal_search_match(&found, window, cx);
        } else if let Some(ix) = self.tab_index_of_path(&found.path) {
            self.activate_tab(ix, window, cx);
            self.reveal_search_match(&found, window, cx);
        } else {
            self.search.pending_reveal = Some(found.clone());
            if self.tab().document.is_dirty() {
                self.new_tab(&NewTab, window, cx);
            }
            self.open_path(found.path, window, cx);
        }
        if from_field {
            field.focus(window, cx);
        }
    }

    pub(super) fn reveal_pending_search_match(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.search.pending_reveal.take() else {
            return;
        };
        if self.tab().document.path() == Some(found.path.as_path()) {
            self.reveal_search_match(&found, window, cx);
        }
    }

    fn reveal_search_match(
        &mut self,
        found: &MatchId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.clear_highlight(cx);
        let query = self.search.ran.clone();
        let field = self.search.query.focus_handle(cx);
        let editor = self.tab().editor.clone();
        let range = editor.update(cx, |editor, cx| {
            let text = editor.text();
            if found.line >= text.lines_len() {
                return None;
            }
            let start = text.line_start_offset(found.line);
            let line = text.slice_line(found.line).to_string();
            let line = line.strip_suffix('\r').unwrap_or(&line);
            let columns = query
                .and_then(|query| locate(&query, line, found.columns.start))
                .unwrap_or_else(|| {
                    found.columns.start.min(line.len())..found.columns.end.min(line.len())
                });
            let range = start + columns.start..start + columns.end;
            editor.set_selection_focus(Some(field), cx);
            editor.set_selected_range(range.clone(), cx);
            Some(range)
        });
        let Some(range) = range else {
            return;
        };
        if self.search_shown() {
            let decoration = RangeDecoration::new(range.clone())
                .with_style(RangeDecorationStyle::Fill)
                .with_color(cx.theme().selection);
            let highlight = editor.update(cx, |editor, cx| {
                editor.create_range_decorations_collection(vec![decoration], cx)
            });
            let selected = range.clone();
            let subscription = cx.observe(&editor, move |this, editor, cx| {
                if editor.read(cx).selected_range() != selected {
                    this.search.clear_highlight(cx);
                }
            });
            self.search.highlight = Some((highlight, subscription));
        }
        if !self.layout.shows_editor() {
            self.tab()
                .preview
                .update(cx, |preview, cx| preview.reveal_offset(range.start, cx));
        }
        // EXTERNAL(gpui): a newly loaded document has no layout metrics until the next frame; re-apply selection to scroll it into view.
        cx.on_next_frame(window, move |_, _, cx| {
            editor.update(cx, |editor, cx| {
                if editor.selected_range() == range {
                    editor.set_selected_range(range, cx);
                }
            });
        });
    }

    fn toggle_search_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.search.collapsed.remove(path) {
            self.search.collapsed.insert(path.to_path_buf());
        }
        self.search.rebuild_rows();
        cx.notify();
    }

    fn set_search_options(
        &mut self,
        options: SearchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.options = options;
        self.search.stale = true;
        self.run_search(None, window, cx);
    }

    pub(super) fn render_search(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(folder) = self.folder.as_deref() else {
            let can_open_folder = self.folder_task.is_none() && !self.is_busy();
            return sidebar_empty_state(
                IconName::Search,
                "No folder open",
                "Open a folder to search its Markdown files.",
            )
            .child(
                Button::new("open-folder-search")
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
            .into_any_element();
        };
        let search = &self.search;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let options = search.options;
        let option = |id: &'static str,
                      icon: Icon,
                      label: &'static str,
                      on: bool,
                      toggled: SearchOptions| {
            Button::new(id)
                .xsmall()
                .ghost()
                .icon(icon)
                .selected(on)
                .toggled(on)
                .accessibility_label(label)
                .tooltip(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_search_options(toggled, window, cx)
                }))
        };
        let field = div()
            .id("search-field")
            .key_context(FIELD_KEY_CONTEXT)
            .flex_none()
            .mx_2()
            .on_action(cx.listener(|this, _: &SelectNextMatch, window, cx| {
                this.step_search_match(StepDirection::Forward, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousMatch, window, cx| {
                this.step_search_match(StepDirection::Backward, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.focus_content(window, cx);
            }))
            .child(
                Input::new(&search.query)
                    .small()
                    .cleanable(true)
                    .aria_label("Search in folder")
                    .prefix(Icon::new(IconName::Search).xsmall().text_color(muted))
                    .suffix(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(option(
                                "search-match-case",
                                IconName::CaseSensitive.into(),
                                "Match case",
                                options.match_case,
                                SearchOptions {
                                    match_case: !options.match_case,
                                    ..options
                                },
                            ))
                            .child(option(
                                "search-whole-word",
                                AssetIcon::WholeWord.into(),
                                "Match whole word",
                                options.whole_word,
                                SearchOptions {
                                    whole_word: !options.whole_word,
                                    ..options
                                },
                            ))
                            .child(option(
                                "search-regex",
                                AssetIcon::Regex.into(),
                                "Use regular expression",
                                options.regex,
                                SearchOptions {
                                    regex: !options.regex,
                                    ..options
                                },
                            )),
                    ),
            );

        let searching = search.task.is_some() || search.stale;
        let text = search.query.read(cx).value();
        let empty_query = text.is_empty();
        let has_matches = search.match_count > 0;
        let empty_state = if search.problem.is_some() {
            None
        } else if empty_query {
            Some(sidebar_empty_state(
                IconName::Search,
                "Search in folder",
                "Search every Markdown file in this folder.",
            ))
        } else if !searching && !has_matches {
            Some(sidebar_empty_state(
                IconName::Search,
                "No matches",
                "No Markdown files in this folder match this search.",
            ))
        } else {
            None
        };

        let container = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .pt_2()
            .child(field);

        if let Some(empty) = empty_state {
            return container.child(empty).into_any_element();
        }

        let summary: SharedString = if let Some(problem) = &search.problem {
            problem.clone()
        } else if !has_matches {
            "Searching…".into()
        } else {
            let results = match search.match_count {
                1 => "1 result".to_string(),
                count if search.truncated => format!("First {} results", format_count(count)),
                count => format!("{} results", format_count(count)),
            };
            let files = match search.results.len() {
                1 => "1 file".to_string(),
                count => format!("{} files", format_count(count)),
            };
            format!("{results} in {files}").into()
        };
        let tnum = super::tabular_nums();
        let position = search.selected_index().map(|index| {
            let before: usize = search.results[..index.file_ix]
                .iter()
                .map(|file| file.matches.len())
                .sum();
            format!(
                "{} of {}",
                format_count(before + index.match_ix + 1),
                format_count(search.match_count)
            )
        });
        let step = |id: &'static str,
                    icon: IconName,
                    label: &'static str,
                    direction: StepDirection| {
            let action: &dyn gpui_kit::Action = match direction {
                StepDirection::Forward => &SelectNextMatch,
                StepDirection::Backward => &SelectPreviousMatch,
            };
            Button::new(id)
                .xsmall()
                .ghost()
                .icon(icon)
                .accessibility_label(label)
                .tooltip_with_action(label, action, Some(FIELD_KEY_CONTEXT))
        };
        let status = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .min_h_7()
            .mt_1()
            .py_1()
            .mx_2()
            .px_1()
            .text_xs()
            .text_color(if search.problem.is_some() {
                theme.danger
            } else {
                muted
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(has_matches, |this| this.truncate())
                    .child(summary),
            )
            .when(searching && !empty_query, |this| {
                this.child(Spinner::new().xsmall().color(muted))
            })
            .when(has_matches, |this| {
                this.when_some(position, |this, position| {
                    this.child(div().flex_none().font_features(tnum).child(position))
                })
                .child(
                    step(
                        "previous-match",
                        IconName::ChevronUp,
                        "Previous match",
                        StepDirection::Backward,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.step_search_match(StepDirection::Backward, window, cx)
                    })),
                )
                .child(
                    step(
                        "next-match",
                        IconName::ChevronDown,
                        "Next match",
                        StepDirection::Forward,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.step_search_match(StepDirection::Forward, window, cx)
                    })),
                )
            });

        let rem = window.rem_size();
        let rows = search.rows.clone();
        let results = search.results.clone();
        let selected = search.selected.clone();
        let folder = Arc::<Path>::from(folder);
        let workspace = cx.weak_entity();
        let list = uniform_list("search-results", rows.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    render_row(
                        rows[ix],
                        &results,
                        selected.as_ref(),
                        &folder,
                        rem,
                        &workspace,
                        cx,
                    )
                })
                .collect()
        })
        .track_scroll(&search.list_scroll)
        .flex_1()
        .min_h_0();

        container.child(status).child(list).into_any_element()
    }
}

fn render_row(
    row: Row,
    results: &[FileMatches],
    selected: Option<&MatchId>,
    folder: &Path,
    rem: gpui_kit::Pixels,
    workspace: &gpui_kit::WeakEntity<Workspace>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let item = |id: String| {
        ListItem::new(SharedString::from(id))
            .h_7()
            .px_0()
            .py_0()
            .pl(rem * 0.25)
            .pr(rem * 0.5)
            .rounded(theme.radius)
            .text_size(crate::chrome::label_size())
    };
    let content = || div().flex().items_center().gap_1().w_full().min_w_0();
    let element = match row {
        Row::File { file_ix, expanded } => {
            let file = &results[file_ix];
            let path = file.path.clone();
            let id = path.to_string_lossy().into_owned();
            let (stem, extension) = split_extension(&file_name(&path));
            let directory = path
                .parent()
                .and_then(|parent| parent.strip_prefix(folder).ok())
                .filter(|relative| !relative.as_os_str().is_empty())
                .map(|relative| relative.to_string_lossy().into_owned());
            let count = format_count(file.matches.len());
            let workspace = workspace.clone();
            let tnum = super::tabular_nums();
            item(format!("search-file-{id}"))
                .accessibility_label(format!("{id}, {count}"))
                .on_click(move |_, _, cx| {
                    workspace
                        .update(cx, |this, cx| this.toggle_search_file(&path, cx))
                        .ok();
                })
                .child(
                    content()
                        .child(
                            disclosure_slot().text_color(muted).child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall(),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_baseline()
                                .gap_1p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_shrink_0()
                                        .max_w_full()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(stem),
                                        )
                                        .when_some(extension, |this, extension| {
                                            this.child(
                                                div()
                                                    .flex_none()
                                                    .text_color(muted)
                                                    .child(extension),
                                            )
                                        }),
                                )
                                .when_some(directory, |this, directory| {
                                    this.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(directory),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .font_features(tnum)
                                .child(count),
                        ),
                )
        }
        Row::Match(index) => {
            let file = &results[index.file_ix];
            let found = &file.matches[index.match_ix];
            let id = MatchId::new(&file.path, found);
            let is_selected = selected == Some(&id);
            let label = format!("Line {}: {}", found.line + 1, found.preview);
            let highlight = HighlightStyle {
                background_color: Some(theme.selection),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            let preview = StyledText::new(found.preview.clone())
                .with_highlights([(found.highlight.clone(), highlight)]);
            let workspace = workspace.clone();
            item(format!(
                "search-match-{}-{}-{}",
                file.path.display(),
                found.line,
                found.columns.start
            ))
            .selected(is_selected)
            .accessibility_label(label)
            .on_click(move |_, window, cx| {
                workspace
                    .update(cx, |this, cx| this.pick_search_match(index, window, cx))
                    .ok();
            })
            .child(
                content()
                    .child(disclosure_slot())
                    .child(div().flex_1().min_w_0().truncate().child(preview)),
            )
        }
    };
    div().px_2().child(element).into_any_element()
}
