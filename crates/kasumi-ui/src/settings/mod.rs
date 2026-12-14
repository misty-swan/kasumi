//! Kasumi 設定ウィンドウ（`kasumi --settings`）。
//!
//! Iced 0.13 (`tiny-skia`) による 2 ペイン構成の独立設定 GUI。

pub mod hotkey;
pub mod ipc;
pub mod state;
pub mod view;

use std::collections::HashMap;
use std::path::PathBuf;

use iced::{event, keyboard, window, Element, Event, Size, Subscription, Task, Theme};
use kasumi_core::{MonitorPolicy, ThemePreference};

use crate::app::default_ui_font;
use crate::settings::hotkey::{key_event_to_hotkey, HotkeyCapture};
use crate::settings::ipc::{
    DaemonStatusOutcome, RebuildIndexOutcome, ReloadOutcome, SaveAndReloadOutcome,
};
use crate::settings::state::{
    scan_dir_exists, KeyValueRow, MemoryPreset, SettingsCategory, SettingsForm, StatusNotice,
    WebUrlPreset,
};
use crate::theme;

const SETTINGS_INITIAL_WIDTH: f32 = 780.0;
const SETTINGS_INITIAL_HEIGHT: f32 = 580.0;
const SETTINGS_MIN_WIDTH: f32 = 680.0;
const SETTINGS_MIN_HEIGHT: f32 = 480.0;

/// 設定ウィンドウで扱う Iced メッセージ。
#[derive(Debug, Clone)]
pub enum Message {
    SelectCategory(SettingsCategory),

    // カテゴリ 1: 一般
    HotkeyChanged(String),
    ApplyHotkeyPreset(&'static str),
    ToggleRecordHotkey,
    HotkeyKeyPressed(keyboard::Key, keyboard::Modifiers),
    AutostartToggled(bool),
    CheckUpdatesToggled(bool),
    ResetImeToggled(bool),
    ApplyMemoryPreset(MemoryPreset),
    UiTrimInputChanged(String),
    UiIdleInputChanged(String),

    // カテゴリ 2: 外観・表示
    ThemeSelected(ThemePreference),
    MonitorPolicySelected(MonitorPolicy),
    MaxResultsChanged(u32),

    // カテゴリ 3: アプリ・検索
    NewScanDirInputChanged(String),
    AddScanDirManual,
    PickScanDirFolder,
    FolderPicked(Result<Option<PathBuf>, String>),
    RemoveScanDir(usize),
    ScanDirsChecked(Vec<(String, bool)>),
    NewExcludedAppInputChanged(String),
    AddExcludedApp,
    RemoveExcludedApp(usize),
    NewPinnedAppInputChanged(String),
    AddPinnedApp,
    MovePinnedUp(usize),
    MovePinnedDown(usize),
    RemovePinnedApp(usize),
    RebuildIndexPressed,
    RebuildIndexFinished(RebuildIndexOutcome),

    // カテゴリ 4: エイリアス
    AddAliasRow,
    AliasKeyChanged(usize, String),
    AliasValueChanged(usize, String),
    RemoveAliasRow(usize),

    // カテゴリ 5: Web 検索
    WebFallbackToggled(bool),
    DefaultWebUrlChanged(String),
    ApplyWebUrlPreset(WebUrlPreset),
    AddWebEngineRow,
    WebEngineKeyChanged(usize, String),
    WebEngineValueChanged(usize, String),
    RemoveWebEngineRow(usize),

    // 下部アクションバー・ウィンドウ制御・IPC 応答
    OpenConfigFile,
    ResetChanges,
    ApplySave,
    SaveAndClose,
    SaveFinished {
        outcome: SaveAndReloadOutcome,
        close_after_save: bool,
        snapshot: SettingsForm,
        normalized_saved: SettingsForm,
    },
    DaemonStatusLoaded(DaemonStatusOutcome),
    CloseRequested(window::Id),
    ConfirmDiscardAndClose,
    CancelClose,
}

/// 設定 GUI アプリケーション本体。
pub struct SettingsApp {
    pub(crate) config_path: PathBuf,
    pub(crate) endpoint: String,
    pub(crate) active_category: SettingsCategory,
    pub(crate) form: SettingsForm,
    pub(crate) saved_form: SettingsForm,
    pub(crate) new_scan_dir_input: String,
    pub(crate) new_excluded_app_input: String,
    pub(crate) new_pinned_app_input: String,
    pub(crate) scan_dir_exists: HashMap<String, bool>,
    pub(crate) recording_hotkey: bool,
    pub(crate) hotkey_capture_error: Option<String>,
    pub(crate) daemon_connected: Option<bool>,
    pub(crate) daemon_hotkey_label: Option<String>,
    pub(crate) daemon_hotkey_conflict: bool,
    pub(crate) daemon_is_scanning: bool,
    pub(crate) status: StatusNotice,
    pub(crate) confirm_close: bool,
    pub(crate) pending_close_window: Option<window::Id>,
    pub(crate) pending_close_after_save: bool,
    pub(crate) saving: bool,
    pub(crate) rebuilding_index: bool,
    pub(crate) picking_folder: bool,
    pub(crate) system_is_light: bool,
}

impl SettingsApp {
    fn new(config_path: Option<PathBuf>) -> (Self, Task<Message>) {
        let resolved_path = config_path.unwrap_or_else(kasumi_core::config_path);
        let (cfg, load_warning) = kasumi_core::load_config_lenient(Some(&resolved_path));
        let form = SettingsForm::from_config(&cfg);
        let initial_scan_dirs = form.extra_scan_dirs.clone();
        let endpoint = kasumi_core::ipc_endpoint();
        let system_is_light = kasumi_platform::default_window_helper()
            .is_system_light_theme()
            .unwrap_or(false);

        let status = match load_warning {
            Some(warn) => StatusNotice::Warning(warn),
            None => StatusNotice::None,
        };

        let app = Self {
            config_path: resolved_path,
            endpoint: endpoint.clone(),
            active_category: SettingsCategory::General,
            saved_form: form.clone(),
            form,
            new_scan_dir_input: String::new(),
            new_excluded_app_input: String::new(),
            new_pinned_app_input: String::new(),
            scan_dir_exists: HashMap::new(),
            recording_hotkey: false,
            hotkey_capture_error: None,
            daemon_connected: None,
            daemon_hotkey_label: None,
            daemon_hotkey_conflict: false,
            daemon_is_scanning: false,
            status,
            confirm_close: false,
            pending_close_window: None,
            pending_close_after_save: false,
            saving: false,
            rebuilding_index: false,
            picking_folder: false,
            system_is_light,
        };

        let daemon_task = Task::perform(
            ipc::fetch_daemon_status(endpoint),
            Message::DaemonStatusLoaded,
        );
        let scan_task = check_scan_dirs_task(initial_scan_dirs);

        (app, Task::batch([daemon_task, scan_task]))
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.form != self.saved_form
    }

    pub(crate) fn resolved_is_light(&self) -> bool {
        match self.form.theme {
            ThemePreference::Dark => false,
            ThemePreference::Light => true,
            ThemePreference::System => self.system_is_light,
        }
    }

    fn clear_transient_status(&mut self) {
        if matches!(self.status, StatusNotice::Success(_) | StatusNotice::Info(_)) {
            self.status = StatusNotice::None;
        }
    }

    fn mark_form_edited(&mut self) {
        self.confirm_close = false;
        self.clear_transient_status();
    }

    fn theme(&self) -> Theme {
        theme::kasumi_theme_for(self.resolved_is_light())
    }

    fn subscription(&self) -> Subscription<Message> {
        let close_sub = window::close_requests().map(Message::CloseRequested);

        if self.recording_hotkey {
            let key_sub = event::listen_with(|ev, _status, _window_id| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Message::HotkeyKeyPressed(key, modifiers))
                }
                _ => None,
            });
            Subscription::batch([close_sub, key_sub])
        } else {
            close_sub
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectCategory(cat) => {
                self.active_category = cat;
                if cat != SettingsCategory::General {
                    self.recording_hotkey = false;
                }
                Task::none()
            }

            // --- カテゴリ 1: 一般 ---
            Message::HotkeyChanged(val) => {
                self.form.hotkey = val;
                self.hotkey_capture_error = None;
                self.mark_form_edited();
                Task::none()
            }
            Message::ApplyHotkeyPreset(preset) => {
                self.form.hotkey = preset.to_string();
                self.recording_hotkey = false;
                self.hotkey_capture_error = None;
                self.mark_form_edited();
                Task::none()
            }
            Message::ToggleRecordHotkey => {
                self.recording_hotkey = !self.recording_hotkey;
                self.hotkey_capture_error = None;
                Task::none()
            }
            Message::HotkeyKeyPressed(key, modifiers) => {
                if !self.recording_hotkey {
                    return Task::none();
                }
                match key_event_to_hotkey(&key, modifiers) {
                    HotkeyCapture::Captured(label) => {
                        self.form.hotkey = label;
                        self.recording_hotkey = false;
                        self.hotkey_capture_error = None;
                        self.mark_form_edited();
                    }
                    HotkeyCapture::Cancelled => {
                        self.recording_hotkey = false;
                        self.hotkey_capture_error = None;
                    }
                    HotkeyCapture::Ignored => {}
                    HotkeyCapture::Unsupported(msg) => {
                        self.hotkey_capture_error = Some(msg);
                    }
                }
                Task::none()
            }
            Message::AutostartToggled(v) => {
                self.form.autostart = v;
                self.mark_form_edited();
                Task::none()
            }
            Message::CheckUpdatesToggled(v) => {
                self.form.check_updates = v;
                self.mark_form_edited();
                Task::none()
            }
            Message::ResetImeToggled(v) => {
                self.form.reset_ime_on_show = v;
                self.mark_form_edited();
                Task::none()
            }
            Message::ApplyMemoryPreset(preset) => {
                self.form.apply_memory_preset(preset);
                self.mark_form_edited();
                Task::none()
            }
            Message::UiTrimInputChanged(val) => {
                self.form.ui_trim_after_secs_input = val;
                self.mark_form_edited();
                Task::none()
            }
            Message::UiIdleInputChanged(val) => {
                self.form.ui_idle_timeout_secs_input = val;
                self.mark_form_edited();
                Task::none()
            }

            // --- カテゴリ 2: 外観・表示 ---
            Message::ThemeSelected(pref) => {
                self.form.theme = pref;
                if pref == ThemePreference::System {
                    self.system_is_light = kasumi_platform::default_window_helper()
                        .is_system_light_theme()
                        .unwrap_or(false);
                }
                self.mark_form_edited();
                Task::none()
            }
            Message::MonitorPolicySelected(policy) => {
                self.form.monitor_policy = policy;
                self.mark_form_edited();
                Task::none()
            }
            Message::MaxResultsChanged(v) => {
                self.form.max_results = (v as usize).clamp(1, 100);
                self.mark_form_edited();
                Task::none()
            }

            // --- カテゴリ 3: アプリ・検索 ---
            Message::NewScanDirInputChanged(val) => {
                self.new_scan_dir_input = val;
                Task::none()
            }
            Message::AddScanDirManual => {
                let raw = self.new_scan_dir_input.clone();
                let trimmed = raw.trim().to_string();
                if trimmed.is_empty() {
                    return Task::none();
                }
                if self.form.add_scan_dir(&trimmed) {
                    self.new_scan_dir_input.clear();
                    self.scan_dir_exists.remove(&trimmed);
                    self.mark_form_edited();
                    check_scan_dirs_task(vec![trimmed])
                } else {
                    self.status =
                        StatusNotice::Info(format!("`{trimmed}` はすでに登録されています"));
                    Task::none()
                }
            }
            Message::PickScanDirFolder => {
                if self.picking_folder {
                    return Task::none();
                }
                self.picking_folder = true;
                Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| {
                            kasumi_platform::default_dialog_helper()
                                .pick_folder("スキャン対象フォルダを選択")
                                .map_err(|err| err.to_string())
                        })
                        .await
                        .unwrap_or_else(|err| Err(format!("ダイアログ実行エラー: {err}")))
                    },
                    Message::FolderPicked,
                )
            }
            Message::FolderPicked(res) => {
                self.picking_folder = false;
                match res {
                    Ok(Some(path)) => {
                        let s = path.to_string_lossy().into_owned();
                        let trimmed = s.trim().to_string();
                        if !trimmed.is_empty() {
                            if self.form.add_scan_dir(&trimmed) {
                                self.scan_dir_exists.remove(&trimmed);
                                self.mark_form_edited();
                                return check_scan_dirs_task(vec![trimmed]);
                            } else {
                                self.status = StatusNotice::Info(format!(
                                    "`{trimmed}` はすでに登録されています"
                                ));
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        self.status = StatusNotice::Warning(format!(
                            "フォルダ選択ダイアログを開けませんでした: {err}"
                        ));
                    }
                }
                Task::none()
            }
            Message::RemoveScanDir(idx) => {
                if idx < self.form.extra_scan_dirs.len() {
                    let removed = self.form.extra_scan_dirs.remove(idx);
                    self.scan_dir_exists.remove(&removed);
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::ScanDirsChecked(results) => {
                for (dir, exists) in results {
                    if self.form.extra_scan_dirs.contains(&dir) {
                        self.scan_dir_exists.insert(dir, exists);
                    }
                }
                Task::none()
            }
            Message::NewExcludedAppInputChanged(val) => {
                self.new_excluded_app_input = val;
                Task::none()
            }
            Message::AddExcludedApp => {
                let raw = self.new_excluded_app_input.clone();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Task::none();
                }
                if self.form.add_excluded_app(trimmed) {
                    self.new_excluded_app_input.clear();
                    self.mark_form_edited();
                } else {
                    self.status =
                        StatusNotice::Info(format!("`{trimmed}` はすでに登録されています"));
                }
                Task::none()
            }
            Message::RemoveExcludedApp(idx) => {
                if idx < self.form.excluded_apps.len() {
                    self.form.excluded_apps.remove(idx);
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::NewPinnedAppInputChanged(val) => {
                self.new_pinned_app_input = val;
                Task::none()
            }
            Message::AddPinnedApp => {
                let raw = self.new_pinned_app_input.clone();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Task::none();
                }
                if self.form.add_pinned_app(trimmed) {
                    self.new_pinned_app_input.clear();
                    self.mark_form_edited();
                } else {
                    self.status =
                        StatusNotice::Info(format!("`{trimmed}` はすでに登録されています"));
                }
                Task::none()
            }
            Message::MovePinnedUp(idx) => {
                self.form.move_pinned_up(idx);
                self.mark_form_edited();
                Task::none()
            }
            Message::MovePinnedDown(idx) => {
                self.form.move_pinned_down(idx);
                self.mark_form_edited();
                Task::none()
            }
            Message::RemovePinnedApp(idx) => {
                if idx < self.form.pinned_apps.len() {
                    self.form.pinned_apps.remove(idx);
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::RebuildIndexPressed => {
                if self.rebuilding_index {
                    return Task::none();
                }
                self.rebuilding_index = true;
                self.status = StatusNotice::Info("インデックス再構築を要求しています...".to_string());
                Task::perform(
                    ipc::trigger_rebuild_index(self.endpoint.clone()),
                    Message::RebuildIndexFinished,
                )
            }
            Message::RebuildIndexFinished(outcome) => {
                self.rebuilding_index = false;
                match outcome {
                    RebuildIndexOutcome::Triggered => {
                        self.daemon_connected = Some(true);
                        self.status = StatusNotice::Success(
                            "デーモンへインデックス再構築を要求しました".to_string(),
                        );
                    }
                    RebuildIndexOutcome::DaemonNotRunning => {
                        self.daemon_connected = Some(false);
                        self.status = StatusNotice::Warning(
                            "Kasumi デーモンが起動していないためインデックスを再構築できませんでした"
                                .to_string(),
                        );
                    }
                    RebuildIndexOutcome::Error(err) => {
                        self.status = StatusNotice::Error(err);
                    }
                }
                Task::none()
            }

            // --- カテゴリ 4: エイリアス ---
            Message::AddAliasRow => {
                self.form.aliases.push(KeyValueRow::new("", ""));
                self.mark_form_edited();
                Task::none()
            }
            Message::AliasKeyChanged(idx, val) => {
                if let Some(row) = self.form.aliases.get_mut(idx) {
                    row.key = val;
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::AliasValueChanged(idx, val) => {
                if let Some(row) = self.form.aliases.get_mut(idx) {
                    row.value = val;
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::RemoveAliasRow(idx) => {
                if idx < self.form.aliases.len() {
                    self.form.aliases.remove(idx);
                    self.mark_form_edited();
                }
                Task::none()
            }

            // --- カテゴリ 5: Web 検索 ---
            Message::WebFallbackToggled(v) => {
                self.form.web_fallback = v;
                self.mark_form_edited();
                Task::none()
            }
            Message::DefaultWebUrlChanged(val) => {
                self.form.default_web_url = val;
                self.mark_form_edited();
                Task::none()
            }
            Message::ApplyWebUrlPreset(preset) => {
                self.form.apply_web_url_preset(preset);
                self.mark_form_edited();
                Task::none()
            }
            Message::AddWebEngineRow => {
                self.form.web_engines.push(KeyValueRow::new("", ""));
                self.mark_form_edited();
                Task::none()
            }
            Message::WebEngineKeyChanged(idx, val) => {
                if let Some(row) = self.form.web_engines.get_mut(idx) {
                    row.key = val;
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::WebEngineValueChanged(idx, val) => {
                if let Some(row) = self.form.web_engines.get_mut(idx) {
                    row.value = val;
                    self.mark_form_edited();
                }
                Task::none()
            }
            Message::RemoveWebEngineRow(idx) => {
                if idx < self.form.web_engines.len() {
                    self.form.web_engines.remove(idx);
                    self.mark_form_edited();
                }
                Task::none()
            }

            // --- アクションバー・保存・終了 ---
            Message::OpenConfigFile => {
                if !self.config_path.exists() {
                    let _ = kasumi_core::save_default_config_if_missing_with_autostart(
                        &self.config_path,
                        self.form.autostart,
                    );
                }
                match kasumi_platform::default_launcher().open_text_file(&self.config_path) {
                    Ok(()) => {
                        self.status = StatusNotice::Info(format!(
                            "設定ファイルを開きました: {}",
                            self.config_path.display()
                        ));
                    }
                    Err(err) => {
                        self.status = StatusNotice::Error(format!(
                            "config.toml を開けませんでした: {err}"
                        ));
                    }
                }
                Task::none()
            }
            Message::ResetChanges => {
                self.form = self.saved_form.clone();
                self.new_scan_dir_input.clear();
                self.new_excluded_app_input.clear();
                self.new_pinned_app_input.clear();
                self.scan_dir_exists.clear();
                self.recording_hotkey = false;
                self.hotkey_capture_error = None;
                self.confirm_close = false;
                self.status = StatusNotice::Info("未保存の変更を元に戻しました".to_string());
                check_scan_dirs_task(self.form.extra_scan_dirs.clone())
            }
            Message::ApplySave => self.start_save(false),
            Message::SaveAndClose => self.start_save(true),
            Message::SaveFinished {
                outcome,
                close_after_save,
                snapshot,
                normalized_saved,
            } => {
                self.saving = false;
                let close_requested =
                    close_after_save || std::mem::take(&mut self.pending_close_after_save);

                if !outcome.file_saved {
                    self.pending_close_window = None;
                    self.status = StatusNotice::Error(
                        outcome
                            .save_error
                            .unwrap_or_else(|| "設定の保存に失敗しました".to_string()),
                    );
                    return Task::none();
                }

                // 保存成功後は保存開始時スナップショットの正規化済み状態を saved_form へ同期する。
                // 保存中にユーザーがフォームを追加編集していない場合のみ self.form にも正規化を反映する。
                let edited_during_save = self.form != snapshot;
                self.saved_form = normalized_saved.clone();
                if !edited_during_save {
                    self.form = normalized_saved;
                }
                self.scan_dir_exists
                    .retain(|dir, _| self.form.extra_scan_dirs.contains(dir));
                let unchecked_dirs: Vec<String> = self
                    .form
                    .extra_scan_dirs
                    .iter()
                    .filter(|dir| !self.scan_dir_exists.contains_key(dir.as_str()))
                    .cloned()
                    .collect();
                self.confirm_close = false;

                let backup_note = if outcome.backed_up_corrupt_file {
                    "（破損した旧ファイルは .bak に退避しました）"
                } else {
                    ""
                };

                let mut should_close = close_requested && !edited_during_save;

                match outcome.reload {
                    ReloadOutcome::Applied {
                        ok,
                        hotkey_label,
                        hotkey_conflict,
                        error,
                        ..
                    } => {
                        self.daemon_connected = Some(true);
                        self.daemon_hotkey_label = Some(hotkey_label.clone());
                        self.daemon_hotkey_conflict = hotkey_conflict;

                        if hotkey_conflict {
                            should_close = false;
                            let detail = error.map(|e| format!(" ({e})")).unwrap_or_default();
                            self.status = StatusNotice::Warning(format!(
                                "設定を保存しましたが、ホットキー `{hotkey_label}` が他アプリと競合しています{detail}{backup_note}"
                            ));
                        } else if !ok {
                            should_close = false;
                            let detail = error.unwrap_or_else(|| {
                                "デーモン反映時にエラーが発生しました".to_string()
                            });
                            self.status = StatusNotice::Warning(format!(
                                "設定ファイルは保存されましたが、デーモンへの反映に失敗しました: {detail}{backup_note}"
                            ));
                        } else {
                            self.status = StatusNotice::Success(format!(
                                "設定を保存し、デーモンへ反映しました{backup_note}"
                            ));
                        }
                    }
                    ReloadOutcome::DaemonNotRunning => {
                        self.daemon_connected = Some(false);
                        self.status = StatusNotice::Success(format!(
                            "設定を保存しました（デーモン未起動のため次回起動時に反映されます）{backup_note}"
                        ));
                    }
                    ReloadOutcome::Error(err) => {
                        should_close = false;
                        self.status = StatusNotice::Warning(format!(
                            "設定ファイルは保存されましたが、デーモン通信に失敗しました: {err}{backup_note}"
                        ));
                    }
                    ReloadOutcome::NotAttempted => {}
                }

                if should_close {
                    if let Some(id) = self.pending_close_window.take() {
                        window::close(id)
                    } else {
                        window::get_latest().and_then(window::close)
                    }
                } else {
                    if close_requested && edited_during_save {
                        self.confirm_close = true;
                    } else {
                        self.pending_close_window = None;
                    }
                    check_scan_dirs_task(unchecked_dirs)
                }
            }
            Message::DaemonStatusLoaded(outcome) => {
                match outcome {
                    DaemonStatusOutcome::Connected {
                        hotkey_label,
                        hotkey_conflict,
                        is_scanning,
                        ..
                    } => {
                        self.daemon_connected = Some(true);
                        self.daemon_hotkey_label = Some(hotkey_label);
                        self.daemon_hotkey_conflict = hotkey_conflict;
                        self.daemon_is_scanning = is_scanning;
                    }
                    DaemonStatusOutcome::DaemonNotRunning => {
                        self.daemon_connected = Some(false);
                    }
                    DaemonStatusOutcome::Error(err) => {
                        tracing::warn!("failed to query daemon status: {err}");
                        self.daemon_connected = Some(false);
                    }
                }
                Task::none()
            }
            Message::CloseRequested(id) => {
                if self.saving {
                    self.pending_close_after_save = true;
                    self.pending_close_window = Some(id);
                    self.status =
                        StatusNotice::Info("保存完了後にウィンドウを閉じます...".to_string());
                    Task::none()
                } else if self.is_dirty() {
                    self.confirm_close = true;
                    self.pending_close_window = Some(id);
                    Task::none()
                } else {
                    window::close(id)
                }
            }
            Message::ConfirmDiscardAndClose => {
                self.confirm_close = false;
                if let Some(id) = self.pending_close_window.take() {
                    window::close(id)
                } else {
                    window::get_latest().and_then(window::close)
                }
            }
            Message::CancelClose => {
                self.confirm_close = false;
                self.pending_close_window = None;
                Task::none()
            }
        }
    }

    fn start_save(&mut self, close_after_save: bool) -> Task<Message> {
        if self.saving {
            return Task::none();
        }
        self.recording_hotkey = false;

        let cfg = match self.form.to_config() {
            Ok(c) => c,
            Err(err) => {
                self.status = StatusNotice::Error(err);
                return Task::none();
            }
        };

        let snapshot = self.form.clone();
        let normalized_saved = SettingsForm::from_config(&cfg);

        self.saving = true;
        self.status = StatusNotice::Info("設定を保存しています...".to_string());

        let path = self.config_path.clone();
        let endpoint = self.endpoint.clone();
        Task::perform(
            async move {
                let outcome = ipc::save_and_reload(path, cfg, endpoint).await;
                (outcome, snapshot, normalized_saved)
            },
            move |(outcome, snapshot, normalized_saved)| Message::SaveFinished {
                outcome,
                close_after_save,
                snapshot,
                normalized_saved,
            },
        )
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(self)
    }
}

fn check_scan_dirs_task(dirs: Vec<String>) -> Task<Message> {
    if dirs.is_empty() {
        return Task::none();
    }
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                dirs.into_iter()
                    .map(|dir| {
                        let exists = scan_dir_exists(&dir);
                        (dir, exists)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        },
        Message::ScanDirsChecked,
    )
}

/// 設定ウィンドウを起動するエントリポイント。
pub fn run(config_path: Option<PathBuf>) -> Result<(), String> {
    iced::application("Kasumi 設定", SettingsApp::update, SettingsApp::view)
        .default_font(default_ui_font())
        .subscription(SettingsApp::subscription)
        .theme(SettingsApp::theme)
        .window(window::Settings {
            size: Size::new(SETTINGS_INITIAL_WIDTH, SETTINGS_INITIAL_HEIGHT),
            min_size: Some(Size::new(SETTINGS_MIN_WIDTH, SETTINGS_MIN_HEIGHT)),
            position: window::Position::Centered,
            visible: true,
            resizable: true,
            decorations: true,
            level: window::Level::Normal,
            exit_on_close_request: false,
            ..Default::default()
        })
        .run_with(move || SettingsApp::new(config_path))
        .map_err(|err| format!("設定ウィンドウの起動に失敗しました: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kasumi_core::Config;

    fn make_test_app() -> SettingsApp {
        let cfg = Config::default();
        let form = SettingsForm::from_config(&cfg);
        SettingsApp {
            config_path: PathBuf::from("/tmp/kasumi-test-config.toml"),
            endpoint: "test-endpoint".to_string(),
            active_category: SettingsCategory::General,
            saved_form: form.clone(),
            form,
            new_scan_dir_input: String::new(),
            new_excluded_app_input: String::new(),
            new_pinned_app_input: String::new(),
            scan_dir_exists: HashMap::new(),
            recording_hotkey: false,
            hotkey_capture_error: None,
            daemon_connected: None,
            daemon_hotkey_label: None,
            daemon_hotkey_conflict: false,
            daemon_is_scanning: false,
            status: StatusNotice::None,
            confirm_close: false,
            pending_close_window: None,
            pending_close_after_save: false,
            saving: false,
            rebuilding_index: false,
            picking_folder: false,
            system_is_light: false,
        }
    }

    #[test]
    fn save_finished_preserves_edits_made_during_save() {
        let mut app = make_test_app();
        // 保存開始時のフォーム（前後に空白あり → 正規化される想定）
        app.form.hotkey = "  Ctrl+Space  ".to_string();
        let snapshot = app.form.clone();
        let cfg = app.form.to_config().unwrap();
        let normalized_saved = SettingsForm::from_config(&cfg);
        assert_eq!(normalized_saved.hotkey, "Ctrl+Space");

        app.saving = true;
        // 保存中にユーザーが追加編集を行う
        let _ = app.update(Message::MaxResultsChanged(42));
        assert_ne!(app.form, snapshot);

        let outcome = SaveAndReloadOutcome {
            file_saved: true,
            backed_up_corrupt_file: false,
            save_error: None,
            reload: ReloadOutcome::DaemonNotRunning,
        };
        let _ = app.update(Message::SaveFinished {
            outcome,
            close_after_save: false,
            snapshot,
            normalized_saved: normalized_saved.clone(),
        });

        assert!(!app.saving);
        assert_eq!(app.saved_form, normalized_saved);
        // 保存中の編集は上書きされず保持され、未保存状態のままになる
        assert_eq!(app.form.max_results, 42);
        assert_eq!(app.form.hotkey, "  Ctrl+Space  ");
        assert!(app.is_dirty());
    }

    #[test]
    fn save_finished_applies_normalized_form_when_unedited_during_save() {
        let mut app = make_test_app();
        app.form.hotkey = "  Ctrl+Space  ".to_string();
        let snapshot = app.form.clone();
        let cfg = app.form.to_config().unwrap();
        let normalized_saved = SettingsForm::from_config(&cfg);

        app.saving = true;
        let outcome = SaveAndReloadOutcome {
            file_saved: true,
            backed_up_corrupt_file: false,
            save_error: None,
            reload: ReloadOutcome::DaemonNotRunning,
        };
        let _ = app.update(Message::SaveFinished {
            outcome,
            close_after_save: false,
            snapshot,
            normalized_saved: normalized_saved.clone(),
        });

        assert_eq!(app.saved_form, normalized_saved);
        assert_eq!(app.form, normalized_saved);
        assert!(!app.is_dirty());
    }

    #[test]
    fn form_edit_clears_transient_status_but_preserves_errors_and_warnings() {
        let mut app = make_test_app();
        app.status = StatusNotice::Success("保存しました".to_string());
        let _ = app.update(Message::AutostartToggled(true));
        assert_eq!(app.status, StatusNotice::None);

        app.status = StatusNotice::Info("情報".to_string());
        let _ = app.update(Message::HotkeyChanged("Alt+K".to_string()));
        assert_eq!(app.status, StatusNotice::None);

        app.status = StatusNotice::Warning("警告".to_string());
        let _ = app.update(Message::CheckUpdatesToggled(false));
        assert_eq!(app.status, StatusNotice::Warning("警告".to_string()));

        app.status = StatusNotice::Error("エラー".to_string());
        let _ = app.update(Message::ResetImeToggled(false));
        assert_eq!(app.status, StatusNotice::Error("エラー".to_string()));
    }

    #[test]
    fn duplicate_add_notifies_info_and_reset_clears_inputs() {
        let mut app = make_test_app();
        app.new_scan_dir_input = "/opt/tools".to_string();
        let _ = app.update(Message::AddScanDirManual);
        assert_eq!(app.form.extra_scan_dirs, vec!["/opt/tools"]);
        assert!(app.new_scan_dir_input.is_empty());

        // 重複追加で StatusNotice::Info がセットされる
        app.new_scan_dir_input = "/opt/tools".to_string();
        let _ = app.update(Message::AddScanDirManual);
        assert!(matches!(app.status, StatusNotice::Info(_)));

        app.new_excluded_app_input = "OneDrive*".to_string();
        let _ = app.update(Message::AddExcludedApp);
        app.new_excluded_app_input = "OneDrive*".to_string();
        let _ = app.update(Message::AddExcludedApp);
        assert!(matches!(app.status, StatusNotice::Info(_)));

        app.new_pinned_app_input = "Terminal".to_string();
        let _ = app.update(Message::AddPinnedApp);
        app.new_pinned_app_input = "Terminal".to_string();
        let _ = app.update(Message::AddPinnedApp);
        assert!(matches!(app.status, StatusNotice::Info(_)));

        // ResetChanges で new_*_input もクリアされる
        let _ = app.update(Message::ResetChanges);
        assert!(app.new_scan_dir_input.is_empty());
        assert!(app.new_excluded_app_input.is_empty());
        assert!(app.new_pinned_app_input.is_empty());
        assert!(!app.is_dirty());
    }

    #[test]
    fn scan_dir_cache_updates_and_ignores_removed_dirs() {
        let mut app = make_test_app();
        app.form.extra_scan_dirs = vec!["/exists".to_string(), "/removed".to_string()];

        // 削除されたパスに対する遅延チェック結果は無視される
        let _ = app.update(Message::RemoveScanDir(1));
        let _ = app.update(Message::ScanDirsChecked(vec![
            ("/exists".to_string(), true),
            ("/removed".to_string(), false),
        ]));

        assert_eq!(app.scan_dir_exists.get("/exists"), Some(&true));
        assert!(!app.scan_dir_exists.contains_key("/removed"));
    }

    #[test]
    fn close_requested_while_saving_defers_close() {
        let mut app = make_test_app();
        app.saving = true;
        let id = window::Id::unique();

        let _ = app.update(Message::CloseRequested(id));
        assert!(app.pending_close_after_save);
        assert_eq!(app.pending_close_window, Some(id));
        assert!(!app.confirm_close);
        assert!(matches!(app.status, StatusNotice::Info(_)));
    }
}
