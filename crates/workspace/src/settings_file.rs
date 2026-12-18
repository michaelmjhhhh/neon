use std::path::{Path, PathBuf};

use gpui_kit::{App, Context, Global, Subscription, Window};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::theme::{self, Appearance};
use crate::workspace::LayoutMode;

const LEGACY_MACOS_CONFIG_SUBDIR: &str = "Library/Application Support/Neon";
const LEGACY_XDG_CONFIG_DIR: &str = "neon";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    #[serde(deserialize_with = "deserialize_or_default")]
    pub(crate) appearance: Appearance,
    pub(crate) editor: PaneTypography,
    pub(crate) preview: PaneTypography,
    pub(crate) line_numbers: bool,
    pub(crate) relative_line_numbers: bool,
    pub(crate) readable_line_length: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub(crate) default_layout: LayoutMode,
    pub(crate) linting: bool,
    pub(crate) lint_issues: bool,
    pub(crate) lint_on_save: bool,
    pub(crate) attachments_in_assets: bool,
    pub(crate) vim_mode: bool,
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

fn deserialize_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PaneTypography {
    pub(crate) font: Option<String>,
    pub(crate) size: Option<u32>,
}

struct SettingsFile {
    path: PathBuf,
    settings: Settings,
}

impl Global for SettingsFile {}

pub fn load(cx: &mut App) {
    let Some(path) = config_dir().map(|dir| dir.join("settings.json")) else {
        return;
    };
    let settings: Settings = read(&path);
    theme::restore_appearance(settings.appearance, cx);
    cx.set_global(SettingsFile { path, settings });
}

pub(crate) fn lint_config_path(cx: &App) -> Option<PathBuf> {
    let file = cx.try_global::<SettingsFile>()?;
    Some(file.path.parent()?.join("lint.toml"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LintSettings {
    pub(crate) enabled: bool,
    pub(crate) issues: bool,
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

pub(crate) fn attachments_in_assets(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .map_or(Settings::default().attachments_in_assets, |file| {
            file.settings.attachments_in_assets
        })
}

pub(crate) fn vim_mode(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .is_some_and(|file| file.settings.vim_mode)
}

pub(crate) fn absolute_line_numbers_in_insert(cx: &App) -> bool {
    cx.try_global::<SettingsFile>()
        .is_some_and(|file| file.settings.absolute_line_numbers_in_insert)
}

pub(crate) fn saved(cx: &App) -> Settings {
    cx.try_global::<SettingsFile>()
        .map(|file| file.settings.clone())
        .unwrap_or_default()
}

pub(crate) fn observe<T: 'static>(
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global::<SettingsFile>(changed)
}

pub(crate) fn observe_in<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global_in::<SettingsFile>(window, changed)
}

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

pub(crate) fn config_dir() -> Option<PathBuf> {
    let home = crate::workspace::home_dir();
    let dir = if cfg!(target_os = "macos") {
        home?.join(LEGACY_MACOS_CONFIG_SUBDIR)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))?
            .join(LEGACY_XDG_CONFIG_DIR)
    };
    Some(dir)
}

pub(crate) fn read<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return T::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        eprintln!("Ignoring {}: {error}", path.display());
        T::default()
    })
}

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
