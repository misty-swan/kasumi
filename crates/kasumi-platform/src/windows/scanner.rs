//! Windows application scanner.
//!
//! Discovers installed applications from:
//! - Start Menu shortcut trees (`%ProgramData%\Microsoft\Windows\Start Menu\Programs`
//!   and `%APPDATA%\Microsoft\Windows\Start Menu\Programs`)
//! - User-configured `extra_dirs`
//! - Microsoft Store / packaged apps via `FOLDERID_AppsFolder` (`IEnumShellItems`)

use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kasumi_core::{AppEntry, AppSource};
use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, IShellLinkW,
    SHGetKnownFolderItem, ShellLink, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING,
};

use crate::error::PlatformError;
use crate::traits::{should_exclude_entry, AppScanner};

/// `PKEY_AppUserModel_ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid 5).
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

/// Maximum directory recursion depth when scanning `.lnk` trees to guard against
/// pathological nesting or filesystem loops.
const MAX_SCAN_DEPTH: usize = 16;

/// Generic host executables where distinct shortcuts often share the same binary
/// path but launch completely different tools via `launch_args`.
const GENERIC_HOST_EXES: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "rundll32.exe",
    "mmc.exe",
    "mshta.exe",
    "wscript.exe",
    "cscript.exe",
    "explorer.exe",
];

/// RAII guard that initializes COM in STA mode and uninitializes it on drop.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self, PlatformError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // COM is already initialized on this thread with a different apartment model.
            // Do not call CoUninitialize on drop.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(PlatformError::Os(format!(
                "CoInitializeEx failed: {hr:?}"
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Windows implementation of [`AppScanner`].
#[derive(Debug, Default)]
pub struct WindowsAppScanner;

impl WindowsAppScanner {
    pub fn new() -> Self {
        Self
    }
}

impl AppScanner for WindowsAppScanner {
    fn watch_dirs(&self, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let mut seen = HashSet::new();

        for dir in start_menu_dirs().into_iter().chain(extra_dirs.iter().cloned()) {
            let key = normalize_path_key(&dir);
            if seen.insert(key) {
                dirs.push(dir);
            }
        }

        dirs
    }

    fn scan_apps(&self, extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError> {
        let _com = ComGuard::init_sta()?;
        let now_unix = current_unix_timestamp();

        let mut dedup = AppDeduplicator::default();

        // 1. Scan Start Menu directories recursively for .lnk shortcuts.
        for dir in start_menu_dirs() {
            if dir.is_dir() {
                scan_lnk_dir_recursive(&dir, AppSource::StartMenu, now_unix, 0, &mut dedup);
            }
        }

        // 2. Scan user-specified extra directories recursively for .lnk shortcuts.
        for dir in extra_dirs {
            if dir.is_dir() {
                scan_lnk_dir_recursive(dir, AppSource::CustomDir, now_unix, 0, &mut dedup);
            }
        }

        // 3. Enumerate Microsoft Store / packaged apps from FOLDERID_AppsFolder.
        if let Err(err) = scan_store_apps(now_unix, &mut dedup) {
            tracing::warn!("failed to enumerate FOLDERID_AppsFolder: {err}");
        }

        Ok(dedup.into_entries())
    }
}

/// Returns standard Windows Start Menu `Programs` directories.
fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(program_data) = std::env::var_os("ProgramData") {
        dirs.push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    dirs
}

/// Recursively traverses `dir` and resolves `.lnk` shortcuts via `IShellLinkW`.
fn scan_lnk_dir_recursive(
    dir: &Path,
    source: AppSource,
    now_unix: i64,
    depth: usize,
    dedup: &mut AppDeduplicator,
) {
    if depth >= MAX_SCAN_DEPTH {
        tracing::debug!(path = %dir.display(), depth, "max scan depth reached, skipping");
        return;
    }

    let read_dir = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            tracing::debug!(path = %dir.display(), "failed to read directory: {err}");
            return;
        }
    };

    for entry_res in read_dir {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::debug!(path = %dir.display(), "directory entry error: {err}");
                continue;
            }
        };

        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) => {
                tracing::debug!(path = %path.display(), "failed to read file type: {err}");
                continue;
            }
        };

        // Avoid infinite recursion via directory junctions / symlinks.
        if file_type.is_symlink() {
            continue;
        }

        if file_type.is_dir() {
            scan_lnk_dir_recursive(&path, source, now_unix, depth + 1, dedup);
            continue;
        }

        if !file_type.is_file() {
            continue;
        }

        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if !is_lnk {
            continue;
        }

        let Some(shortcut_stem) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };

        if should_exclude_entry(&shortcut_stem, Some(&path), &[]) {
            continue;
        }

        match resolve_shortcut(&path) {
            Ok(Some(resolved)) => {
                if !resolved.target_path.is_file() {
                    continue;
                }
                if should_exclude_entry(&shortcut_stem, Some(&resolved.target_path), &[]) {
                    continue;
                }

                let name = shortcut_stem.clone();
                let mut alt_names = Vec::new();
                if let Some(exe_stem) = resolved
                    .target_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    push_alt_name(&name, &mut alt_names, exe_stem);
                }
                // Also record the shortcut filename (with .lnk stripped) when distinct, and
                // keep the full shortcut filename stem searchable after deduplication merges.
                push_alt_name(&name, &mut alt_names, &shortcut_stem);

                let id = make_entry_id(
                    Some(&resolved.target_path),
                    resolved.arguments.as_deref(),
                    None,
                    &name,
                );
                dedup.insert_or_merge(AppEntry {
                    id,
                    name,
                    alt_names,
                    exec_path: Some(resolved.target_path),
                    launch_args: resolved.arguments,
                    working_dir: resolved.working_dir,
                    aumid: None,
                    icon_hash: None,
                    source,
                    updated_at: now_unix,
                });
            }
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(path = %path.display(), "failed to resolve shortcut: {err}");
            }
        }
    }
}

struct ResolvedShortcut {
    target_path: PathBuf,
    arguments: Option<String>,
    working_dir: Option<PathBuf>,
}

/// Resolves a `.lnk` file using `IShellLinkW` and `IPersistFile`.
fn resolve_shortcut(lnk_path: &Path) -> Result<Option<ResolvedShortcut>, PlatformError> {
    let shell_link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| PlatformError::Os(format!("CoCreateInstance(ShellLink) failed: {e}")))?;

    let persist_file: IPersistFile = shell_link
        .cast()
        .map_err(|e| PlatformError::Os(format!("QueryInterface(IPersistFile) failed: {e}")))?;

    let wide_path = to_wide_null(lnk_path.as_os_str());
    unsafe { persist_file.Load(PCWSTR(wide_path.as_ptr()), STGM_READ) }
        .map_err(|e| PlatformError::Os(format!("IPersistFile::Load failed: {e}")))?;

    let mut target_buf = vec![0u16; 4096];
    unsafe { shell_link.GetPath(&mut target_buf, std::ptr::null_mut(), 0) }
        .map_err(|e| PlatformError::Os(format!("IShellLinkW::GetPath failed: {e}")))?;

    let target_str = utf16_slice_to_string(&target_buf);
    let target_trimmed = target_str.trim();
    if target_trimmed.is_empty() {
        return Ok(None);
    }

    let mut args_buf = vec![0u16; 4096];
    let arguments = if unsafe { shell_link.GetArguments(&mut args_buf) }.is_ok() {
        let s = utf16_slice_to_string(&args_buf);
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    } else {
        None
    };

    let mut workdir_buf = vec![0u16; 4096];
    let working_dir = if unsafe { shell_link.GetWorkingDirectory(&mut workdir_buf) }.is_ok() {
        let s = utf16_slice_to_string(&workdir_buf);
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    } else {
        None
    };

    Ok(Some(ResolvedShortcut {
        target_path: PathBuf::from(target_trimmed),
        arguments,
        working_dir,
    }))
}

/// Enumerates Microsoft Store / AppsFolder applications via `SHGetKnownFolderItem`
/// and `BHID_EnumItems`.
fn scan_store_apps(now_unix: i64, dedup: &mut AppDeduplicator) -> Result<(), PlatformError> {
    let apps_folder: IShellItem = unsafe {
        SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, HANDLE::default())
    }
    .map_err(|e| PlatformError::Os(format!("SHGetKnownFolderItem(AppsFolder) failed: {e}")))?;

    let enum_items: IEnumShellItems = unsafe { apps_folder.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|e| PlatformError::Os(format!("BindToHandler(BHID_EnumItems) failed: {e}")))?;

    loop {
        let mut items: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        let res = unsafe { enum_items.Next(&mut items, Some(&mut fetched)) };
        if res.is_err() || fetched == 0 {
            break;
        }

        let Some(item) = items[0].take() else {
            break;
        };

        let Some(name) = get_shell_item_display_name(&item) else {
            continue;
        };
        let name = name.trim().to_string();
        if name.is_empty() || should_exclude_entry(&name, None, &[]) {
            continue;
        }

        let Some(aumid) = get_shell_item_aumid(&item) else {
            continue;
        };
        let aumid = aumid.trim().to_string();
        if aumid.is_empty() {
            continue;
        }

        // Win32 entries exposed in AppsFolder often carry a KnownFolder-GUID or direct file path
        // as their AUMID. Expanding it lets us deduplicate reliably against Start Menu `.lnk` entries.
        let resolved_exec = expand_known_folder_aumid(&aumid).filter(|p| p.is_file());
        if let Some(ref exec_path) = resolved_exec {
            if should_exclude_entry(&name, Some(exec_path), &[]) {
                continue;
            }
        }

        let mut alt_names = Vec::new();
        collect_aumid_alt_names(&name, &aumid, resolved_exec.as_deref(), &mut alt_names);

        let id = make_entry_id(resolved_exec.as_deref(), None, Some(&aumid), &name);
        dedup.insert_or_merge(AppEntry {
            id,
            name,
            alt_names,
            exec_path: resolved_exec,
            launch_args: None,
            working_dir: None,
            aumid: Some(aumid),
            icon_hash: None,
            source: AppSource::StoreApp,
            updated_at: now_unix,
        });
    }

    Ok(())
}

fn get_shell_item_display_name(item: &IShellItem) -> Option<String> {
    let pwstr = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }.ok()?;
    take_co_pwstr(pwstr)
}

fn get_shell_item_aumid(item: &IShellItem) -> Option<String> {
    if let Ok(item2) = item.cast::<IShellItem2>() {
        if let Ok(pwstr) = unsafe { item2.GetString(&PKEY_APPUSERMODEL_ID) } {
            if let Some(aumid) = take_co_pwstr(pwstr) {
                if !aumid.trim().is_empty() {
                    return Some(aumid);
                }
            }
        }
    }

    let pwstr = unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) }.ok()?;
    take_co_pwstr(pwstr)
}

fn take_co_pwstr(pwstr: PWSTR) -> Option<String> {
    if pwstr.is_null() {
        return None;
    }
    let text = unsafe { pwstr.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const c_void)) };
    text
}

/// Expands KnownFolder-prefixed Win32 AUMIDs (e.g. `{6D809377-...}\Vendor\app.exe`) or direct
/// drive-letter paths returned by `FOLDERID_AppsFolder` into filesystem paths.
fn expand_known_folder_aumid(aumid: &str) -> Option<PathBuf> {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Direct drive-letter path (e.g. `C:\Program Files\...\app.exe`).
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return Some(PathBuf::from(trimmed));
    }

    // KnownFolder GUID prefix (`{GUID}\relative\path.exe`).
    if trimmed.starts_with('{') {
        if let Some(end_brace) = trimmed.find('}') {
            let guid = &trimmed[..=end_brace];
            let rest = trimmed[end_brace + 1..].trim_start_matches(['\\', '/']);
            if rest.is_empty() {
                return None;
            }
            let base = resolve_known_folder_guid(guid)?;
            return Some(base.join(rest));
        }
    }

    None
}

fn resolve_known_folder_guid(guid: &str) -> Option<PathBuf> {
    // Common KnownFolder GUIDs used by Windows AppsFolder for Win32 executables.
    if guid.eq_ignore_ascii_case("{6D809377-6AF0-444B-8957-A3773F02200E}") {
        std::env::var_os("ProgramFiles").map(PathBuf::from)
    } else if guid.eq_ignore_ascii_case("{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}") {
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from)
    } else if guid.eq_ignore_ascii_case("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}") {
        std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32"))
    } else if guid.eq_ignore_ascii_case("{F38BF404-1D43-42F2-9305-67DE0B28FC23}") {
        std::env::var_os("SystemRoot").map(PathBuf::from)
    } else if guid.eq_ignore_ascii_case("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if guid.eq_ignore_ascii_case("{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if guid.eq_ignore_ascii_case("{62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}") {
        std::env::var_os("ProgramData").map(PathBuf::from)
    } else {
        None
    }
}

/// Extracts English-friendly searchable tokens from an AUMID and optional resolved executable path.
fn collect_aumid_alt_names(
    display_name: &str,
    aumid: &str,
    exec_path: Option<&Path>,
    alt_names: &mut Vec<String>,
) {
    if let Some(stem) = exec_path
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
    {
        push_alt_name(display_name, alt_names, stem);
    }

    // Path-like AUMIDs (e.g. `{GUID}\...\app.exe`) still yield an executable stem even if not expanded.
    if aumid.contains('\\') || aumid.contains('/') {
        if let Some(stem) = Path::new(aumid).file_stem().and_then(|s| s.to_str()) {
            if !stem.starts_with('{') {
                push_alt_name(display_name, alt_names, stem);
            }
        }
        return;
    }

    // UWP / MSIX AUMIDs: `<PackageName>_<PublisherId>!<AppId>` (e.g. `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`).
    if let Some((family, app_id)) = aumid.split_once('!') {
        let pkg_name = match family.rsplit_once('_') {
            Some((prefix, pub_id))
                if pub_id.len() == 13 && pub_id.bytes().all(|b| b.is_ascii_alphanumeric()) =>
            {
                prefix
            }
            _ => family,
        };

        if let Some(last_seg) = pkg_name.rsplit('.').next() {
            if is_useful_alt_token(last_seg) {
                push_alt_name(display_name, alt_names, last_seg);
            }
        }

        if let Some(app_seg) = app_id.rsplit('.').next() {
            if is_useful_alt_token(app_seg) {
                push_alt_name(display_name, alt_names, app_seg);
            }
        }
    }
}

fn is_useful_alt_token(token: &str) -> bool {
    let trimmed = token.trim();
    if trimmed.len() < 2 || trimmed.starts_with('{') || trimmed.ends_with('}') {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "app" | "application" | "main" | "default" | "autogenerated" | "windows" | "microsoft"
    )
}

fn push_alt_name(primary_name: &str, alt_names: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return;
    }
    let norm = normalize_name_key(trimmed);
    if norm == normalize_name_key(primary_name) {
        return;
    }
    if alt_names.iter().any(|n| normalize_name_key(n) == norm) {
        return;
    }
    alt_names.push(trimmed.to_string());
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn utf16_slice_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn normalize_name_key(name: &str) -> String {
    let normalized = name.replace('\u{3000}', " ");
    let mut out = String::with_capacity(normalized.len());
    for (idx, part) in normalized.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(&part.to_lowercase());
    }
    out
}

fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut s = raw.trim().replace('/', "\\");
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_lowercase()
}

fn exec_dedup_key(path: &Path, launch_args: Option<&str>) -> String {
    let path_key = normalize_path_key(path);
    let is_generic_host = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            GENERIC_HOST_EXES
                .iter()
                .any(|host| n.eq_ignore_ascii_case(host))
        });

    if is_generic_host {
        if let Some(args) = launch_args.map(str::trim).filter(|a| !a.is_empty()) {
            return format!("{path_key}\0{}", args.to_lowercase());
        }
    }

    path_key
}

fn normalize_aumid_key(aumid: &str) -> String {
    aumid.trim().to_lowercase()
}

fn make_entry_id(
    exec_path: Option<&Path>,
    launch_args: Option<&str>,
    aumid: Option<&str>,
    name: &str,
) -> String {
    if let Some(path) = exec_path {
        format!("path:{}", exec_dedup_key(path, launch_args))
    } else if let Some(aumid) = aumid {
        format!("aumid:{}", normalize_aumid_key(aumid))
    } else {
        format!("name:{}", normalize_name_key(name))
    }
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Deduplicates and merges discovered applications by executable path, AUMID,
/// and normalized display name.
#[derive(Default)]
struct AppDeduplicator {
    entries: Vec<AppEntry>,
    by_name: HashMap<String, usize>,
    by_exec: HashMap<String, usize>,
    by_aumid: HashMap<String, usize>,
}

impl AppDeduplicator {
    fn insert_or_merge(&mut self, candidate: AppEntry) {
        let name_key = normalize_name_key(&candidate.name);
        let exec_key = candidate
            .exec_path
            .as_deref()
            .map(|p| exec_dedup_key(p, candidate.launch_args.as_deref()));
        let aumid_key = candidate.aumid.as_deref().map(normalize_aumid_key);

        let existing_idx = exec_key
            .as_ref()
            .and_then(|k| self.by_exec.get(k).copied())
            .or_else(|| {
                aumid_key
                    .as_ref()
                    .and_then(|k| self.by_aumid.get(k).copied())
            })
            .or_else(|| self.by_name.get(&name_key).copied());

        if let Some(idx) = existing_idx {
            let existing = &mut self.entries[idx];

            if existing.exec_path.is_none() {
                if let Some(exec_path) = candidate.exec_path {
                    existing.exec_path = Some(exec_path);
                }
            }
            if existing.launch_args.is_none() {
                if let Some(args) = candidate.launch_args {
                    existing.launch_args = Some(args);
                }
            }
            if existing.working_dir.is_none() {
                if let Some(dir) = candidate.working_dir {
                    existing.working_dir = Some(dir);
                }
            }
            if existing.aumid.is_none() {
                if let Some(aumid) = candidate.aumid {
                    existing.aumid = Some(aumid);
                }
            }

            push_alt_name(&existing.name, &mut existing.alt_names, &candidate.name);
            for alt in candidate.alt_names {
                push_alt_name(&existing.name, &mut existing.alt_names, &alt);
            }

            self.by_name.entry(name_key).or_insert(idx);
            if let Some(k) = exec_key {
                self.by_exec.entry(k).or_insert(idx);
            }
            if let Some(k) = aumid_key {
                self.by_aumid.entry(k).or_insert(idx);
            }
        } else {
            let idx = self.entries.len();
            self.entries.push(candidate);
            self.by_name.insert(name_key, idx);
            if let Some(k) = exec_key {
                self.by_exec.insert(k, idx);
            }
            if let Some(k) = aumid_key {
                self.by_aumid.insert(k, idx);
            }
        }
    }

    fn into_entries(mut self) -> Vec<AppEntry> {
        for entry in &mut self.entries {
            entry.id = make_entry_id(
                entry.exec_path.as_deref(),
                entry.launch_args.as_deref(),
                entry.aumid.as_deref(),
                &entry.name,
            );
        }
        self.entries
            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.entries
    }
}
