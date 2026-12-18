//! Settings that outlast the app: the appearance, each pane's typography, the
//! editor's line numbers, the line length and the layout new windows open
//! in, kept as JSON in the user's settings directory.

use std::path::{Path, PathBuf};

use gpui_kit::{App, Context, Global, Subscription, Window};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::theme::{self, Appearance};
use crate::workspace::LayoutMode;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    #[serde(deserialize_with = "or_default")]
    pub(crate) appearance: Appearance,
    pub(crate) editor: PaneTypography,
    pub(crate) preview: PaneTypography,
    /// Whether new windows show line numbers beside the editor. Off by
    /// default: prose reads better without a gutter, as in Typora.
    pub(crate) line_numbers: bool,
    /// Whether new windows number lines by their distance from the
    /// cursor's line, as Vim's `relativenumber`. Off by default.
    pub(crate) relative_line_numbers: bool,
    /// Whether the editor and the preview keep text to a readable line
    /// length, centered in a wide window. Off by default: text fills the
    /// pane, so a large screen is used.
    pub(crate) readable_line_length: bool,
    /// The layout new windows open in: Editor, Split or Preview.
    #[serde(deserialize_with = "or_default")]
    pub(crate) default_layout: LayoutMode,
    /// Whether Moonlit lints notes at all. On by default; off, no note is
    /// marked or fixed, whatever its folder's `.neonlint.toml` says.
    pub(crate) linting: bool,
    /// Whether the editor marks lint issues. Off by default, as is fixing
    /// on save: a folder's `.neonlint.toml` can turn either on for its notes.
    pub(crate) lint_issues: bool,
    /// Whether saving fixes the issues rules fix on save.
    pub(crate) lint_on_save: bool,
    /// Whether images and files pasted or dropped into a note go in an
    /// `assets` folder beside it. On by default, as the note's folder stays
    /// tidy; off, they go beside the note.
    pub(crate) attachments_in_assets: bool,
    /// Whether the editor takes Vim keys: Normal, Insert and Visual modes.
    /// Off by default.
    pub(crate) vim_mode: bool,
    /// Whether relative line numbers turn absolute while Vim's Insert mode
    /// types, as Zed's `vim.toggle_relative_line_numbers`. Off by default.
    pub(crate) absolute_line_numbers_in_insert: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            editor: PaneTypography::default(),
            preview: PaneTypography::default(),
            line_numbers: false,
            relative_line_numbers: false,
            readable_line_length: false,
            default_layout: LayoutMode::default(),
            linting: true,
            lint_issues: false,
            lint_on_save: false,
            attachments_in_assets: true,
            vim_mode: false,
            absolute_line_numbers_in_insert: false,
        }
    }
}

/// A choice's default when the file names one this version does not know,
/// such as a layout a later version added, so the other settings survive.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

/// A pane's chosen font and size; `None` keeps the default, so a default
/// that changes in a later version still applies.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PaneTypography {
    pub(crate) font: Option<String>,
    pub(crate) size: Option<u32>,
}

/// The loaded settings and where they are saved. Absent until
/// [`load`] runs, so tests and benchmarks never touch the user's file.
struct SettingsFile {
    path: PathBuf,
    settings: Settings,
}

impl Global for SettingsFile {}

/// Read the saved settings and apply the appearance. Call once at startup,
/// before opening windows; from then on, changes are saved as they happen.
pub fn load(cx: &mut App) {
    let Some(path) = config_dir().map(|dir| dir.join("settings.json")) else {
        return;
    };
    let settings: Settings = read(&path);
    theme::restore_appearance(settings.appearance, cx);
    cx.set_global(SettingsFile { path, settings });
}

/// The global lint configuration, beside the settings; `None` until
/// [`load`] runs, so tests never read the user's file.
pub(crate) fn lint_config_path(cx: &App) -> Option<PathBuf> {
    let file = cx.try_global::<SettingsFile>()?;
    Some(file.path.parent()?.join("lint.toml"))
}

/// The lint settings, read without copying the rest, as typing asks on
/// every pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LintSettings {
    /// Whether notes are linted at all.
    pub(crate) enabled: bool,
    /// Whether the editor marks issues, unless a folder says otherwise.
    pub(crate) issues: bool,
    /// Whether saving fixes them, unless a folder says otherwise.
    pub(crate) on_save: bool,
}

pub(crate) fn lint_settings(cx: &App) -> LintSettings {
    let settings = cx.try_global::<SettingsFile>().map(|file| &file.settings);
    let default = Settings::default();
    let settings = settings.unwrap_or(&default);
    LintSettings {
        enabled: settings.linting,
        issues: settings.lint_issues,
        on_save: settings.lint_on_save,
    }
}

/// Whether new attachments go in an `assets` folder beside the note.
pub(crate) fn attachments_in_assets(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .map_or(Settings::default().attachments_in_assets, |file| {
            file.settings.attachments_in_assets
        })
}

/// Whether editors take Vim keys.
pub(crate) fn vim_mode(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .is_some_and(|file| file.settings.vim_mode)
}

/// Whether relative line numbers turn absolute in Vim's Insert mode.
pub(crate) fn absolute_line_numbers_in_insert(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .is_some_and(|file| file.settings.absolute_line_numbers_in_insert)
}

/// The settings new windows start from.
pub(crate) fn saved(cx: &App) -> Settings {
    cx.try_global::<SettingsFile>()
        .map(|file| file.settings.clone())
        .unwrap_or_default()
}

/// Call `changed` whenever the saved settings change, from any window, so
/// every window can follow a setting it shows.
pub(crate) fn observe<T: 'static>(
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global::<SettingsFile>(changed)
}

/// [`observe`], for a change that needs the window.
pub(crate) fn observe_in<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global_in::<SettingsFile>(window, changed)
}

/// Change the settings and save them, if they were loaded.
pub(crate) fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    if !cx.has_global::<SettingsFile>() {
        return;
    }
    let file = cx.global_mut::<SettingsFile>();
    let before = file.settings.clone();
    change(&mut file.settings);
    if file.settings == before {
        return;
    }
    if let Err(error) = write(&file.path, &file.settings) {
        eprintln!("Couldn’t save settings to {}: {error}", file.path.display());
    }
}

/// Keep the original paths so upgrades and downgrades share settings.
/// `~/Library/Application Support/Neon` on macOS, else `neon` under
/// `$XDG_CONFIG_HOME` or `~/.config`.
pub(crate) fn config_dir() -> Option<PathBuf> {
    let home = crate::workspace::home_dir();
    let dir = if cfg!(target_os = "macos") {
        home?.join("Library/Application Support/Neon")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))?
            .join("neon")
    };
    Some(dir)
}

/// The JSON at `path`; defaults when the file is missing or unreadable, and
/// per field when one is missing or invalid.
pub(crate) fn read<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return T::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        eprintln!("Ignoring {}: {error}", path.display());
        T::default()
    })
}

/// Write through a temporary file, so a failed write never leaves a partial
/// file behind.
pub(crate) fn write(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json)?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/settings.json");
        let settings = Settings {
            appearance: Appearance::Dark,
            editor: PaneTypography {
                font: Some("Menlo".into()),
                size: Some(18),
            },
            preview: PaneTypography::default(),
            line_numbers: true,
            relative_line_numbers: true,
            readable_line_length: true,
            default_layout: LayoutMode::Preview,
            linting: false,
            lint_issues: true,
            lint_on_save: true,
            attachments_in_assets: false,
            vim_mode: true,
            absolute_line_numbers_in_insert: true,
        };
        write(&path, &settings).unwrap();
        assert_eq!(read::<Settings>(&path), settings);
    }

    #[test]
    fn missing_or_invalid_files_use_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(read::<Settings>(&path), Settings::default());
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read::<Settings>(&path), Settings::default());
        std::fs::write(&path, r#"{"preview": {"size": 20}}"#).unwrap();
        let settings: Settings = read(&path);
        assert_eq!(settings.preview.size, Some(20));
        // Files saved before the setting existed keep linting on, and put
        // attachments in `assets`.
        assert!(settings.linting);
        assert!(settings.attachments_in_assets);
        assert!(!settings.line_numbers);
        assert!(!settings.relative_line_numbers);
        assert!(!settings.readable_line_length);
        assert!(!settings.vim_mode);
        assert!(!settings.absolute_line_numbers_in_insert);
        assert_eq!(settings.default_layout, LayoutMode::Split);
        std::fs::write(&path, r#"{"default_layout": "editor"}"#).unwrap();
        let settings: Settings = read(&path);
        assert_eq!(settings.default_layout, LayoutMode::Editor);
    }

    #[test]
    fn unknown_choices_keep_the_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"appearance": "sepia", "default_layout": "zen", "line_numbers": true}"#,
        )
        .unwrap();
        let settings: Settings = read(&path);
        assert_eq!(settings.appearance, Appearance::default());
        assert_eq!(settings.default_layout, LayoutMode::default());
        assert!(settings.line_numbers);
    }
}
