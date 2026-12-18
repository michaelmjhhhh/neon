use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::base::input::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{EditorState, Position, Rope, RopeExt as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Window};
use lint::{Config, FixMode, FixOutcome, Level, Resolver};

use super::{FixLintIssues, Workspace};

const LINT_DELAY: Duration = Duration::from_millis(500);

const MAX_ISSUES: usize = 1000;

struct LintResolver(Arc<Mutex<Resolver>>);

impl Global for LintResolver {}

fn resolver(cx: &mut App) -> Arc<Mutex<Resolver>> {
    if !cx.has_global::<LintResolver>() {
        let global = crate::settings_file::lint_config_path(cx);
        cx.set_global(LintResolver(Arc::new(Mutex::new(Resolver::new(global)))));
    }
    cx.global::<LintResolver>().0.clone()
}

fn resolve(resolver: &Mutex<Resolver>, file: Option<&Path>, folder: Option<&Path>) -> Arc<Config> {
    resolver
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .resolve(file, folder)
}

struct Issue {
    diagnostic: Diagnostic,
    transient: bool,
    line: u32,
}

fn issues(source: &str, config: &Config, caret: usize) -> Vec<Issue> {
    let mut findings = lint::lint(source, config);
    if findings.is_empty() {
        return Vec::new();
    }
    debug_assert!(findings.is_sorted_by_key(|finding| finding.range.start));
    if findings.len() > MAX_ISSUES {
        let at = findings.partition_point(|finding| finding.range.start < caret);
        let start = at
            .saturating_sub(MAX_ISSUES / 2)
            .min(findings.len() - MAX_ISSUES);
        findings.drain(..start);
        findings.truncate(MAX_ISSUES);
    }
    let positions = lint::Positions::new(source);
    findings
        .into_iter()
        .map(|finding| {
            let (line, column) = positions.at(finding.range.start);
            let (end_line, end_column) = positions.at(finding.range.end);
            let severity = match finding.level {
                Level::Info | Level::Off => DiagnosticSeverity::Info,
                Level::Warning => DiagnosticSeverity::Warning,
            };
            let diagnostic = Diagnostic::new(
                Position::new(line, column)..Position::new(end_line, end_column),
                SharedString::from(finding.message.into_owned()),
            )
            .with_severity(severity)
            .with_code(finding.rule.to_string())
            .with_source("neonlint");
            Issue {
                diagnostic,
                transient: finding.transient,
                line,
            }
        })
        .collect()
}

fn mark(editor: &Entity<EditorState>, issues: Vec<Issue>, cx: &mut App) {
    editor.update(cx, |editor, cx| {
        let caret_line = editor.text().offset_to_point(editor.cursor()).row as u32;
        let Some(marked) = editor.diagnostics_mut() else {
            return;
        };
        if marked.is_empty() && issues.is_empty() {
            return;
        }
        marked.clear();
        marked.extend(
            issues
                .into_iter()
                .filter(|issue| !(issue.transient && issue.line == caret_line))
                .map(|issue| issue.diagnostic),
        );
        cx.notify();
    });
}

fn apply_fix(
    editor: &Entity<EditorState>,
    source: &str,
    outcome: &FixOutcome,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(edit) = lint::minimal_edit(source, &outcome.text) else {
        return;
    };
    editor.update(cx, |editor, cx| {
        let selection = editor.selected_range();
        let scroll = editor.scroll_offset();
        editor.set_selected_range(edit.range, cx);
        editor.replace(edit.text, window, cx);
        let selection = outcome.map_offset(selection.start)..outcome.map_offset(selection.end);
        editor.set_selected_range(selection, cx);
        // EXTERNAL(gpui-kit): set_selected_range and replace scroll the editor to the edited range; restore the prior scroll offset.
        editor.set_scroll_offset(scroll, cx);
    });
}

struct LintInputs {
    resolver: Arc<Mutex<Resolver>>,
    file: Option<PathBuf>,
    folder: Option<PathBuf>,
}

impl Workspace {
    fn lint_inputs(&self, ix: usize, cx: &mut App) -> LintInputs {
        LintInputs {
            resolver: resolver(cx),
            file: self.tabs[ix].document.path().map(Path::to_path_buf),
            folder: self.folder.clone(),
        }
    }

    pub(super) fn text_changed(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.tabs[ix].text_version += 1;
        self.lint_tab(ix, true, cx);
    }

    pub(super) fn lint_visible_tabs(&mut self, cx: &mut Context<Self>) {
        let other = self.other_pane_tab().map(|tab| tab.id);
        for ix in 0..self.tabs.len() {
            let tab = &self.tabs[ix];
            let visible = ix == self.active_tab || Some(tab.id) == other;
            if visible && tab.linted_version != Some(tab.text_version) {
                self.lint_tab(ix, false, cx);
            }
        }
    }

    pub(super) fn relint(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.linted_version = None;
        }
        self.lint_visible_tabs(cx);
    }

    fn lint_tab(&mut self, ix: usize, wait: bool, cx: &mut Context<Self>) {
        let settings = crate::settings_file::lint_settings(cx);
        let LintInputs {
            resolver,
            file,
            folder,
        } = self.lint_inputs(ix, cx);
        let tab = &mut self.tabs[ix];
        let version = tab.text_version;
        tab.linted_version = Some(version);
        let editor = tab.editor.clone();
        let text: Rope = editor.read(cx).text().clone();
        let caret = editor.read(cx).cursor();
        tab.lint_task = Some(cx.spawn(async move |this, cx| {
            if wait {
                cx.background_executor().timer(LINT_DELAY).await;
            }
            let issues = cx
                .background_spawn(async move {
                    if !settings.enabled {
                        return Vec::new();
                    }
                    let config = resolve(&resolver, file.as_deref(), folder.as_deref());
                    if config.is_empty() || !config.show_issues().unwrap_or(settings.issues) {
                        return Vec::new();
                    }
                    issues(&text.to_string(), &config, caret)
                })
                .await;
            this.update(cx, |this, cx| {
                let current = this
                    .tabs
                    .iter()
                    .any(|tab| tab.editor == editor && tab.text_version == version);
                if current {
                    mark(&editor, issues, cx);
                }
            })
            .ok();
        }));
    }

    pub(super) fn fix_lint_issues(
        &mut self,
        _: &FixLintIssues,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        if !crate::settings_file::lint_settings(cx).enabled {
            window.push_notification(
                Notification::info("Linting is off. Turn it on in Settings › Editor."),
                cx,
            );
            return;
        }
        let ix = self.active_tab;
        let LintInputs {
            resolver,
            file,
            folder,
        } = self.lint_inputs(ix, cx);
        let tab = &self.tabs[ix];
        let (editor, version) = (tab.editor.clone(), tab.text_version);
        let text: Rope = editor.read(cx).text().clone();
        let run = cx.background_spawn(async move {
            let config = resolve(&resolver, file.as_deref(), folder.as_deref());
            let source = text.to_string();
            let outcome = lint::fix(&source, &config, FixMode::All);
            let remaining_manual_issues = lint::lint(
                outcome.as_ref().map_or(&source, |outcome| &outcome.text),
                &config,
            )
            .len();
            (config, source, outcome, remaining_manual_issues)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (config, source, outcome, remaining_manual_issues) = run.await;
            this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.tabs.iter().find(|tab| tab.editor == editor) else {
                    return;
                };
                if tab.text_version != version {
                    window.push_notification(
                        Notification::info("The note changed while it was being fixed. Try again."),
                        cx,
                    );
                    return;
                }
                if let Some(outcome) = &outcome {
                    apply_fix(&editor, &source, outcome, window, cx);
                }
                let notification = fix_summary(&config, outcome.as_ref(), remaining_manual_issues);
                window.push_notification(notification, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn fix_before_save(
        &mut self,
        tab_id: u64,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Task<Option<(String, FixOutcome)>>> {
        let settings = crate::settings_file::lint_settings(cx);
        if !settings.enabled {
            return None;
        }
        let ix = self.tabs.iter().position(|tab| tab.id == tab_id)?;
        let LintInputs {
            resolver, folder, ..
        } = self.lint_inputs(ix, cx);
        let file = Some(path.to_path_buf());
        let text: Rope = self.tabs[ix].editor.read(cx).text().clone();
        Some(cx.background_spawn(async move {
            let config = resolve(&resolver, file.as_deref(), folder.as_deref());
            if !config.fix_on_save().unwrap_or(settings.on_save) || !config.fixes_on_save() {
                return None;
            }
            let source = text.to_string();
            let outcome = lint::fix(&source, &config, FixMode::OnSave)?;
            Some((source, outcome))
        }))
    }

    pub(super) fn apply_save_fix(
        &mut self,
        tab_id: u64,
        version: u64,
        fixed: Option<(String, FixOutcome)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((source, outcome)) = fixed else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        if tab.text_version == version {
            let editor = tab.editor.clone();
            apply_fix(&editor, &source, &outcome, window, cx);
        }
    }
}

fn fix_summary(config: &Config, outcome: Option<&FixOutcome>, left: usize) -> Notification {
    if config.is_ignored() {
        return Notification::info("This note is ignored by its folder’s .neonlint.toml.");
    }
    if let Some(error) = config.errors().first() {
        let more = config.errors().len() - 1;
        let more = if more > 0 {
            format!(" ({more} more)")
        } else {
            String::new()
        };
        return Notification::warning(format!("Lint configuration: {error}{more}"));
    }
    let fixed = outcome.map_or(0, |outcome| outcome.fixed);
    let mut message = match fixed {
        0 => "No issues to fix.".to_string(),
        1 => "Fixed 1 issue.".to_string(),
        n => format!("Fixed {n} issues."),
    };
    match left {
        0 => {}
        1 => message.push_str(" 1 needs a manual fix."),
        n => message.push_str(&format!(" {n} need a manual fix.")),
    }
    if let Some(outcome) = outcome
        && !outcome.rejected.is_empty()
    {
        let names: Vec<String> = outcome.rejected.iter().map(ToString::to_string).collect();
        message.push_str(&format!(
            " Left {} alone: fixing would change how the note reads.",
            names.join(", ")
        ));
    }
    if fixed == 0 {
        Notification::info(message)
    } else {
        Notification::success(message)
    }
}
