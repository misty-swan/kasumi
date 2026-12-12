//! オンデマンド・常駐メモリ 0B のローカルパス / UNC / 環境変数 / `shell:` ナビゲーションプロバイダ。

use std::cmp::Ordering;
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;

use kasumi_core::{
    expand_env_vars, Action, CoreError, ExecuteOutcome, Provider, SearchContext, SearchItem,
    ACTION_COPY_PATH, ACTION_LAUNCH,
};
use kasumi_platform::AppLauncher;

const PROVIDER_ID: &str = "path";
const ACTION_COMPLETE: &str = "complete";

const SCORE_EXACT_MATCH: u32 = u32::MAX - 32;
const SCORE_RAW_SYNTAX: u32 = u32::MAX - 35;
const SCORE_CHILD_BASE: u32 = u32::MAX - 40;

const MAX_SCAN_ENTRIES: usize = 128;
const MAX_RESULT_ITEMS: usize = 20;

const PREFIX_DIR: &str = "path:dir:";
const PREFIX_FILE: &str = "path:file:";
const PREFIX_RAW: &str = "path:raw:";

/// 最小限のパス起動・コピー抽象（テスト容易性と `Arc<dyn AppLauncher>` 互換を両立）。
pub trait PathBackend: Send + Sync {
    fn open_target(&self, target: &str) -> Result<(), String>;
    fn copy_text(&self, text: &str) -> Result<(), String>;
}

struct PlatformLauncherBackend(Arc<dyn AppLauncher>);

impl PathBackend for PlatformLauncherBackend {
    fn open_target(&self, target: &str) -> Result<(), String> {
        self.0.open_url_or_path(target).map_err(|e| e.to_string())
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.0.set_clipboard_text(text).map_err(|e| e.to_string())
    }
}

/// 常駐インデックスを持たないオンデマンドパスプロバイダ。
pub struct PathProvider {
    backend: Arc<dyn PathBackend>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivationKind {
    /// `\\server\...` または `shell:...`（ネットワーク・シェルハング防止のため FS I/O 禁止）
    NonBlockingRaw,
    /// ローカル 1 階層オンデマンド `read_dir` 走査
    LocalFs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EncodedKind {
    Dir,
    File,
    Raw,
}

#[derive(Debug)]
struct DirCandidate {
    name: String,
    name_lower: String,
    full_path: String,
    is_dir: bool,
}

impl PathProvider {
    /// `Arc<dyn AppLauncher>` から `PathProvider` を生成する。
    pub fn new(launcher: Arc<dyn AppLauncher>) -> Self {
        Self {
            backend: Arc::new(PlatformLauncherBackend(launcher)),
        }
    }

    /// カスタムバックエンド（テスト用）から生成する。
    pub fn with_backend(backend: Arc<dyn PathBackend>) -> Self {
        Self { backend }
    }
}

impl Provider for PathProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem> {
        let raw = query.trim_start().trim_end_matches(['\r', '\n']);
        let Some(kind) = classify_query(raw) else {
            return Vec::new();
        };

        let max_out = ctx.max_results.clamp(1, MAX_RESULT_ITEMS);

        if kind == ActivationKind::NonBlockingRaw {
            let target = raw.trim_end();
            return vec![build_raw_item(target)];
        }

        let sep = preferred_separator(raw);
        let expanded = expand_path_input(raw);
        if expanded.is_empty() {
            return Vec::new();
        }

        if is_unc_path(&expanded) || is_shell_folder(&expanded) {
            return vec![build_raw_item(expanded.trim_end())];
        }

        let mut results = Vec::new();
        let mut exact_formatted: Option<String> = None;

        if let Ok(meta) = fs::metadata(&expanded) {
            let is_dir = meta.is_dir();
            let clean = normalize_display_path(&expanded, sep);
            let title = display_name_or_full(&clean);
            exact_formatted = Some(clean.clone());
            results.push(build_fs_item(
                &clean,
                &title,
                is_dir,
                SCORE_EXACT_MATCH,
                "配下を表示",
            ));
        }

        let Some((scan_dir, prefix)) = split_parent_and_prefix(&expanded) else {
            results.truncate(max_out);
            return results;
        };

        let Ok(read_dir) = fs::read_dir(&scan_dir) else {
            results.truncate(max_out);
            return results;
        };

        let prefix_lower = prefix.to_lowercase();
        let parent_clean = normalize_display_path(&scan_dir, sep);
        let mut candidates = Vec::new();

        for entry_res in read_dir.take(MAX_SCAN_ENTRIES) {
            let Ok(entry) = entry_res else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            let name_lower = name.to_lowercase();
            if !prefix_lower.is_empty() && !name_lower.starts_with(&prefix_lower) {
                continue;
            }

            let is_dir = match entry.file_type() {
                Ok(ft) if ft.is_symlink() => fs::metadata(entry.path())
                    .map(|m| m.is_dir())
                    .unwrap_or(false),
                Ok(ft) => ft.is_dir(),
                Err(_) => false,
            };

            let full_path = join_display_path(&parent_clean, &name, sep);
            if let Some(exact) = exact_formatted.as_deref() {
                if paths_equal(exact, &full_path) {
                    continue;
                }
            }

            candidates.push(DirCandidate {
                name,
                name_lower,
                full_path,
                is_dir,
            });
        }

        candidates.sort_by(|a, b| match b.is_dir.cmp(&a.is_dir) {
            Ordering::Equal => a
                .name_lower
                .cmp(&b.name_lower)
                .then_with(|| a.name.cmp(&b.name)),
            other => other,
        });
        candidates.truncate(MAX_RESULT_ITEMS);

        for (idx, candidate) in candidates.into_iter().enumerate() {
            if results.len() >= max_out {
                break;
            }
            let score = SCORE_CHILD_BASE.saturating_sub(idx as u32);
            results.push(build_fs_item(
                &candidate.full_path,
                &candidate.name,
                candidate.is_dir,
                score,
                "フォルダ内を展開",
            ));
        }

        results
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        let (kind, target) = decode_item_id(item_id)
            .ok_or_else(|| CoreError::NotFound(format!("invalid path item_id: {item_id}")))?;

        if action_id.is_empty() || action_id == ACTION_LAUNCH || action_id == "open" {
            self.backend
                .open_target(target)
                .map_err(CoreError::Other)?;
            return Ok(ExecuteOutcome::CloseWindow);
        }

        if action_id == ACTION_COPY_PATH {
            self.backend.copy_text(target).map_err(CoreError::Other)?;
            return Ok(ExecuteOutcome::CloseWindow);
        }

        if action_id == ACTION_COMPLETE && kind == EncodedKind::Dir {
            let next_query = build_completion_query(target);
            return Ok(ExecuteOutcome::UpdateQuery(next_query));
        }

        Err(CoreError::InvalidAction(format!(
            "unsupported action '{action_id}' for item '{item_id}'"
        )))
    }
}

fn classify_query(raw: &str) -> Option<ActivationKind> {
    if raw.is_empty() {
        return None;
    }
    if is_unc_path(raw) || is_shell_folder(raw) {
        return Some(ActivationKind::NonBlockingRaw);
    }
    if is_windows_drive_path(raw) || is_tilde_path(raw) || is_env_var_path(raw) {
        return Some(ActivationKind::LocalFs);
    }
    #[cfg(unix)]
    if is_unix_explicit_path(raw) {
        return Some(ActivationKind::LocalFs);
    }
    None
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn is_unc_path(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("\\\\") else {
        return false;
    };
    let Some(first) = rest.chars().next() else {
        return false;
    };
    first != '\\' && !first.is_whitespace()
}

fn is_tilde_path(s: &str) -> bool {
    s == "~" || s.starts_with("~/") || s.starts_with("~\\")
}

fn is_env_var_path(s: &str) -> bool {
    let Some(after_open) = s.strip_prefix('%') else {
        return false;
    };
    let Some(close_idx) = after_open.find('%') else {
        return false;
    };
    if close_idx == 0 {
        return false;
    }
    let var_name = &after_open.as_bytes()[..close_idx];
    if !var_name
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'(' | b')'))
    {
        return false;
    }
    let tail = &after_open[close_idx + 1..];
    tail.is_empty() || tail.starts_with('\\') || tail.starts_with('/')
}

fn is_shell_folder(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("shell:") else {
        return false;
    };
    rest.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
}

#[cfg(unix)]
fn is_unix_explicit_path(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('/') else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('/') {
        return false;
    }
    let seg_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'.' | b'-'))
        .count();
    if seg_len == 0 {
        return false;
    }
    let after_seg = &rest[seg_len..];
    if after_seg.starts_with('/') {
        return true;
    }
    after_seg.is_empty() && Path::new(s).exists()
}

fn expand_path_input(raw: &str) -> String {
    let expanded = expand_env_vars(raw);
    if is_tilde_path(&expanded) {
        if let Some(home) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|v| v.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty())
        {
            if expanded == "~" {
                return home;
            }
            let home_trimmed = home.trim_end_matches(['/', '\\']);
            return format!("{home_trimmed}{}", &expanded[1..]);
        }
    }
    expanded
}

fn preferred_separator(input: &str) -> char {
    let slashes = input.bytes().filter(|&b| b == b'/').count();
    let backslashes = input.bytes().filter(|&b| b == b'\\').count();
    if slashes > backslashes {
        '/'
    } else if cfg!(windows) {
        '\\'
    } else {
        std::path::MAIN_SEPARATOR
    }
}

fn is_root_only(path: &str) -> bool {
    if path == "/" || path == "\\" {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn normalize_display_path(path: &str, sep: char) -> String {
    let converted: String = if cfg!(windows) || sep == '\\' {
        path.chars()
            .map(|c| if c == '/' || c == '\\' { sep } else { c })
            .collect()
    } else {
        path.to_string()
    };

    if is_root_only(&converted) {
        return converted;
    }

    let trimmed = converted.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return sep.to_string();
    }
    if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return format!("{trimmed}{sep}");
    }
    trimmed.to_string()
}

fn join_display_path(parent: &str, child: &str, sep: char) -> String {
    if parent.ends_with(['/', '\\']) {
        format!("{parent}{child}")
    } else {
        format!("{parent}{sep}{child}")
    }
}

fn display_name_or_full(clean_path: &str) -> String {
    if is_root_only(clean_path) {
        return clean_path.to_string();
    }
    match clean_path.rfind(['/', '\\']) {
        Some(idx) if idx + 1 < clean_path.len() => clean_path[idx + 1..].to_string(),
        _ => clean_path.to_string(),
    }
}

fn split_parent_and_prefix(expanded: &str) -> Option<(String, String)> {
    if expanded.ends_with(['/', '\\']) {
        return Some((expanded.to_string(), String::new()));
    }
    let idx = expanded.rfind(['/', '\\'])?;
    let prefix = expanded[idx + 1..].to_string();
    let parent = if idx == 0 {
        &expanded[..1]
    } else if idx == 2
        && expanded.as_bytes()[0].is_ascii_alphabetic()
        && expanded.as_bytes()[1] == b':'
    {
        &expanded[..=2]
    } else {
        &expanded[..idx]
    };
    Some((parent.to_string(), prefix))
}

fn paths_equal(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn build_raw_item(target: &str) -> SearchItem {
    SearchItem {
        id: format!("{PREFIX_RAW}{target}"),
        provider_id: PROVIDER_ID.into(),
        title: target.to_string(),
        subtitle: Some("エクスプローラーで開く".into()),
        icon: None,
        score: SCORE_RAW_SYNTAX,
        actions: vec![
            Action {
                id: ACTION_LAUNCH.into(),
                label: "エクスプローラーで開く".into(),
            },
            Action {
                id: ACTION_COPY_PATH.into(),
                label: "パスをコピー".into(),
            },
        ],
    }
}

fn build_fs_item(
    full_path: &str,
    title: &str,
    is_dir: bool,
    score: u32,
    complete_label: &str,
) -> SearchItem {
    let id = if is_dir {
        format!("{PREFIX_DIR}{full_path}")
    } else {
        format!("{PREFIX_FILE}{full_path}")
    };

    let mut actions = Vec::with_capacity(if is_dir { 3 } else { 2 });
    actions.push(Action {
        id: ACTION_LAUNCH.into(),
        label: "開く".into(),
    });
    if is_dir {
        actions.push(Action {
            id: ACTION_COMPLETE.into(),
            label: complete_label.into(),
        });
    }
    actions.push(Action {
        id: ACTION_COPY_PATH.into(),
        label: "パスをコピー".into(),
    });

    SearchItem {
        id,
        provider_id: PROVIDER_ID.into(),
        title: title.to_string(),
        subtitle: Some(full_path.to_string()),
        icon: None,
        score,
        actions,
    }
}

fn decode_item_id(item_id: &str) -> Option<(EncodedKind, &str)> {
    if let Some(rest) = item_id.strip_prefix(PREFIX_DIR) {
        return (!rest.is_empty()).then_some((EncodedKind::Dir, rest));
    }
    if let Some(rest) = item_id.strip_prefix(PREFIX_FILE) {
        return (!rest.is_empty()).then_some((EncodedKind::File, rest));
    }
    if let Some(rest) = item_id.strip_prefix(PREFIX_RAW) {
        return (!rest.is_empty()).then_some((EncodedKind::Raw, rest));
    }
    None
}

fn build_completion_query(target: &str) -> String {
    let sep = preferred_separator(target);
    if target.ends_with(['/', '\\']) {
        let trimmed = target.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return sep.to_string();
        }
        return format!("{trimmed}{sep}");
    }
    format!("{target}{sep}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct MockBackend {
        opened: Mutex<Vec<String>>,
        clipboard: Mutex<Option<String>>,
    }

    impl PathBackend for MockBackend {
        fn open_target(&self, target: &str) -> Result<(), String> {
            self.opened.lock().unwrap().push(target.to_string());
            Ok(())
        }

        fn copy_text(&self, text: &str) -> Result<(), String> {
            *self.clipboard.lock().unwrap() = Some(text.to_string());
            Ok(())
        }
    }

    #[test]
    fn non_path_queries_return_empty() {
        let backend = Arc::new(MockBackend::default());
        let provider = PathProvider::with_backend(backend);
        let ctx = SearchContext::default();

        for q in [
            "",
            "notepad",
            "g rust language",
            "https://example.com",
            "1 + 2 * 3",
            "C:",
            "shell:",
            "\\\\",
        ] {
            assert!(provider.search(q, &ctx).is_empty(), "query={q:?}");
        }
    }

    #[test]
    fn unc_and_shell_paths_do_not_block_on_io() {
        let backend = Arc::new(MockBackend::default());
        let provider = PathProvider::with_backend(backend.clone());
        let ctx = SearchContext::default();

        let unc = r"\\192.0.2.1\share\reports";
        let start = Instant::now();
        let items = provider.search(unc, &ctx);
        assert!(start.elapsed() < Duration::from_millis(50));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, format!("path:raw:{unc}"));

        assert_eq!(
            provider.execute(&items[0].id, ACTION_LAUNCH).unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(backend.opened.lock().unwrap().as_slice(), &[unc]);

        let shell_items = provider.search("shell:startup", &ctx);
        assert_eq!(shell_items.len(), 1);
        assert_eq!(
            provider
                .execute(&shell_items[0].id, ACTION_COPY_PATH)
                .unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(
            backend.clipboard.lock().unwrap().as_deref(),
            Some("shell:startup")
        );
    }

    #[test]
    fn local_dir_scan_prefix_and_update_query_completion() {
        let dir = std::env::temp_dir().join(format!("kasumi_path_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("AlphaDir")).unwrap();
        fs::write(dir.join("alpha_doc.txt"), b"ok").unwrap();
        fs::write(dir.join("other.txt"), b"no").unwrap();

        let backend = Arc::new(MockBackend::default());
        let provider = PathProvider::with_backend(backend);
        let ctx = SearchContext::default();

        let base = PathBuf::from(&dir).to_string_lossy().replace('\\', "/");
        let q = format!("{base}/alp");
        let items = provider.search(&q, &ctx);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "AlphaDir");
        assert_eq!(items[1].title, "alpha_doc.txt");

        let outcome = provider.execute(&items[0].id, ACTION_COMPLETE).unwrap();
        assert_eq!(
            outcome,
            ExecuteOutcome::UpdateQuery(format!("{base}/AlphaDir/"))
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
