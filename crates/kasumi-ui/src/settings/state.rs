//! 設定 GUI のフォーム状態、プリセット、バリデーション、および `Config` 相互変換ロジック。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use kasumi_core::{expand_env_vars, Config, MonitorPolicy, ThemePreference};

use crate::settings::hotkey::validate_hotkey;

/// 左サイドバーの 5 カテゴリ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsCategory {
    General,
    Appearance,
    AppsSearch,
    Aliases,
    WebSearch,
}

impl SettingsCategory {
    pub const ALL: [SettingsCategory; 5] = [
        SettingsCategory::General,
        SettingsCategory::Appearance,
        SettingsCategory::AppsSearch,
        SettingsCategory::Aliases,
        SettingsCategory::WebSearch,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            SettingsCategory::General => "一般",
            SettingsCategory::Appearance => "外観・表示",
            SettingsCategory::AppsSearch => "アプリ・検索",
            SettingsCategory::Aliases => "エイリアス",
            SettingsCategory::WebSearch => "Web 検索",
        }
    }
}

/// UI 待機・省メモリモードのプリセット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPreset {
    Balanced,
    AlwaysResident,
    MinimalMemory,
}

impl MemoryPreset {
    pub const ALL: [MemoryPreset; 3] = [
        MemoryPreset::Balanced,
        MemoryPreset::AlwaysResident,
        MemoryPreset::MinimalMemory,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            MemoryPreset::Balanced => "バランス省メモリ (60秒圧縮 / 30分終了)",
            MemoryPreset::AlwaysResident => "常に高速常駐 (60秒圧縮 / 終了なし)",
            MemoryPreset::MinimalMemory => "最小メモリ (30秒圧縮 / 5分終了)",
        }
    }

    pub const fn trim_secs(self) -> u64 {
        match self {
            MemoryPreset::Balanced => 60,
            MemoryPreset::AlwaysResident => 60,
            MemoryPreset::MinimalMemory => 30,
        }
    }

    pub const fn idle_secs(self) -> u64 {
        match self {
            MemoryPreset::Balanced => 1800,
            MemoryPreset::AlwaysResident => 0,
            MemoryPreset::MinimalMemory => 300,
        }
    }
}

/// デフォルト Web 検索 URL プリセット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebUrlPreset {
    Google,
    DuckDuckGo,
    Bing,
}

impl WebUrlPreset {
    pub const ALL: [WebUrlPreset; 3] = [
        WebUrlPreset::Google,
        WebUrlPreset::DuckDuckGo,
        WebUrlPreset::Bing,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            WebUrlPreset::Google => "Google",
            WebUrlPreset::DuckDuckGo => "DuckDuckGo",
            WebUrlPreset::Bing => "Bing",
        }
    }

    pub const fn url(self) -> &'static str {
        match self {
            WebUrlPreset::Google => "https://www.google.com/search?q={query}",
            WebUrlPreset::DuckDuckGo => "https://duckduckgo.com/?q={query}",
            WebUrlPreset::Bing => "https://www.bing.com/search?q={query}",
        }
    }
}

/// ホットキーのクイックプリセット一覧。
pub const HOTKEY_PRESETS: [&str; 3] = ["Alt+Space", "Ctrl+Space", "Muhenkan"];

/// エイリアス・Web 検索エンジン用の 2 列テーブル行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValueRow {
    pub key: String,
    pub value: String,
}

impl KeyValueRow {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// 全 16 個の `Config` フィールドに対応する編集可能フォーム状態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsForm {
    pub hotkey: String,
    pub ui_trim_after_secs_input: String,
    pub ui_idle_timeout_secs_input: String,
    pub max_results: usize,
    pub autostart: bool,
    pub check_updates: bool,
    pub reset_ime_on_show: bool,
    pub web_fallback: bool,
    pub default_web_url: String,
    pub theme: ThemePreference,
    pub monitor_policy: MonitorPolicy,
    pub extra_scan_dirs: Vec<String>,
    pub excluded_apps: Vec<String>,
    pub pinned_apps: Vec<String>,
    pub aliases: Vec<KeyValueRow>,
    pub web_engines: Vec<KeyValueRow>,
}

impl SettingsForm {
    /// `kasumi_core::Config` から編集用フォーム状態を構築する。
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            hotkey: cfg.hotkey.clone(),
            ui_trim_after_secs_input: cfg.ui_trim_after_secs.to_string(),
            ui_idle_timeout_secs_input: cfg.ui_idle_timeout_secs.to_string(),
            max_results: cfg.max_results.clamp(1, 100),
            autostart: cfg.autostart,
            check_updates: cfg.check_updates,
            reset_ime_on_show: cfg.reset_ime_on_show,
            web_fallback: cfg.web_fallback,
            default_web_url: cfg.default_web_url.clone(),
            theme: cfg.theme,
            monitor_policy: cfg.monitor_policy,
            extra_scan_dirs: cfg
                .extra_scan_dirs
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            excluded_apps: cfg.excluded_apps.clone(),
            pinned_apps: cfg.pinned_apps.clone(),
            aliases: cfg
                .aliases
                .iter()
                .map(|(k, v)| KeyValueRow::new(k.clone(), v.clone()))
                .collect(),
            web_engines: cfg
                .web_engines
                .iter()
                .map(|(k, v)| KeyValueRow::new(k.clone(), v.clone()))
                .collect(),
        }
    }

    /// フォーム状態から `kasumi_core::Config` を構築して `sanitize()` を適用する。
    pub fn to_config(&self) -> Result<Config, String> {
        let report = self.validate();
        if report.has_blocking_errors() {
            return Err(report
                .first_blocking_error()
                .unwrap_or("入力内容にエラーがあります")
                .to_string());
        }

        let ui_trim_after_secs = parse_u64_field(&self.ui_trim_after_secs_input)?;
        let ui_idle_timeout_secs = parse_u64_field(&self.ui_idle_timeout_secs_input)?;

        let mut aliases = BTreeMap::new();
        for row in &self.aliases {
            let k = row.key.trim();
            let v = row.value.trim();
            if !k.is_empty() && !v.is_empty() {
                aliases.insert(k.to_string(), v.to_string());
            }
        }

        let mut web_engines = BTreeMap::new();
        for row in &self.web_engines {
            let k = row.key.trim().to_lowercase();
            let v = row.value.trim();
            if !k.is_empty() && !v.is_empty() {
                web_engines.insert(k, v.to_string());
            }
        }

        let mut cfg = Config {
            hotkey: self.hotkey.trim().to_string(),
            ui_trim_after_secs,
            ui_idle_timeout_secs,
            max_results: self.max_results.clamp(1, 100),
            autostart: self.autostart,
            check_updates: self.check_updates,
            reset_ime_on_show: self.reset_ime_on_show,
            web_fallback: self.web_fallback,
            default_web_url: self.default_web_url.trim().to_string(),
            theme: self.theme,
            monitor_policy: self.monitor_policy,
            extra_scan_dirs: self
                .extra_scan_dirs
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            excluded_apps: self
                .excluded_apps
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            pinned_apps: self
                .pinned_apps
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            aliases,
            web_engines,
        };
        cfg.sanitize();
        Ok(cfg)
    }

    /// 省メモリプリセットを適用する。
    pub fn apply_memory_preset(&mut self, preset: MemoryPreset) {
        self.ui_trim_after_secs_input = preset.trim_secs().to_string();
        self.ui_idle_timeout_secs_input = preset.idle_secs().to_string();
    }

    /// 現在値が指定の省メモリプリセットと一致しているかを返す。
    pub fn matches_memory_preset(&self, preset: MemoryPreset) -> bool {
        parse_u64_field(&self.ui_trim_after_secs_input).ok() == Some(preset.trim_secs())
            && parse_u64_field(&self.ui_idle_timeout_secs_input).ok() == Some(preset.idle_secs())
    }

    /// デフォルト Web 検索 URL プリセットを適用する。
    pub fn apply_web_url_preset(&mut self, preset: WebUrlPreset) {
        self.default_web_url = preset.url().to_string();
    }

    /// 追加スキャンフォルダを重複を避けて末尾に追加する。
    pub fn add_scan_dir(&mut self, dir: &str) -> bool {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .extra_scan_dirs
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        self.extra_scan_dirs.push(trimmed.to_string());
        true
    }

    /// 除外ルールを追加する。
    pub fn add_excluded_app(&mut self, rule: &str) -> bool {
        let trimmed = rule.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .excluded_apps
            .iter()
            .any(|existing| existing.trim() == trimmed)
        {
            return false;
        }
        self.excluded_apps.push(trimmed.to_string());
        true
    }

    /// ピン留めアプリを追加する。
    pub fn add_pinned_app(&mut self, app: &str) -> bool {
        let trimmed = app.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .pinned_apps
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        self.pinned_apps.push(trimmed.to_string());
        true
    }

    /// ピン留めアプリの指定行を 1 つ上へ移動する。
    pub fn move_pinned_up(&mut self, index: usize) {
        if index > 0 && index < self.pinned_apps.len() {
            self.pinned_apps.swap(index - 1, index);
        }
    }

    /// ピン留めアプリの指定行を 1 つ下へ移動する。
    pub fn move_pinned_down(&mut self, index: usize) {
        if index + 1 < self.pinned_apps.len() {
            self.pinned_apps.swap(index, index + 1);
        }
    }

    /// 全項目のリアルタイムバリデーション結果を計算する。
    pub fn validate(&self) -> ValidationReport {
        let hotkey_error = validate_hotkey(&self.hotkey).err();

        let ui_trim_error = parse_u64_field(&self.ui_trim_after_secs_input).err();
        let ui_idle_error = parse_u64_field(&self.ui_idle_timeout_secs_input).err();

        let trimmed_url = self.default_web_url.trim();
        let default_web_url_warning = if !trimmed_url.is_empty() && !trimmed_url.contains("{query}")
        {
            Some(
                "URL に `{query}` が含まれていません。検索語が埋め込まれないため、意図しない動作になる可能性があります。"
                    .to_string(),
            )
        } else {
            None
        };

        let alias_row_errors = validate_kv_rows(&self.aliases, false, "短縮名", "対象アプリ名");
        let web_engine_row_errors =
            validate_kv_rows(&self.web_engines, true, "プレフィックス", "URL テンプレート");

        ValidationReport {
            hotkey_error,
            ui_trim_error,
            ui_idle_error,
            default_web_url_warning,
            alias_row_errors,
            web_engine_row_errors,
        }
    }
}

/// フォーム全体のバリデーション結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    pub hotkey_error: Option<String>,
    pub ui_trim_error: Option<String>,
    pub ui_idle_error: Option<String>,
    pub default_web_url_warning: Option<String>,
    pub alias_row_errors: Vec<Option<String>>,
    pub web_engine_row_errors: Vec<Option<String>>,
}

impl ValidationReport {
    pub fn has_blocking_errors(&self) -> bool {
        self.hotkey_error.is_some()
            || self.ui_trim_error.is_some()
            || self.ui_idle_error.is_some()
            || self.alias_row_errors.iter().any(Option::is_some)
            || self.web_engine_row_errors.iter().any(Option::is_some)
    }

    pub fn first_blocking_error(&self) -> Option<&str> {
        if let Some(ref e) = self.hotkey_error {
            return Some(e);
        }
        if let Some(ref e) = self.ui_trim_error {
            return Some(e);
        }
        if let Some(ref e) = self.ui_idle_error {
            return Some(e);
        }
        for err in &self.alias_row_errors {
            if let Some(ref e) = err {
                return Some(e);
            }
        }
        for err in &self.web_engine_row_errors {
            if let Some(ref e) = err {
                return Some(e);
            }
        }
        None
    }
}

/// 下部アクションバー等に表示するステータス通知。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusNotice {
    None,
    Info(String),
    Success(String),
    Warning(String),
    Error(String),
}

/// 追加スキャン対象ディレクトリの存在確認（`%VAR%` や `~` を展開して判定）。
pub fn scan_dir_exists(raw_path: &str) -> bool {
    let expanded = expand_env_vars(raw_path);
    if expanded.is_empty() {
        return false;
    }
    PathBuf::from(expanded).is_dir()
}

/// Web エンジン URL テンプレートが「検索」か「固定リンク」かを判定する。
pub fn is_web_engine_search_template(url: &str) -> bool {
    url.contains("{query}")
}

fn parse_u64_field(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("0 以上の整数を入力してください".to_string());
    }
    trimmed
        .parse::<u64>()
        .map_err(|_| "0 以上の整数を入力してください".to_string())
}

fn validate_kv_rows(
    rows: &[KeyValueRow],
    case_insensitive_key: bool,
    key_label: &str,
    val_label: &str,
) -> Vec<Option<String>> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let k = row.key.trim();
        if !k.is_empty() {
            let norm = if case_insensitive_key {
                k.to_lowercase()
            } else {
                k.to_string()
            };
            *counts.entry(norm).or_insert(0) += 1;
        }
    }

    rows.iter()
        .map(|row| {
            let k = row.key.trim();
            let v = row.value.trim();
            if k.is_empty() && v.is_empty() {
                return Some(format!("{key_label}と{val_label}を入力するか行を削除してください"));
            }
            if k.is_empty() {
                return Some(format!("{key_label}が空です"));
            }
            if v.is_empty() {
                return Some(format!("{val_label}が空です"));
            }
            let norm = if case_insensitive_key {
                k.to_lowercase()
            } else {
                k.to_string()
            };
            if counts.get(&norm).copied().unwrap_or(0) > 1 {
                return Some(format!("{key_label} `{k}` が重複しています"));
            }
            None
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_all_sixteen_config_fields() {
        let mut original = Config {
            hotkey: "Ctrl+Shift+K".to_string(),
            ui_trim_after_secs: 45,
            ui_idle_timeout_secs: 600,
            max_results: 24,
            autostart: true,
            check_updates: false,
            reset_ime_on_show: false,
            web_fallback: false,
            default_web_url: "https://duckduckgo.com/?q={query}".to_string(),
            theme: ThemePreference::System,
            monitor_policy: MonitorPolicy::ActiveWindow,
            extra_scan_dirs: vec![PathBuf::from("/opt/tools"), PathBuf::from("~/bin")],
            excluded_apps: vec!["OneDrive*".to_string(), "Edge".to_string()],
            pinned_apps: vec!["Terminal".to_string(), "Firefox".to_string()],
            aliases: BTreeMap::from([("wt".to_string(), "Windows Terminal".to_string())]),
            web_engines: BTreeMap::from([
                (
                    "cr".to_string(),
                    "https://crates.io/search?q={query}".to_string(),
                ),
                ("disp".to_string(), "ms-settings:display".to_string()),
            ]),
        };
        original.sanitize();

        let form = SettingsForm::from_config(&original);
        assert!(!form.validate().has_blocking_errors());

        let converted = form.to_config().expect("valid form converts to Config");
        assert_eq!(converted, original);
    }

    #[test]
    fn memory_and_web_presets_apply_and_match() {
        let mut form = SettingsForm::from_config(&Config::default());
        assert!(form.matches_memory_preset(MemoryPreset::Balanced));
        assert!(!form.matches_memory_preset(MemoryPreset::AlwaysResident));

        form.apply_memory_preset(MemoryPreset::AlwaysResident);
        assert!(form.matches_memory_preset(MemoryPreset::AlwaysResident));
        assert_eq!(form.ui_trim_after_secs_input, "60");
        assert_eq!(form.ui_idle_timeout_secs_input, "0");

        form.apply_memory_preset(MemoryPreset::MinimalMemory);
        assert!(form.matches_memory_preset(MemoryPreset::MinimalMemory));
        assert_eq!(form.ui_trim_after_secs_input, "30");
        assert_eq!(form.ui_idle_timeout_secs_input, "300");

        form.apply_web_url_preset(WebUrlPreset::Bing);
        assert_eq!(form.default_web_url, "https://www.bing.com/search?q={query}");
    }

    #[test]
    fn detects_validation_errors_and_warnings() {
        let mut form = SettingsForm::from_config(&Config::default());
        form.hotkey = "Ctrl+".to_string();
        form.ui_trim_after_secs_input = "-5".to_string();
        form.ui_idle_timeout_secs_input = "abc".to_string();
        form.default_web_url = "https://example.com/search".to_string();
        form.aliases = vec![
            KeyValueRow::new("wt", "Windows Terminal"),
            KeyValueRow::new("wt", "Other Terminal"),
            KeyValueRow::new("empty_val", ""),
        ];
        form.web_engines = vec![
            KeyValueRow::new("GH", "https://github.com/search?q={query}"),
            KeyValueRow::new("gh", "https://gist.github.com/search?q={query}"),
            KeyValueRow::new("", "https://example.com"),
        ];

        let report = form.validate();
        assert!(report.has_blocking_errors());
        assert!(report.hotkey_error.is_some());
        assert!(report.ui_trim_error.is_some());
        assert!(report.ui_idle_error.is_some());
        assert!(report.default_web_url_warning.is_some());

        assert!(report.alias_row_errors[0].is_some());
        assert!(report.alias_row_errors[1].is_some());
        assert!(report.alias_row_errors[2].is_some());

        assert!(report.web_engine_row_errors[0].is_some());
        assert!(report.web_engine_row_errors[1].is_some());
        assert!(report.web_engine_row_errors[2].is_some());

        assert!(form.to_config().is_err());
    }

    #[test]
    fn reorders_pinned_apps_and_classifies_web_engines() {
        let mut form = SettingsForm::from_config(&Config::default());
        assert!(form.add_pinned_app("Alpha"));
        assert!(form.add_pinned_app("Beta"));
        assert!(form.add_pinned_app("Gamma"));
        assert!(!form.add_pinned_app("beta")); // 重複は無視

        form.move_pinned_up(2);
        assert_eq!(form.pinned_apps, vec!["Alpha", "Gamma", "Beta"]);
        form.move_pinned_down(0);
        assert_eq!(form.pinned_apps, vec!["Gamma", "Alpha", "Beta"]);

        assert!(is_web_engine_search_template(
            "https://crates.io/search?q={query}"
        ));
        assert!(!is_web_engine_search_template("ms-settings:display"));
    }
}
