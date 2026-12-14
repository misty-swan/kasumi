use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, Table, Value};

use crate::error::CoreError;
use crate::model::{MonitorPolicy, ThemePreference};

/// Default global hotkey used when unset or blank.
pub const DEFAULT_HOTKEY: &str = "Alt+Space";
/// Default delay in seconds after hiding before trimming UI memory (`0` disables trimming).
pub const DEFAULT_UI_TRIM_AFTER_SECS: u64 = 60;
/// Default hidden UI idle timeout in seconds (`1800` = 30 minutes, `0` keeps UI resident).
pub const DEFAULT_UI_IDLE_TIMEOUT_SECS: u64 = 1800;
/// Default number of search results displayed.
pub const DEFAULT_MAX_RESULTS: usize = 10;
/// Upper bound for `max_results` to keep UI layout and rendering bounded.
pub const MAX_ALLOWED_RESULTS: usize = 100;
/// Default fallback web search URL template (`{query}` is replaced with encoded query).
pub const DEFAULT_WEB_SEARCH_URL: &str = "https://www.google.com/search?q={query}";

fn default_true() -> bool {
    true
}

fn default_ui_trim_after_secs() -> u64 {
    DEFAULT_UI_TRIM_AFTER_SECS
}

fn default_web_search_url() -> String {
    DEFAULT_WEB_SEARCH_URL.to_string()
}

/// User configuration loaded from `config.toml`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    #[serde(default = "default_ui_trim_after_secs")]
    pub ui_trim_after_secs: u64,
    pub ui_idle_timeout_secs: u64,
    pub extra_scan_dirs: Vec<PathBuf>,
    pub excluded_apps: Vec<String>,
    pub pinned_apps: Vec<String>,
    pub aliases: BTreeMap<String, String>,
    pub web_engines: BTreeMap<String, String>,
    #[serde(default = "default_web_search_url")]
    pub default_web_url: String,
    pub theme: ThemePreference,
    pub max_results: usize,
    pub autostart: bool,
    #[serde(default = "default_true")]
    pub check_updates: bool,
    pub reset_ime_on_show: bool,
    pub web_fallback: bool,
    pub monitor_policy: MonitorPolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: DEFAULT_HOTKEY.to_string(),
            ui_trim_after_secs: DEFAULT_UI_TRIM_AFTER_SECS,
            ui_idle_timeout_secs: DEFAULT_UI_IDLE_TIMEOUT_SECS,
            extra_scan_dirs: Vec::new(),
            excluded_apps: Vec::new(),
            pinned_apps: Vec::new(),
            aliases: BTreeMap::new(),
            web_engines: BTreeMap::new(),
            default_web_url: DEFAULT_WEB_SEARCH_URL.to_string(),
            theme: ThemePreference::Dark,
            max_results: DEFAULT_MAX_RESULTS,
            autostart: false,
            check_updates: true,
            reset_ime_on_show: true,
            web_fallback: true,
            monitor_policy: MonitorPolicy::Cursor,
        }
    }
}

impl Config {
    /// Normalizes and clamps user-edited config values to safe operational bounds.
    pub fn sanitize(&mut self) {
        let trimmed_hotkey = self.hotkey.trim();
        if trimmed_hotkey.is_empty() {
            self.hotkey = DEFAULT_HOTKEY.to_string();
        } else if trimmed_hotkey.len() != self.hotkey.len() {
            self.hotkey = trimmed_hotkey.to_string();
        }

        if self.max_results == 0 {
            self.max_results = DEFAULT_MAX_RESULTS;
        } else if self.max_results > MAX_ALLOWED_RESULTS {
            self.max_results = MAX_ALLOWED_RESULTS;
        }

        let trimmed_web_url = self.default_web_url.trim();
        if trimmed_web_url.is_empty() {
            self.default_web_url = DEFAULT_WEB_SEARCH_URL.to_string();
        } else if trimmed_web_url.len() != self.default_web_url.len() {
            self.default_web_url = trimmed_web_url.to_string();
        }

        self.excluded_apps = self
            .excluded_apps
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        self.extra_scan_dirs
            .retain(|p| !p.as_os_str().is_empty());

        self.pinned_apps = self
            .pinned_apps
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        self.aliases = std::mem::take(&mut self.aliases)
            .into_iter()
            .filter_map(|(k, v)| {
                let kt = k.trim();
                let vt = v.trim();
                if kt.is_empty() || vt.is_empty() {
                    None
                } else {
                    Some((kt.to_string(), vt.to_string()))
                }
            })
            .collect();

        self.web_engines = std::mem::take(&mut self.web_engines)
            .into_iter()
            .filter_map(|(k, v)| {
                let kt = k.trim().to_lowercase();
                let vt = v.trim();
                if kt.is_empty() || vt.is_empty() {
                    None
                } else {
                    Some((kt, vt.to_string()))
                }
            })
            .collect();
    }

    /// Returns `extra_scan_dirs` with `%VAR%` and leading `~` expanded against process env.
    pub fn expanded_extra_scan_dirs(&self) -> Vec<PathBuf> {
        self.extra_scan_dirs
            .iter()
            .filter_map(|p| {
                let raw = p.to_string_lossy();
                let expanded = expand_env_vars(raw.trim());
                if expanded.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(expanded))
                }
            })
            .collect()
    }
}

/// Expands Windows `%VAR%` environment placeholders and leading `~/` or `~\` home paths.
pub fn expand_env_vars(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let after_tilde = if trimmed == "~" {
        if let Some(home) = dirs::home_dir() {
            home.to_string_lossy().into_owned()
        } else {
            trimmed.to_string()
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = dirs::home_dir() {
            home.join(rest).to_string_lossy().into_owned()
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    };

    if !after_tilde.contains('%') {
        return after_tilde;
    }

    let mut out = String::with_capacity(after_tilde.len() + 16);
    let mut rest = after_tilde.as_str();
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 1..];
        if let Some(end) = after_open.find('%') {
            let var_name = &after_open[..end];
            if !var_name.is_empty()
                && var_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '(' | ')'))
            {
                if let Some(val) = lookup_env_case_insensitive(var_name) {
                    out.push_str(&val);
                    rest = &after_open[end + 1..];
                    continue;
                }
            }
            out.push('%');
            rest = after_open;
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn lookup_env_case_insensitive(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name) {
        return Some(val);
    }
    for (k, v) in std::env::vars_os() {
        if k.to_str().is_some_and(|ks| ks.eq_ignore_ascii_case(name)) {
            return v.into_string().ok();
        }
    }
    None
}

/// Returns the configuration directory (`<config_dir>/kasumi`).
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kasumi")
}

/// Returns the default configuration file path (`<config_dir>/kasumi/config.toml`).
pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Returns the local data directory (`<data_local_dir>/kasumi`).
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kasumi")
}

/// Returns the SQLite database file path (`<data_local_dir>/kasumi/kasumi.db`).
pub fn db_path() -> PathBuf {
    data_dir().join("kasumi.db")
}

/// Returns the icon cache directory (`<data_local_dir>/kasumi/icons`).
pub fn icons_dir() -> PathBuf {
    data_dir().join("icons")
}

/// Returns the private temporary self-update directory (`<data_local_dir>/kasumi/updates`).
pub fn updates_dir() -> PathBuf {
    data_dir().join("updates")
}

/// Loads `Config` from `path` (or the default `config_path()` if `None`).
pub fn load_config(path: Option<&Path>) -> Result<Config, CoreError> {
    let resolved;
    let target = match path {
        Some(p) => p,
        None => {
            resolved = config_path();
            &resolved
        }
    };

    match fs::read_to_string(target) {
        Ok(content) => {
            let mut cfg: Config = toml::from_str(&content)?;
            cfg.sanitize();
            Ok(cfg)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Config::default()),
        Err(err) => Err(CoreError::Io(err)),
    }
}

/// Loads `Config` leniently, falling back to [`Config::default()`] with a Japanese warning.
pub fn load_config_lenient(path: Option<&Path>) -> (Config, Option<String>) {
    match load_config(path) {
        Ok(cfg) => (cfg, None),
        Err(CoreError::TomlDe(err)) => (
            Config::default(),
            Some(format!(
                "設定ファイル (config.toml) の構文エラーのため既定値で起動しました: {err}"
            )),
        ),
        Err(err) => (
            Config::default(),
            Some(format!(
                "設定ファイルの読み込みに失敗したため既定値で起動しました: {err}"
            )),
        ),
    }
}

/// Renders a human-friendly, commented default `config.toml` template.
pub fn render_default_config_template(initial_autostart: bool) -> String {
    format!(
        r#"# Kasumi 設定ファイル (config.toml)

# グローバルホットキー (例: "Alt+Space", "Ctrl+Space", "Muhenkan")
hotkey = "Alt+Space"
# 非表示後に UI プロセスのメモリをトリミングするまでの秒数 (0 でトリミング無効)
ui_trim_after_secs = 60
# 非表示状態での UI アイドルタイムアウト秒数 (既定 1800 = 30分、0 で常時常駐)
ui_idle_timeout_secs = 1800
# 検索結果の最大表示件数 (1〜100)
max_results = 10
# Windows ログオン時に自動起動するかどうか
autostart = {initial_autostart}
# 起動時に新しいバージョンを自動確認するかどうか
check_updates = true
# 表示時に IME を半角英数へリセットするかどうか
reset_ime_on_show = true
# 一致がない場合に Web 検索候補を表示するかどうか
web_fallback = true
# フォールバック時の Web 検索 URL テンプレート ('{{query}}' が検索語に置換されます)
default_web_url = "https://www.google.com/search?q={{query}}"
# 外観テーマ ("dark" | "light" | "system")
theme = "dark"
# マルチモニター表示位置 ("cursor" | "active_window" | "primary")
monitor_policy = "cursor"
# 追加スキャン対象フォルダ (例: ['C:\Tools', '%USERPROFILE%\scoop\shims'])
extra_scan_dirs = []
# 除外ルール ('*' ワイルドカード・部分一致)
excluded_apps = []
# 空クエリ時に最上段へ固定表示するアプリ一覧
pinned_apps = []

# 短縮エイリアス (例: wt = "Windows Terminal")
[aliases]

# カスタム Web 検索・クイックリンク ('{{query}}' ありで検索、なしで固定 URL/URI 起動)
# 例: cr = "https://crates.io/search?q={{query}}"
# 例: display = "ms-settings:display"
[web_engines]
"#
    )
}

fn theme_to_str(theme: ThemePreference) -> &'static str {
    match theme {
        ThemePreference::Dark => "dark",
        ThemePreference::Light => "light",
        ThemePreference::System => "system",
    }
}

fn monitor_policy_to_str(policy: MonitorPolicy) -> &'static str {
    match policy {
        MonitorPolicy::Cursor => "cursor",
        MonitorPolicy::ActiveWindow => "active_window",
        MonitorPolicy::Primary => "primary",
    }
}

fn set_value_preserving_decor(doc: &mut DocumentMut, key: &str, mut new_val: Value) {
    if let Some(Item::Value(existing)) = doc.get_mut(key) {
        *new_val.decor_mut() = existing.decor().clone();
        *existing = new_val;
    } else {
        doc[key] = Item::Value(new_val);
    }
}

fn string_array_value<I, S>(items: I) -> Value
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut arr = Array::new();
    for item in items {
        arr.push(item.as_ref());
    }
    Value::Array(arr)
}

fn update_string_map_table(
    doc: &mut DocumentMut,
    table_name: &str,
    entries: &BTreeMap<String, String>,
) {
    if !matches!(doc.get(table_name), Some(Item::Table(_))) {
        let mut table = Table::new();
        table.set_implicit(false);
        doc[table_name] = Item::Table(table);
    }

    if let Some(Item::Table(table)) = doc.get_mut(table_name) {
        table.set_implicit(false);
        let stale_keys: Vec<String> = table
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| !entries.contains_key(k))
            .collect();
        for key in stale_keys {
            table.remove(&key);
        }

        for (key, value) in entries {
            let mut new_val = Value::from(value.as_str());
            if let Some(Item::Value(existing)) = table.get_mut(key) {
                *new_val.decor_mut() = existing.decor().clone();
                *existing = new_val;
            } else {
                table.insert(key, Item::Value(new_val));
            }
        }
    }
}

/// Renders an updated `config.toml` string with all fields from `config` applied while
/// preserving existing comments, blank lines, and formatting where possible.
pub fn render_updated_config_toml(
    existing_toml: Option<&str>,
    config: &Config,
) -> Result<String, CoreError> {
    let mut doc = match existing_toml.and_then(|raw| raw.parse::<DocumentMut>().ok()) {
        Some(parsed) => parsed,
        None => render_default_config_template(config.autostart)
            .parse::<DocumentMut>()
            .map_err(|err| CoreError::Other(format!("default config template parse error: {err}")))?,
    };

    set_value_preserving_decor(&mut doc, "hotkey", Value::from(config.hotkey.as_str()));
    set_value_preserving_decor(
        &mut doc,
        "ui_trim_after_secs",
        Value::from(i64::try_from(config.ui_trim_after_secs).unwrap_or(i64::MAX)),
    );
    set_value_preserving_decor(
        &mut doc,
        "ui_idle_timeout_secs",
        Value::from(i64::try_from(config.ui_idle_timeout_secs).unwrap_or(i64::MAX)),
    );
    set_value_preserving_decor(
        &mut doc,
        "max_results",
        Value::from(i64::try_from(config.max_results).unwrap_or(i64::MAX)),
    );
    set_value_preserving_decor(&mut doc, "autostart", Value::from(config.autostart));
    set_value_preserving_decor(&mut doc, "check_updates", Value::from(config.check_updates));
    set_value_preserving_decor(
        &mut doc,
        "reset_ime_on_show",
        Value::from(config.reset_ime_on_show),
    );
    set_value_preserving_decor(&mut doc, "web_fallback", Value::from(config.web_fallback));
    set_value_preserving_decor(
        &mut doc,
        "default_web_url",
        Value::from(config.default_web_url.as_str()),
    );
    set_value_preserving_decor(&mut doc, "theme", Value::from(theme_to_str(config.theme)));
    set_value_preserving_decor(
        &mut doc,
        "monitor_policy",
        Value::from(monitor_policy_to_str(config.monitor_policy)),
    );

    let extra_dirs: Vec<String> = config
        .extra_scan_dirs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    set_value_preserving_decor(
        &mut doc,
        "extra_scan_dirs",
        string_array_value(extra_dirs),
    );
    set_value_preserving_decor(
        &mut doc,
        "excluded_apps",
        string_array_value(&config.excluded_apps),
    );
    set_value_preserving_decor(
        &mut doc,
        "pinned_apps",
        string_array_value(&config.pinned_apps),
    );

    update_string_map_table(&mut doc, "aliases", &config.aliases);
    update_string_map_table(&mut doc, "web_engines", &config.web_engines);

    Ok(doc.to_string())
}

static CONFIG_SAVE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `true` if `raw` is syntactically valid TOML for comment-preserving updates.
pub fn is_valid_toml_document(raw: &str) -> bool {
    raw.parse::<DocumentMut>().is_ok()
}

/// Saves `config` to `path` while preserving existing comments and formatting.
///
/// If an existing file at `path` contains invalid TOML syntax, its raw contents are backed up
/// to `<path>.bak` before regenerating from the default template. Writes atomically via a
/// sibling temporary file with `sync_all` followed by rename.
pub fn save_config_preserving_comments(path: &Path, config: &Config) -> Result<(), CoreError> {
    let existing_raw = match fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(CoreError::Io(err)),
    };

    if let Some(ref raw) = existing_raw {
        if !is_valid_toml_document(raw) {
            let mut bak_os = path.as_os_str().to_os_string();
            bak_os.push(".bak");
            let bak_path = PathBuf::from(bak_os);
            fs::write(&bak_path, raw.as_bytes())?;
        }
    }

    let rendered = render_updated_config_toml(existing_raw.as_deref(), config)?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let seq = CONFIG_SAVE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(rendered.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }

    Ok(())
}

/// Writes a commented default `config.toml` if missing; returns `Ok(true)` if created.
pub fn save_default_config_if_missing_with_autostart(
    path: &Path,
    initial_autostart: bool,
) -> Result<bool, CoreError> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let content = render_default_config_template(initial_autostart);
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(content.as_bytes())?;
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(CoreError::Io(err)),
    }
}

/// Writes a default `config.toml` to `path` if the file does not already exist.
pub fn save_default_config_if_missing(path: &Path) -> Result<(), CoreError> {
    save_default_config_if_missing_with_autostart(path, false).map(|_| ())
}

/// Checks whether `name` or `path` matches any exclusion rule.
pub fn matches_exclusion_rule(name: &str, path: Option<&Path>, rules: &[String]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let name_lower = name.to_lowercase();
    let path_norm_lower = path
        .map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase())
        .unwrap_or_default();
    let path_base_lower = path_norm_lower
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");

    for raw in rules {
        let rule = raw.trim();
        if rule.is_empty() {
            continue;
        }
        let rule_lower = rule.to_lowercase();
        if rule_lower.contains('*') {
            if wildcard_match(&rule_lower, &name_lower) {
                return true;
            }
            if !path_norm_lower.is_empty() {
                let rule_path = if rule_lower.contains('\\') {
                    std::borrow::Cow::Owned(rule_lower.replace('\\', "/"))
                } else {
                    std::borrow::Cow::Borrowed(rule_lower.as_str())
                };
                if wildcard_match(&rule_path, &path_norm_lower)
                    || (!path_base_lower.is_empty() && wildcard_match(&rule_path, path_base_lower))
                {
                    return true;
                }
            }
        } else if name_lower.contains(&rule_lower) {
            return true;
        } else if !path_norm_lower.is_empty() {
            let rule_path = if rule_lower.contains('\\') {
                std::borrow::Cow::Owned(rule_lower.replace('\\', "/"))
            } else {
                std::borrow::Cow::Borrowed(rule_lower.as_str())
            };
            if path_norm_lower.contains(rule_path.as_ref()) {
                return true;
            }
        }
    }
    false
}

/// Zero-allocation wildcard glob matcher supporting `*` across UTF-8 strings.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let mut p_idx = 0usize;
    let mut t_idx = 0usize;
    let mut star_p_idx: Option<usize> = None;
    let mut match_t_idx = 0usize;

    while t_idx < text.len() {
        let p_ch = pattern[p_idx..].chars().next();
        let t_ch = text[t_idx..].chars().next().unwrap();

        if p_ch == Some('*') {
            star_p_idx = Some(p_idx);
            p_idx += 1;
            match_t_idx = t_idx;
        } else if p_ch == Some(t_ch) {
            p_idx += t_ch.len_utf8();
            t_idx += t_ch.len_utf8();
        } else if let Some(sp) = star_p_idx {
            p_idx = sp + 1;
            let skip_ch = text[match_t_idx..].chars().next().unwrap();
            match_t_idx += skip_ch.len_utf8();
            t_idx = match_t_idx;
        } else {
            return false;
        }
    }

    while pattern[p_idx..].starts_with('*') {
        p_idx += 1;
    }
    p_idx == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_values_match_spec() {
        let cfg = Config::default();
        assert_eq!(cfg.hotkey, "Alt+Space");
        assert_eq!(cfg.ui_trim_after_secs, 60);
        assert_eq!(cfg.ui_idle_timeout_secs, 1800);
        assert!(cfg.extra_scan_dirs.is_empty());
        assert!(cfg.excluded_apps.is_empty());
        assert_eq!(cfg.max_results, 10);
        assert!(!cfg.autostart);
        assert!(cfg.check_updates);
        assert_eq!(cfg.theme, ThemePreference::Dark);
        assert_eq!(cfg.default_web_url, DEFAULT_WEB_SEARCH_URL);
        assert!(cfg.web_engines.is_empty());

        let rendered = render_default_config_template(false);
        assert!(rendered.contains("ui_trim_after_secs = 60"));
        assert!(rendered.contains("ui_idle_timeout_secs = 1800"));
        assert!(rendered.contains("check_updates = true"));
        assert!(rendered.contains("[web_engines]"));
    }

    #[test]
    fn env_var_expansion_and_web_engines_sanitize() {
        std::env::set_var("KASUMI_TEST_DIR_ENV", "/opt/kasumi_apps");
        assert_eq!(
            expand_env_vars("%KASUMI_TEST_DIR_ENV%/bin"),
            "/opt/kasumi_apps/bin"
        );
        assert_eq!(
            expand_env_vars("%kasumi_test_dir_env%/bin"),
            "/opt/kasumi_apps/bin"
        );
        assert_eq!(expand_env_vars("%UNSET_KASUMI_XYZ%/a"), "%UNSET_KASUMI_XYZ%/a");

        let mut cfg: Config = toml::from_str(
            r#"
            theme = "system"
            extra_scan_dirs = ["%KASUMI_TEST_DIR_ENV%/tools"]
            [web_engines]
            " CR " = " https://crates.io/search?q={query} "
            "#,
        )
        .unwrap();
        cfg.sanitize();
        assert_eq!(cfg.theme, ThemePreference::System);
        assert_eq!(
            cfg.web_engines.get("cr").map(String::as_str),
            Some("https://crates.io/search?q={query}")
        );
        assert_eq!(
            cfg.expanded_extra_scan_dirs(),
            vec![PathBuf::from("/opt/kasumi_apps/tools")]
        );
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let cfg: Config = toml::from_str(r#"hotkey = "Ctrl+Space""#).unwrap();
        assert_eq!(cfg.hotkey, "Ctrl+Space");
        assert_eq!(cfg.ui_trim_after_secs, 60);
        assert_eq!(cfg.ui_idle_timeout_secs, 1800);
        assert_eq!(cfg.max_results, 10);
        assert!(!cfg.autostart);
        assert!(cfg.check_updates);
        assert!(cfg.reset_ime_on_show);
        assert!(cfg.web_fallback);
        assert_eq!(cfg.monitor_policy, MonitorPolicy::Cursor);
        assert!(cfg.pinned_apps.is_empty());
        assert!(cfg.aliases.is_empty());

        let disabled: Config =
            toml::from_str("check_updates = false\nui_trim_after_secs = 0\nui_idle_timeout_secs = 0")
                .unwrap();
        assert!(!disabled.check_updates);
        assert_eq!(disabled.ui_trim_after_secs, 0);
        assert_eq!(disabled.ui_idle_timeout_secs, 0);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("kasumi-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        let loaded = load_config(Some(&path)).unwrap();
        assert_eq!(loaded, Config::default());

        save_default_config_if_missing(&path).unwrap();
        assert!(path.exists());
        save_default_config_if_missing(&path).unwrap();

        let reloaded = load_config(Some(&path)).unwrap();
        assert_eq!(reloaded, Config::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_clamps_and_falls_back_invalid_values() {
        let mut cfg = Config {
            hotkey: "   ".to_string(),
            ui_idle_timeout_secs: 60,
            extra_scan_dirs: vec![PathBuf::from(""), PathBuf::from("/apps")],
            excluded_apps: vec![" ".to_string(), " Notepad ".to_string(), "".to_string()],
            pinned_apps: vec![" ".to_string(), " Code ".to_string()],
            aliases: BTreeMap::from([
                (" wt ".to_string(), " Terminal ".to_string()),
                ("".to_string(), "Bad".to_string()),
            ]),
            default_web_url: "   ".to_string(),
            max_results: 0,
            autostart: false,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.pinned_apps, vec!["Code".to_string()]);
        assert_eq!(cfg.aliases.get("wt").map(String::as_str), Some("Terminal"));
        assert_eq!(cfg.aliases.len(), 1);
        assert_eq!(cfg.hotkey, DEFAULT_HOTKEY);
        assert_eq!(cfg.default_web_url, DEFAULT_WEB_SEARCH_URL);
        assert_eq!(cfg.max_results, DEFAULT_MAX_RESULTS);
        assert_eq!(cfg.extra_scan_dirs, vec![PathBuf::from("/apps")]);
        assert_eq!(cfg.excluded_apps, vec!["Notepad".to_string()]);

        cfg.hotkey = "  Ctrl+Space  ".to_string();
        cfg.max_results = 500;
        cfg.sanitize();
        assert_eq!(cfg.hotkey, "Ctrl+Space");
        assert_eq!(cfg.max_results, MAX_ALLOWED_RESULTS);
    }

    #[test]
    fn exclusion_rules_and_lenient_loader() {
        let rules = vec!["uninstall".to_string(), "unins*.exe".to_string()];
        assert!(matches_exclusion_rule("App Uninstaller", None, &rules));
        assert!(matches_exclusion_rule(
            "Helper",
            Some(Path::new(r"C:\Program Files\Foo\unins000.exe")),
            &rules
        ));
        assert!(!matches_exclusion_rule("Visual Studio Code", None, &rules));

        let dir = std::env::temp_dir().join(format!("kasumi-lenient-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p = dir.join("config.toml");
        assert!(save_default_config_if_missing_with_autostart(&p, true).unwrap());
        assert!(!save_default_config_if_missing_with_autostart(&p, false).unwrap());
        let (cfg, warn) = load_config_lenient(Some(&p));
        assert!(warn.is_none() && cfg.autostart);

        fs::write(&p, "hotkey = [invalid toml").unwrap();
        let (fallback, warn2) = load_config_lenient(Some(&p));
        assert_eq!(fallback, Config::default());
        assert!(warn2.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_updated_config_toml_preserves_comments_and_updates_all_fields() {
        let existing = r#"# ユーザー独自ヘッダコメント
hotkey = "Alt+Space" # インラインコメント

# 待機設定
ui_idle_timeout_secs = 300
theme = "dark"

# エイリアス定義
[aliases]
old_alias = "Old App"
wt = "Old Terminal" # 既存エイリアスコメント

[web_engines]
stale = "https://stale.example/{query}"
"#;

        let updated_cfg = Config {
            hotkey: "Ctrl+Space".to_string(),
            ui_trim_after_secs: 45,
            ui_idle_timeout_secs: 0,
            extra_scan_dirs: vec![PathBuf::from(r"C:\Tools"), PathBuf::from("/opt/bin")],
            excluded_apps: vec!["uninstall".to_string(), "unins*.exe".to_string()],
            pinned_apps: vec!["Windows Terminal".to_string()],
            aliases: BTreeMap::from([
                ("wt".to_string(), "Windows Terminal".to_string()),
                ("ed".to_string(), "Visual Studio Code".to_string()),
            ]),
            web_engines: BTreeMap::from([(
                "cr".to_string(),
                "https://crates.io/search?q={query}".to_string(),
            )]),
            default_web_url: "https://duckduckgo.com/?q={query}".to_string(),
            theme: ThemePreference::Light,
            max_results: 20,
            autostart: true,
            check_updates: false,
            reset_ime_on_show: false,
            web_fallback: false,
            monitor_policy: MonitorPolicy::Primary,
        };

        let rendered = render_updated_config_toml(Some(existing), &updated_cfg).unwrap();

        // 既存コメント・空行が保持されていること
        assert!(rendered.contains("# ユーザー独自ヘッダコメント"));
        assert!(rendered.contains("# インラインコメント"));
        assert!(rendered.contains("# 待機設定"));
        assert!(rendered.contains("# エイリアス定義"));
        assert!(rendered.contains("# 既存エイリアスコメント"));
        // 削除された古いキーが掃除されていること
        assert!(!rendered.contains("old_alias"));
        assert!(!rendered.contains("stale"));

        // 再パースして全フィールドが完全一致すること
        let reparsed: Config = toml::from_str(&rendered).unwrap();
        assert_eq!(reparsed, updated_cfg);

        // aliases / web_engines を空にした場合に既存キーが掃除されること
        let mut cleared_cfg = updated_cfg.clone();
        cleared_cfg.aliases.clear();
        cleared_cfg.web_engines.clear();
        let cleared_toml = render_updated_config_toml(Some(&rendered), &cleared_cfg).unwrap();
        let reparsed_cleared: Config = toml::from_str(&cleared_toml).unwrap();
        assert_eq!(reparsed_cleared, cleared_cfg);
        assert!(reparsed_cleared.aliases.is_empty());
        assert!(reparsed_cleared.web_engines.is_empty());
    }

    #[test]
    fn render_updated_config_toml_regenerates_on_none_or_syntax_error() {
        let cfg = Config {
            hotkey: "Muhenkan".to_string(),
            ui_trim_after_secs: 0,
            ui_idle_timeout_secs: 900,
            autostart: true,
            theme: ThemePreference::System,
            monitor_policy: MonitorPolicy::ActiveWindow,
            ..Config::default()
        };

        for input in [None, Some("hotkey = [broken toml")] {
            let rendered = render_updated_config_toml(input, &cfg).unwrap();
            assert!(rendered.contains("# Kasumi 設定ファイル (config.toml)"));
            assert!(rendered.contains("ui_trim_after_secs = 0"));
            assert!(rendered.contains("ui_idle_timeout_secs = 900"));
            let reparsed: Config = toml::from_str(&rendered).unwrap();
            assert_eq!(reparsed, cfg);
        }
    }

    #[test]
    fn save_config_preserving_comments_handles_backup_and_preservation() {
        let dir = std::env::temp_dir().join(format!(
            "kasumi-save-preserve-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("config.toml");
        let bak_path = dir.join("nested").join("config.toml.bak");

        // 1. 新規作成 (親ディレクトリも自動作成)
        let mut cfg = Config::default();
        cfg.hotkey = "Ctrl+Alt+K".to_string();
        cfg.ui_trim_after_secs = 30;
        save_config_preserving_comments(&path, &cfg).unwrap();
        assert!(path.exists());
        assert!(!bak_path.exists());
        assert_eq!(load_config(Some(&path)).unwrap(), cfg);

        // 2. 既存コメントを保持したまま更新
        let with_comment = format!("# マイカスタムコメント\n{}", fs::read_to_string(&path).unwrap());
        fs::write(&path, with_comment).unwrap();
        cfg.max_results = 25;
        save_config_preserving_comments(&path, &cfg).unwrap();
        let after_update = fs::read_to_string(&path).unwrap();
        assert!(after_update.contains("# マイカスタムコメント"));
        assert!(!bak_path.exists());
        assert_eq!(load_config(Some(&path)).unwrap(), cfg);

        // 3. 構文破損時は .bak へ退避してテンプレートから再生成
        let broken = "hotkey = [unclosed";
        fs::write(&path, broken).unwrap();
        cfg.ui_idle_timeout_secs = 3600;
        save_config_preserving_comments(&path, &cfg).unwrap();
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), broken);
        assert_eq!(load_config(Some(&path)).unwrap(), cfg);

        let _ = fs::remove_dir_all(&dir);
    }
}
