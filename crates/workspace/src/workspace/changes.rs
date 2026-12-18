use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffFileStatus, DiffHunkSeparator, DiffState,
};
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::{Enter, InputEvent, Textarea, TextareaState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::status_bar::StatusBar;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _,
};
use gpui_kit::{
    Anchor, AnyElement, AppContext as _, Context, Entity, Focusable as _, FontFeatures, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::FluentBuilder as _, uniform_list,
};

use super::{
    RefreshFolder, ShowSearch, Workspace, format_count, sentence, sidebar_empty_state,
    split_extension,
};
use crate::KEY_CONTEXT;
use crate::change_tree::{ChangeRow, change_rows, paths_inside};
use crate::git::{Change, ChangeKind, GitError, Repo, Staged, Status};

gpui_kit::actions!(
    workspace,
    [
        ShowFiles,
        ShowOutline,
        ShowChanges,
        ShowHistory,
        StageAll,
        UnstageAll,
        Commit,
        Push
    ]
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarView {
    #[default]
    Files,
    Outline,
    Search,
    Changes,
    History,
}

impl SidebarView {
    fn needs_repository(self) -> bool {
        matches!(self, Self::Changes | Self::History)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Committing,
    Pushing,
}

#[derive(PartialEq, Eq)]
struct ShownPatch {
    path: String,
    patch_hash: u64,
}

pub(super) struct Changes {
    repo: Option<Repo>,
    status: Option<Status>,
    status_error: Option<SharedString>,
    status_task: Option<Task<()>>,
    refresh_queued: bool,
    revision: u64,
    discover_task: Option<Task<()>>,
    git_task: Option<Task<()>>,
    git_pending: usize,
    operation: Option<Operation>,
    push_queued: bool,
    message: Entity<TextareaState>,
    message_empty: bool,
    selected: Option<String>,
    diff: Entity<DiffState>,
    shown_patch: Option<ShownPatch>,
    diff_error: Option<SharedString>,
    diff_task: Option<Task<()>>,
    collapsed: HashSet<String>,
    rows: Rc<Vec<ListRow>>,
    list_scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Changes {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("Message (⌘↵ to commit)")
        });
        let diff = cx.new(|cx| DiffState::new([], cx));
        let subscriptions = vec![
            // EXTERNAL(gpui-kit): Diff notifies DiffState after measuring during paint; observe it so the parent sheet re-renders.
            cx.observe(&diff, |_, _, cx| cx.notify()),
            cx.subscribe(&message, |this, message, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let empty = message.read(cx).value().trim().is_empty();
                    if empty != this.changes.message_empty {
                        this.changes.message_empty = empty;
                        cx.notify();
                    }
                }
            }),
        ];
        Self {
            repo: None,
            status: None,
            status_error: None,
            status_task: None,
            refresh_queued: false,
            revision: 0,
            discover_task: None,
            git_task: None,
            git_pending: 0,
            operation: None,
            push_queued: false,
            message,
            message_empty: true,
            selected: None,
            diff,
            shown_patch: None,
            diff_error: None,
            diff_task: None,
            collapsed: HashSet::new(),
            rows: Rc::default(),
            list_scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn repo(&self) -> Option<&Repo> {
        self.repo.as_ref()
    }

    fn change(&self, path: &str) -> Option<&Change> {
        self.status.as_ref()?.change(path)
    }

    fn rebuild_rows(&mut self) {
        let Some(status) = &self.status else {
            self.rows = Rc::default();
            return;
        };
        let changes = status.changes();
        let rows = change_rows(changes, &self.collapsed)
            .into_iter()
            .map(|row| match row {
                ChangeRow::Folder {
                    path,
                    label,
                    depth,
                    count,
                    staged,
                    expanded,
                } => ListRow::Folder {
                    path: path.into(),
                    label: label.into(),
                    depth,
                    included: match staged {
                        0 => Included::None,
                        staged if staged == count => Included::All,
                        _ => Included::Some,
                    },
                    expanded,
                },
                ChangeRow::File { index, depth } => {
                    let change = &changes[index];
                    let path = change.path();
                    let name = path.rsplit('/').next().unwrap_or(path);
                    let name = if crate::folder::is_markdown(Path::new(name)) {
                        split_extension(name).0
                    } else {
                        name.to_string()
                    };
                    ListRow::File {
                        path: path.to_string().into(),
                        name: name.into(),
                        depth,
                        included: match change.staged() {
                            Staged::No => Included::None,
                            Staged::Partly => Included::Some,
                            Staged::Yes => Included::All,
                        },
                        mark: Mark::of(change),
                    }
                }
            })
            .collect();
        self.rows = Rc::new(rows);
    }

    fn staged_count(&self) -> usize {
        self.status.as_ref().map_or(0, |status| {
            status
                .changes()
                .iter()
                .filter(|change| change.staged() != Staged::No)
                .count()
        })
    }
}

impl Workspace {
    pub(super) fn has_repository(&self) -> bool {
        self.changes.repo.is_some()
    }

    pub(super) fn showing_diff(&self) -> bool {
        let picked = match self.sidebar_view {
            SidebarView::Files | SidebarView::Outline | SidebarView::Search => false,
            SidebarView::Changes => self.changes.selected.is_some(),
            SidebarView::History => self.history.selected().is_some(),
        };
        picked && self.sidebar_visible && !self.settings_open
    }

    pub(super) fn discover_repository(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let discover = cx.background_spawn(async move { Repo::discover(&folder) });
        self.changes.discover_task = Some(cx.spawn(async move |this, cx| {
            let repo = discover.await;
            this.update(cx, |this, cx| {
                this.changes.discover_task = None;
                let moved =
                    this.changes.repo.as_ref().map(Repo::root) != repo.as_ref().map(Repo::root);
                if moved {
                    this.changes.status = None;
                    this.changes.status_error = None;
                    this.changes.selected = None;
                    this.changes.shown_patch = None;
                    this.changes.collapsed.clear();
                    this.changes.rebuild_rows();
                    this.reset_history();
                }
                this.changes.repo = repo;
                if this.changes.repo.is_some() {
                    this.refresh_changes(cx);
                } else if this.sidebar_view.needs_repository() {
                    this.sidebar_view = SidebarView::Files;
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn refresh_changes(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.changes.repo.clone() else {
            return;
        };
        if self.changes.status_task.is_some() {
            self.changes.refresh_queued = true;
            return;
        }
        let revision = self.changes.revision;
        let read = cx.background_spawn(async move { repo.status() });
        self.changes.status_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                this.changes.status_task = None;
                let pending = this.changes.git_pending > 0;
                let stale = pending || this.changes.revision != revision;
                let queued = std::mem::take(&mut this.changes.refresh_queued);
                if !pending && (stale || queued) {
                    this.refresh_changes(cx);
                }
                if stale {
                    return;
                }
                match result {
                    Ok(status) => {
                        this.changes.status_error = None;
                        if let Some(path) = &this.changes.selected
                            && status.change(path).is_none()
                        {
                            this.changes.selected = None;
                        }
                        this.changes.status = Some(status);
                        this.changes.rebuild_rows();
                        this.load_diff(cx);
                        if this.history_visible() {
                            this.load_history(cx);
                        }
                    }
                    Err(error) => {
                        this.changes.status_error = Some(sentence(&error.to_string()).into());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn run_git<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        command: impl FnOnce(&Repo) -> Result<T, GitError> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, GitError>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(repo) = self.changes.repo.clone() else {
            return;
        };
        self.changes.revision += 1;
        self.changes.git_pending += 1;
        // EXTERNAL(git): serialize mutating git commands so concurrent runs do not contend on .git/index.lock.
        let previous = self.changes.git_task.take();
        self.changes.git_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx.background_spawn(async move { command(&repo) }).await;
            this.update_in(cx, |this, window, cx| {
                this.changes.git_pending -= 1;
                done(this, result, window, cx);
                this.changes.revision += 1;
                this.refresh_changes(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_staged(
        &mut self,
        paths: Vec<String>,
        stage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.changes.operation.is_some() {
            return;
        }
        let Some(status) = self.changes.status.as_mut() else {
            return;
        };
        let changes: Vec<Change> = status
            .changes_mut()
            .iter_mut()
            .filter(|change| paths.iter().any(|path| path == change.path()))
            .map(|change| {
                let original = change.clone();
                change.set_staged(stage);
                original
            })
            .collect();
        if changes.is_empty() {
            return;
        }
        self.changes.rebuild_rows();
        self.run_git(
            window,
            cx,
            move |repo| {
                if stage {
                    repo.stage(&changes)
                } else {
                    repo.unstage(&changes)
                }
            },
            move |_, result, window, cx| {
                if let Err(error) = result {
                    let verb = if stage { "stage" } else { "unstage" };
                    window.push_notification(
                        Notification::error(format!(
                            "Couldn’t {verb} the files. {}",
                            sentence(&error.to_string())
                        )),
                        cx,
                    );
                }
            },
        );
        cx.notify();
    }

    pub(super) fn stage_all(&mut self, _: &StageAll, window: &mut Window, cx: &mut Context<Self>) {
        self.stage_every(true, window, cx);
    }

    pub(super) fn unstage_all(
        &mut self,
        _: &UnstageAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stage_every(false, window, cx);
    }

    fn stage_every(&mut self, stage: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self
            .changes
            .status
            .iter()
            .flat_map(Status::changes)
            .filter(|change| match change.staged() {
                Staged::No => stage,
                Staged::Partly => true,
                Staged::Yes => !stage,
            })
            .map(|change| change.path().to_string())
            .collect();
        self.set_staged(paths, stage, window, cx);
    }

    fn can_commit(&self) -> bool {
        self.changes.operation.is_none()
            && self.changes.staged_count() > 0
            && !self.changes.message_empty
    }

    pub(super) fn commit(&mut self, _: &Commit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_commit() {
            return;
        }
        let message = self.changes.message.read(cx).value().trim().to_string();
        self.changes.operation = Some(Operation::Committing);
        self.run_git(
            window,
            cx,
            move |repo| repo.commit(&message),
            |this, result, window, cx| {
                this.changes.operation = None;
                let push = std::mem::take(&mut this.changes.push_queued);
                match result {
                    Ok(()) => {
                        this.changes.message.update(cx, |message, cx| {
                            message.set_value("", window, cx);
                        });
                        // EXTERNAL(gpui-kit): TextareaState::set_value does not emit InputEvent::Change.
                        this.changes.message_empty = true;
                        if push {
                            this.push(&Push, window, cx);
                        }
                    }
                    Err(error) => window.push_notification(
                        Notification::error(format!(
                            "Couldn’t commit. {}",
                            sentence(&error.to_string())
                        )),
                        cx,
                    ),
                }
            },
        );
        cx.notify();
    }

    pub(super) fn push(&mut self, _: &Push, window: &mut Window, cx: &mut Context<Self>) {
        match self.changes.operation {
            Some(Operation::Pushing) => return,
            Some(Operation::Committing) => {
                self.changes.push_queued = true;
                return;
            }
            None => {}
        }
        if !self.has_repository() {
            return;
        }
        self.changes.operation = Some(Operation::Pushing);
        self.run_git(
            window,
            cx,
            |repo| {
                let status = repo.status()?;
                if !status.can_push() {
                    return Ok(None);
                }
                let branch = status.branch().unwrap_or("The branch").to_string();
                repo.push(&status).map(|remote| Some((branch, remote)))
            },
            |this, result, window, cx| {
                this.changes.operation = None;
                match result {
                    Ok(Some((branch, remote))) => {
                        window.push_notification(
                            Notification::success(format!("Pushed {branch} to {remote}.")),
                            cx,
                        );
                    }
                    Ok(None) => {
                        window.push_notification(Notification::info("Nothing to push."), cx);
                    }
                    Err(error) => window.push_notification(
                        Notification::error(format!("Couldn’t push. {}", push_problem(&error))),
                        cx,
                    ),
                }
            },
        );
        cx.notify();
    }

    pub(super) fn show_files(
        &mut self,
        _: &ShowFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_sidebar_view(SidebarView::Files, window, cx);
    }

    pub(super) fn show_outline(
        &mut self,
        _: &ShowOutline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_sidebar_view(SidebarView::Outline, window, cx);
    }

    pub(super) fn show_changes(
        &mut self,
        _: &ShowChanges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.require_repository("changes", window, cx) {
            self.set_sidebar_view(SidebarView::Changes, window, cx);
        }
    }

    pub(super) fn show_history(
        &mut self,
        _: &ShowHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.require_repository("history", window, cx) {
            self.set_sidebar_view(SidebarView::History, window, cx);
        }
    }

    fn require_repository(&self, what: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.has_repository() {
            return true;
        }
        let message = match &self.folder {
            Some(folder) => format!(
                "“{}” isn’t in a Git repository, so it has no {what} to show.",
                super::file_name(folder)
            ),
            None => format!("Open a folder in a Git repository to see its {what}."),
        };
        window.push_notification(Notification::info(message), cx);
        false
    }

    pub(super) fn set_sidebar_view(
        &mut self,
        view: SidebarView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if view.needs_repository() && !self.has_repository() {
            return;
        }
        if view != SidebarView::Files {
            self.commit_rename(false, window, cx);
        }
        let shown = self.sidebar_visible && self.sidebar_view == view;
        self.sidebar_visible = true;
        self.sidebar_view = view;
        if view == SidebarView::Changes && !shown {
            let active = self.tab().document.path().and_then(|path| {
                let repo = self.changes.repo.as_ref()?;
                let relative = path.strip_prefix(repo.root()).ok()?;
                Some(relative.to_string_lossy().replace('\\', "/"))
            });
            let changes = self.changes.status.as_ref().map(Status::changes);
            let selected = active
                .filter(|path| changes.is_some_and(|c| c.iter().any(|c| c.path() == path)))
                .or_else(|| {
                    changes
                        .and_then(|c| c.first())
                        .map(|c| c.path().to_string())
                });
            self.changes.selected = selected;
            self.changes.diff_error = None;
            self.load_diff(cx);
            self.refresh_changes(cx);
        }
        if view == SidebarView::History && !shown {
            self.load_history(cx);
        }
        self.catch_up_search(window, cx);
        cx.notify();
    }

    fn select_change(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.changes.selected == path {
            return;
        }
        self.changes.selected = path;
        self.changes.diff_error = None;
        self.load_diff(cx);
        cx.notify();
    }

    pub(super) fn close_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.sidebar_view {
            SidebarView::History => self.select_commit(None, cx),
            _ => self.select_change(None, cx),
        }
        self.focus_content(window, cx);
    }

    fn toggle_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.changes.collapsed.remove(path) {
            self.changes.collapsed.insert(path.to_string());
        }
        self.changes.rebuild_rows();
        cx.notify();
    }

    fn stage_folder(
        &mut self,
        path: &str,
        stage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(status) = &self.changes.status else {
            return;
        };
        let paths = paths_inside(status.changes(), path);
        self.set_staged(paths, stage, window, cx);
    }

    fn edit_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .changes
            .selected
            .as_ref()
            .zip(self.changes.repo.as_ref())
            .map(|(path, repo)| repo.absolute(path))
        else {
            return;
        };
        self.close_diff(window, cx);
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        match self.tab_index_of_path(&path) {
            Some(ix) => self.activate_tab(ix, window, cx),
            None => self.confirm_discard(window, cx, move |this, window, cx| {
                this.open_path(path.clone(), window, cx);
            }),
        }
    }

    fn load_diff(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_view != SidebarView::Changes {
            self.changes.diff_task = None;
            return;
        }
        let (Some(repo), Some(change), Some(status)) = (
            self.changes.repo.clone(),
            self.changes
                .selected
                .as_deref()
                .and_then(|path| self.changes.change(path))
                .cloned(),
            self.changes.status.as_ref(),
        ) else {
            self.changes.diff_task = None;
            return;
        };
        let has_commits = status.has_commits();
        let read = cx.background_spawn(async move {
            let patch = repo.diff(&change, has_commits)?;
            let files = DiffFile::parse(&patch)
                .map_err(|error| GitError::new(error.message().to_string()))?;
            let mut hasher = DefaultHasher::new();
            patch.hash(&mut hasher);
            Ok::<_, GitError>((
                ShownPatch {
                    path: change.path().to_string(),
                    patch_hash: hasher.finish(),
                },
                files,
            ))
        });
        self.changes.diff_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                this.changes.diff_task = None;
                match result {
                    Ok((shown, files)) => {
                        if this.changes.selected.as_ref() != Some(&shown.path) {
                            return;
                        }
                        this.changes.diff_error = None;
                        let shown = Some(shown);
                        if this.changes.shown_patch != shown {
                            this.changes.shown_patch = shown;
                            this.changes
                                .diff
                                .update(cx, |diff, cx| diff.set_files(files, cx));
                        }
                    }
                    Err(error) => {
                        this.changes.diff_error = Some(sentence(&error.to_string()).into());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn render_sidebar_switch(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let tab = |view: SidebarView| {
            let (icon, label, action): (Icon, &'static str, &'static dyn gpui_kit::Action) =
                match view {
                    SidebarView::Files => (IconName::Folder.into(), "Files", &ShowFiles),
                    SidebarView::Outline => {
                        (AssetIcon::TableOfContents.into(), "Outline", &ShowOutline)
                    }
                    SidebarView::Search => (IconName::Search.into(), "Search", &ShowSearch),
                    SidebarView::Changes => (AssetIcon::GitCompare.into(), "Changes", &ShowChanges),
                    SidebarView::History => (AssetIcon::GitGraph.into(), "History", &ShowHistory),
                };
            let selected = view == self.sidebar_view;
            crate::chrome::icon_button(label, icon, label, action, selected, cx)
                .toggled(selected)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_sidebar_view(view, window, cx);
                }))
        };
        let divider_color = crate::chrome::divider_color(cx);
        div()
            .flex()
            .items_center()
            .w_full()
            .gap_1()
            .child(tab(SidebarView::Files))
            .child(tab(SidebarView::Outline))
            .child(tab(SidebarView::Search))
            .when(self.has_repository(), |row| {
                row.child(div().w_px().h_3p5().mx_0p5().bg(divider_color))
                    .child(tab(SidebarView::Changes))
                    .child(tab(SidebarView::History))
            })
    }

    pub(super) fn render_branch_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let status = self.changes.status.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let busy = self.changes.operation.is_some();
        let pushing = self.changes.operation == Some(Operation::Pushing);
        let staged = self.changes.staged_count();
        let total = status.changes().len();
        let distance = [(status.ahead(), "↑"), (status.behind(), "↓")]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, arrow)| format!("{arrow}{}", format_count(count)))
            .collect::<Vec<_>>()
            .join(" ");
        let distance_label = match (status.ahead(), status.behind()) {
            (0, 0) => None,
            (ahead, 0) => Some(format!("{} to push", commits(ahead))),
            (0, behind) => Some(format!("{} to pull", commits(behind))),
            (ahead, behind) => Some(format!("{} to push, {behind} to pull", commits(ahead))),
        };
        let can_stage_all = !busy && staged < total;
        let can_unstage_all = !busy && staged > 0;
        let staging = self.sidebar_view == SidebarView::Changes;
        let reading = self.changes.status_task.is_some() || self.history.is_reading();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .h_8()
                .mx_2()
                .pl_1()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .text_size(crate::chrome::label_size())
                        .child(Icon::new(AssetIcon::GitBranch).xsmall().text_color(muted))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(status.branch().is_none(), |this| this.text_color(muted))
                                .child(status.branch().unwrap_or("Detached").to_string()),
                        )
                        .when_some(distance_label, |this, label| {
                            this.child(
                                div()
                                    .id("branch-distance")
                                    .flex_none()
                                    .text_xs()
                                    .text_color(muted)
                                    .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(label.clone()).build(window, cx)
                                    })
                                    .child(distance),
                            )
                        }),
                )
                .when(reading && !busy, |this| {
                    this.child(Spinner::new().xsmall().color(muted))
                })
                .when(status.can_push() || pushing, |this| {
                    let target = status.upstream().map_or_else(
                        || "Push this branch".to_string(),
                        |upstream| format!("Push to {upstream}"),
                    );
                    this.child(
                        Button::new("push")
                            .xsmall()
                            .outline()
                            .icon(IconName::ArrowUp)
                            .label("Push")
                            .tooltip_with_action(target, &Push, Some(KEY_CONTEXT))
                            .loading(pushing)
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.push(&Push, window, cx)),
                            ),
                    )
                })
                .child(
                    crate::chrome::icon_control(
                        "changes-actions",
                        IconName::Ellipsis,
                        "Repository actions",
                        false,
                        cx,
                    )
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, _, _| {
                            let menu = if staging {
                                menu.menu_with_disabled(
                                    "Stage All",
                                    Box::new(StageAll),
                                    !can_stage_all,
                                )
                                .menu_with_disabled(
                                    "Unstage All",
                                    Box::new(UnstageAll),
                                    !can_unstage_all,
                                )
                                .separator()
                            } else {
                                menu
                            };
                            menu.menu("Refresh", Box::new(RefreshFolder))
                        },
                    ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_changes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let header = self.render_branch_header(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let Some(status) = self.changes.status.as_ref() else {
            let body = match &self.changes.status_error {
                Some(error) => sidebar_empty_state(
                    IconName::TriangleAlert,
                    "Couldn’t read changes",
                    "Git reported a problem with this repository.",
                )
                .child(div().text_xs().text_color(muted).child(error.clone()))
                .into_any_element(),
                None => Empty::new()
                    .flex_none()
                    .justify_start()
                    .px_4()
                    .pt_10()
                    .header(
                        EmptyHeader::new()
                            .media(EmptyMedia::new().child(Spinner::new().small()))
                            .title(EmptyTitle::new().child("Reading changes…")),
                    )
                    .into_any_element(),
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .child(body)
                .into_any_element();
        };

        let busy = self.changes.operation.is_some();
        let staged = self.changes.staged_count();
        let total = status.changes().len();
        let all_staged = total > 0 && staged == total;

        if total == 0 {
            let description = if status.ahead() > 0 {
                "Every change is committed. Push to send the commits to the remote."
            } else {
                "Edits to files in this repository show here, ready to commit."
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(header)
                .child(sidebar_empty_state(
                    IconName::Check,
                    "No changes",
                    description,
                ))
                .into_any_element();
        }

        let rem = window.rem_size();
        let rows = self.changes.rows.clone();
        let selected = self.changes.selected.clone();
        let workspace = cx.weak_entity();
        let list = uniform_list("changes-list", rows.len(), move |range, _, cx| {
            range
                .map(|ix| render_row(&rows[ix], selected.as_deref(), busy, rem, &workspace, cx))
                .collect()
        })
        .track_scroll(&self.changes.list_scroll)
        .flex_1()
        .min_h_0()
        .pt_1();

        let theme = cx.theme();
        let count = match staged {
            0 => "Nothing staged".to_string(),
            staged if all_staged => files(staged),
            staged => format!("{staged} of {}", files(total)),
        };
        let root = self.changes.repo.as_ref().map(Repo::root);
        let unsaved = self.tabs.iter().any(|tab| {
            tab.document.is_dirty()
                && tab
                    .document
                    .path()
                    .zip(root)
                    .is_some_and(|(path, root)| path.starts_with(root))
        });
        let committing = self.changes.operation == Some(Operation::Committing);
        let can_commit = self.can_commit();
        let focused = self.changes.message.focus_handle(cx).is_focused(window);
        let composer = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1p5()
            .p_2()
            .when(unsaved, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_1()
                        .text_xs()
                        .text_color(muted)
                        .child(
                            div()
                                .flex_none()
                                .size_1p5()
                                .rounded_full()
                                .bg(theme.warning),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child("Unsaved edits won’t be included"),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(if focused { theme.ring } else { theme.input })
                    .bg(theme.background)
                    .child(
                        div()
                            .id("commit-message")
                            .px_1()
                            .pt_1()
                            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                                if enter.secondary {
                                    cx.stop_propagation();
                                    this.commit(&Commit, window, cx);
                                }
                            }))
                            .child(
                                Textarea::new(&self.changes.message)
                                    .small()
                                    .appearance(false)
                                    .aria_label("Commit message")
                                    .disabled(committing),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .p_1()
                            .pl_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(count),
                            )
                            .child(
                                Button::new("commit")
                                    .small()
                                    .when(can_commit || committing, |this| this.primary())
                                    .rounded(theme.radius_lg - rem * 0.25)
                                    .label("Commit")
                                    .loading(committing)
                                    .disabled(!can_commit)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.commit(&Commit, window, cx)
                                    })),
                            ),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(header)
            .child(list)
            .child(composer)
            .into_any_element()
    }

    pub(super) fn render_diff_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.sidebar_view == SidebarView::History {
            return self.render_commit_header(window, cx);
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let path = self.changes.selected.clone().unwrap_or_default();
        let change = self.changes.change(&path);
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let (stem, extension) = split_extension(&name);
        let file = self.changes.diff.read(cx).files().first().cloned();
        let shown = self
            .changes
            .shown_patch
            .as_ref()
            .is_some_and(|shown| shown.path == path);
        let counts = file
            .filter(|_| shown)
            .map(|file| (file.additions(), file.deletions()));
        let can_edit = change.is_some_and(|change| change.kind() != ChangeKind::Deleted);
        let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));

        div()
            .flex()
            .flex_none()
            .items_center()
            .border_b_1()
            .h(window.rem_size() * crate::chrome::PANE_HEADER_REMS)
            .pl_4()
            .pr_2()
            .bg(gpui_kit::transparent_black())
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .text_size(crate::chrome::label_size())
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .max_w_80()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(stem),
                            )
                            .when_some(extension, |this, extension| {
                                this.child(div().flex_none().text_color(muted).child(extension))
                            }),
                    )
                    .when_some(change, |this, change| {
                        let label = match change.original() {
                            Some(original) => format!("Renamed from {original}"),
                            None => change.kind().label().to_string(),
                        };
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(muted)
                                .child(label),
                        )
                    })
                    .when_some(counts, |this, (added, removed)| {
                        this.child(
                            div()
                                .flex()
                                .flex_none()
                                .gap_1p5()
                                .text_xs()
                                .font_features(tnum)
                                .when(added > 0, |this| {
                                    this.child(
                                        div()
                                            .text_color(theme.success)
                                            .child(format!("+{}", format_count(added))),
                                    )
                                })
                                .when(removed > 0, |this| {
                                    this.child(
                                        div()
                                            .text_color(theme.danger)
                                            .child(format!("−{}", format_count(removed))),
                                    )
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .when(can_edit, |this| {
                        this.child(
                            Button::new("edit-change")
                                .small()
                                .outline()
                                .label("Edit")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.edit_change(window, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("close-diff")
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .accessibility_label("Close diff")
                            .tooltip("Close diff (Esc)")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_diff(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_diff_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.sidebar_view == SidebarView::History {
            return self.render_commit_body(cx);
        }
        let path = self.changes.selected.as_deref().unwrap_or_default();
        let shown = self
            .changes
            .shown_patch
            .as_ref()
            .is_some_and(|shown| shown.path == path);
        let message = |icon: IconName, title: &'static str, description: String| {
            Empty::new()
                .size_full()
                .header(
                    EmptyHeader::new()
                        .media(
                            EmptyMedia::new()
                                .with_variant(EmptyMediaVariant::Icon)
                                .child(Icon::new(icon).small()),
                        )
                        .title(EmptyTitle::new().child(title))
                        .description(EmptyDescription::new().child(description)),
                )
                .into_any_element()
        };
        if let Some(error) = &self.changes.diff_error {
            return message(
                IconName::TriangleAlert,
                "Couldn’t show this change",
                error.to_string(),
            );
        }
        if !shown {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().small().color(cx.theme().muted_foreground))
                .into_any_element();
        }
        let file = self.changes.diff.read(cx).files().first().cloned();
        match file {
            Some(file) if file.is_binary() => message(
                IconName::File,
                "No text to compare",
                "This file isn’t text, so its changes can’t be shown line by line.".into(),
            ),
            Some(file) if file.has_changes() => Diff::new(&self.changes.diff)
                .soft_wrap(true)
                .change_background(true)
                .header_visible(false)
                .hunk_separator(DiffHunkSeparator::LineInfo)
                .change_indicator(DiffChangeIndicator::Signs)
                .border_0()
                .size_full()
                .into_any_element(),
            Some(file) if file.status() == DiffFileStatus::Renamed => message(
                IconName::Check,
                "Only the name changed",
                "The text is the same as in the last commit.".into(),
            ),
            Some(file) if file.status() == DiffFileStatus::Added => message(
                IconName::File,
                "Empty file",
                "This new file has no text yet.".into(),
            ),
            Some(file) if file.status() == DiffFileStatus::Deleted => message(
                IconName::File,
                "Empty file",
                "The deleted file had no text.".into(),
            ),
            _ => message(
                IconName::Check,
                "No changes to the text",
                "Only the file’s mode or line endings changed.".into(),
            ),
        }
    }

    pub(super) fn render_diff_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.sidebar_view == SidebarView::History {
            return self.render_commit_footer(cx);
        }
        let theme = cx.theme();
        let unsaved = self
            .changes
            .selected
            .as_ref()
            .zip(self.changes.repo.as_ref())
            .and_then(|(path, repo)| self.tab_index_of_path(&repo.absolute(path)))
            .is_some_and(|ix| self.tabs[ix].document.is_dirty());
        let has_commits = self
            .changes
            .status
            .as_ref()
            .is_some_and(Status::has_commits);
        let note = if unsaved {
            "Unsaved edits aren’t shown. Save to include them."
        } else if has_commits {
            "Compared with the last commit"
        } else {
            "Nothing committed yet"
        };
        StatusBar::new()
            .bg(gpui_kit::transparent_black())
            .border_color(theme.border)
            .h_6()
            .text_size(crate::chrome::status_size())
            .py_0()
            .px_4()
            .left(div().child(note))
            .into_any_element()
    }
}

fn commits(count: usize) -> String {
    match count {
        1 => "1 commit".into(),
        count => format!("{} commits", format_count(count)),
    }
}

fn files(count: usize) -> String {
    match count {
        1 => "1 file".into(),
        count => format!("{} files", format_count(count)),
    }
}

fn push_problem(error: &GitError) -> String {
    let text = error.to_string();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    // EXTERNAL(git): git prints "[rejected]" for non-fast-forward pushes, while server hooks print "[remote rejected]".
    if says(&["[rejected]", "(fetch first)", "(non-fast-forward)"]) {
        "The remote has commits this branch doesn’t. Pull them in Terminal, then push again.".into()
    } else if says(&[
        "Authentication failed",
        "could not read Username",
        "Permission denied",
        "terminal prompts disabled",
    ]) {
        "Git couldn’t sign in to the remote. Check your credentials in Terminal, then push again."
            .into()
    } else {
        sentence(&text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Included {
    None,
    Some,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Modified,
    Added,
    Untracked,
    Deleted,
    Renamed,
    Conflict,
}

#[derive(Clone, Copy)]
struct MarkAppearance {
    letter: &'static str,
    meaning: &'static str,
    color: gpui_kit::Hsla,
}

impl Mark {
    fn of(change: &Change) -> Self {
        match change.kind() {
            ChangeKind::Edited => Self::Modified,
            ChangeKind::New if change.tracked() => Self::Added,
            ChangeKind::New => Self::Untracked,
            ChangeKind::Deleted => Self::Deleted,
            ChangeKind::Renamed => Self::Renamed,
            ChangeKind::Conflicted => Self::Conflict,
        }
    }

    fn appearance(self, cx: &gpui_kit::App) -> MarkAppearance {
        let theme = cx.theme();
        let (letter, meaning, color) = match self {
            Self::Modified => ("M", "Modified", theme.warning),
            Self::Added => ("A", "Added", theme.success),
            Self::Untracked => ("U", "Untracked", theme.success),
            Self::Deleted => ("D", "Deleted", theme.danger),
            Self::Renamed => ("R", "Renamed", theme.info),
            Self::Conflict => ("C", "Conflict", theme.danger),
        };
        MarkAppearance {
            letter,
            meaning,
            color,
        }
    }
}

#[derive(Clone, Debug)]
enum ListRow {
    Folder {
        path: SharedString,
        label: SharedString,
        depth: usize,
        included: Included,
        expanded: bool,
    },
    File {
        path: SharedString,
        name: SharedString,
        depth: usize,
        included: Included,
        mark: Mark,
    },
}

fn render_row(
    row: &ListRow,
    selected: Option<&str>,
    busy: bool,
    rem: gpui_kit::Pixels,
    workspace: &gpui_kit::WeakEntity<Workspace>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let guide = theme.sidebar_border;
    let item = |id: String| {
        ListItem::new(SharedString::from(id))
            .h_7()
            .px_0()
            .py_0()
            .pl(rem * 0.25)
            .pr(rem * 0.125)
            .rounded(theme.radius)
            .text_size(crate::chrome::label_size())
    };
    let content = |depth, disclosure: gpui_kit::Div| {
        div()
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .children(super::tree_guides(depth, guide))
                    .child(disclosure),
            )
    };
    let element = match row {
        ListRow::Folder {
            path,
            label,
            depth,
            included,
            expanded,
        } => {
            let included = *included;
            let toggle = path.clone();
            let workspace_for_click = workspace.clone();
            item(format!("folder-{path}"))
                .accessibility_label(path.clone())
                .on_click(move |_, _, cx| {
                    workspace_for_click
                        .update(cx, |this, cx| this.toggle_folder(&toggle, cx))
                        .ok();
                })
                .child(
                    content(
                        *depth,
                        super::disclosure_slot().text_color(muted).child(
                            Icon::new(if *expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall(),
                        ),
                    )
                    .child(
                        super::icon_slot().child(
                            gpui_kit::img(if *expanded {
                                crate::file_icons::OPEN
                            } else {
                                crate::file_icons::FOLDER
                            })
                            .size_4(),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_0p5()
                            .truncate()
                            .child(label.clone()),
                    )
                    .child(stage_ring(
                        format!("stage-folder-{path}"),
                        included,
                        format!("everything in {path}"),
                        busy,
                        rem,
                        workspace,
                        {
                            let path = path.clone();
                            move |this, window, cx| {
                                let stage = included != Included::All;
                                this.stage_folder(&path, stage, window, cx);
                            }
                        },
                        cx,
                    )),
                )
        }
        ListRow::File {
            path,
            name,
            depth,
            included,
            mark,
        } => {
            let included = *included;
            let is_selected = selected == Some(path.as_ref());
            let appearance = mark.appearance(cx);
            let select = path.to_string();
            let workspace_for_click = workspace.clone();
            item(format!("change-{path}"))
                .selected(is_selected)
                .accessibility_label(path.clone())
                .on_click(move |_, _, cx| {
                    let select = select.clone();
                    workspace_for_click
                        .update(cx, |this, cx| this.select_change(Some(select), cx))
                        .ok();
                })
                .child(
                    content(*depth, super::disclosure_slot())
                        .child(
                            super::icon_slot().child(
                                gpui_kit::img(crate::file_icons::for_path(Path::new(
                                    path.as_ref(),
                                )))
                                .size_4(),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .pl_0p5()
                                .truncate()
                                .when(is_selected, |this| this.font_weight(FontWeight::MEDIUM))
                                .when(*mark == Mark::Deleted, |this| {
                                    this.line_through().text_color(muted)
                                })
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("status-{path}")))
                                .flex_none()
                                .w(rem)
                                .text_center()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(appearance.color)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(appearance.meaning).build(window, cx)
                                })
                                .child(appearance.letter),
                        )
                        .child(stage_ring(
                            format!("stage-{path}"),
                            included,
                            path.to_string(),
                            busy,
                            rem,
                            workspace,
                            {
                                let path = path.to_string();
                                move |this, window, cx| {
                                    let stage = included != Included::All;
                                    this.set_staged(vec![path.clone()], stage, window, cx);
                                }
                            },
                            cx,
                        )),
                )
        }
    };
    // EXTERNAL(gpui): uniform_list lays out each item at the full list width; inset via wrapper padding instead of margin.
    div().px_2().child(element).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn stage_ring(
    id: String,
    included: Included,
    object: String,
    busy: bool,
    rem: gpui_kit::Pixels,
    workspace: &gpui_kit::WeakEntity<Workspace>,
    toggle: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    cx: &gpui_kit::App,
) -> Button {
    let theme = cx.theme();
    let ring = div()
        .size(rem * 0.875)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .map(|this| match included {
            Included::None => this.border_1().border_color(theme.muted_foreground),
            Included::Some => this.bg(theme.muted_foreground).child(
                Icon::new(IconName::Minus)
                    .size(rem * 0.625)
                    .text_color(theme.background),
            ),
            Included::All => this.bg(theme.sidebar_foreground).child(
                Icon::new(IconName::Check)
                    .size(rem * 0.625)
                    .text_color(theme.sidebar),
            ),
        });
    let (verb, tooltip) = match included {
        Included::None => ("Stage", "Stage"),
        Included::Some => ("Stage", "Partly staged. Stage the rest"),
        Included::All => ("Unstage", "Unstage"),
    };
    let workspace = workspace.clone();
    Button::new(SharedString::from(id))
        .xsmall()
        .ghost()
        .child(ring)
        .accessibility_label(format!("{verb} {object}"))
        .tooltip(tooltip)
        .disabled(busy)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            workspace
                .update(cx, |this, cx| toggle(this, window, cx))
                .ok();
        })
}
