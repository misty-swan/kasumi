//! Kasumi 設定ウィンドウ（`kasumi --settings`）。
//!
//! Iced 0.13 (`tiny-skia`) による 2 ペイン構成の独立設定 GUI。

pub mod hotkey;
pub mod ipc;
pub mod state;
pub mod view;

use std::path::PathBuf;

use iced::{event, keyboard, window, Element, Event, Size, Subscription, Task, Theme};
use kasumi_core::{MonitorPolicy, ThemePreference};

use crate::app::default_ui_font;
use crate::settings::hotkey::{key_event_to_hotkey, HotkeyCapture};
use crate::settings::ipc::{
    DaemonStatusOutcome, RebuildIndexOutcome, ReloadOutcome, SaveAndReloadOutcome,
};
use crate::settings::state::{
    KeyValueRow, MemoryPreset, SettingsCategory, SettingsForm, StatusNotice, WebUrlPreset,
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
    pub(crate) recording_hotkey: bool,
    pub(crate) hotkey_capture_error: Option<String>,
    pub(crate) daemon_connected: Option<bool>,
    pub(crate) daemon_hotkey_label: Option<String>,
    pub(crate) daemon_hotkey_conflict: bool,
    pub(crate) daemon_is_scanning: bool,
    pub(crate) status: StatusNotice,
    pub(crate) confirm_close: bool,
    pub(crate) pending_close_window: Option<window::Id>,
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
            recording_hotkey: false,
            hotkey_capture_error: None,
            daemon_connected: None,
            daemon_hotkey_label: None,
            daemon_hotkey_conflict: false,
            daemon_is_scanning: false,
            status,
            confirm_close: false,
            pending_close_window: None,
            saving: false,
            rebuilding_index: false,
            picking_folder: false,
            system_is_light,
        };

        let init_task = Task::perform(
            ipc::fetch_daemon_status(endpoint),
            Message::DaemonStatusLoaded,
        );

        (app, init_task)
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
                self.confirm_close = false;
                Task::none()
            }
            Message::ApplyHotkeyPreset(preset) => {
                self.form.hotkey = preset.to_string();
                self.recording_hotkey = false;
                self.hotkey_capture_error = None;
                self.confirm_close = false;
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
                        self.confirm_close = false;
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
                self.confirm_close = false;
                Task::none()
            }
            Message::CheckUpdatesToggled(v) => {
                self.form.check_updates = v;
                self.confirm_close = false;
                Task::none()
            }
            Message::ResetImeToggled(v) => {
                self.form.reset_ime_on_show = v;
                self.confirm_close = false;
                Task::none()
            }
            Message::ApplyMemoryPreset(preset) => {
                self.form.apply_memory_preset(preset);
                self.confirm_close = false;
                Task::none()
            }
            Message::UiTrimInputChanged(val) => {
                self.form.ui_trim_after_secs_input = val;
                self.confirm_close = false;
                Task::none()
            }
            Message::UiIdleInputChanged(val) => {
                self.form.ui_idle_timeout_secs_input = val;
                self.confirm_close = false;
                Task::none()
            }

            // --- カテゴリ 2: 外観・表示 ---
            Message::ThemeSelected(pref) => {
                self.form.theme = pref;
                self.confirm_close = false;
                Task::none()
            }
            Message::MonitorPolicySelected(policy) => {
                self.form.monitor_policy = policy;
                self.confirm_close = false;
                Task::none()
            }
            Message::MaxResultsChanged(v) => {
                self.form.max_results = (v as usize).clamp(1, 100);
                self.confirm_close = false;
                Task::none()
            }

            // --- カテゴリ 3: アプリ・検索 ---
            Message::NewScanDirInputChanged(val) => {
                self.new_scan_dir_input = val;
                Task::none()
            }
            Message::AddScanDirManual => {
                let raw = self.new_scan_dir_input.clone();
                if self.form.add_scan_dir(&raw) {
                    self.new_scan_dir_input.clear();
                    self.confirm_close = false;
                }
                Task::none()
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
                        if self.form.add_scan_dir(&s) {
                            self.confirm_close = false;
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
                    self.form.extra_scan_dirs.remove(idx);
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::NewExcludedAppInputChanged(val) => {
                self.new_excluded_app_input = val;
                Task::none()
            }
            Message::AddExcludedApp => {
                let raw = self.new_excluded_app_input.clone();
                if self.form.add_excluded_app(&raw) {
                    self.new_excluded_app_input.clear();
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::RemoveExcludedApp(idx) => {
                if idx < self.form.excluded_apps.len() {
                    self.form.excluded_apps.remove(idx);
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::NewPinnedAppInputChanged(val) => {
                self.new_pinned_app_input = val;
                Task::none()
            }
            Message::AddPinnedApp => {
                let raw = self.new_pinned_app_input.clone();
                if self.form.add_pinned_app(&raw) {
                    self.new_pinned_app_input.clear();
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::MovePinnedUp(idx) => {
                self.form.move_pinned_up(idx);
                self.confirm_close = false;
                Task::none()
            }
            Message::MovePinnedDown(idx) => {
                self.form.move_pinned_down(idx);
                self.confirm_close = false;
                Task::none()
            }
            Message::RemovePinnedApp(idx) => {
                if idx < self.form.pinned_apps.len() {
                    self.form.pinned_apps.remove(idx);
                    self.confirm_close = false;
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
                self.confirm_close = false;
                Task::none()
            }
            Message::AliasKeyChanged(idx, val) => {
                if let Some(row) = self.form.aliases.get_mut(idx) {
                    row.key = val;
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::AliasValueChanged(idx, val) => {
                if let Some(row) = self.form.aliases.get_mut(idx) {
                    row.value = val;
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::RemoveAliasRow(idx) => {
                if idx < self.form.aliases.len() {
                    self.form.aliases.remove(idx);
                    self.confirm_close = false;
                }
                Task::none()
            }

            // --- カテゴリ 5: Web 検索 ---
            Message::WebFallbackToggled(v) => {
                self.form.web_fallback = v;
                self.confirm_close = false;
                Task::none()
            }
            Message::DefaultWebUrlChanged(val) => {
                self.form.default_web_url = val;
                self.confirm_close = false;
                Task::none()
            }
            Message::ApplyWebUrlPreset(preset) => {
                self.form.apply_web_url_preset(preset);
                self.confirm_close = false;
                Task::none()
            }
            Message::AddWebEngineRow => {
                self.form.web_engines.push(KeyValueRow::new("", ""));
                self.confirm_close = false;
                Task::none()
            }
            Message::WebEngineKeyChanged(idx, val) => {
                if let Some(row) = self.form.web_engines.get_mut(idx) {
                    row.key = val;
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::WebEngineValueChanged(idx, val) => {
                if let Some(row) = self.form.web_engines.get_mut(idx) {
                    row.value = val;
                    self.confirm_close = false;
                }
                Task::none()
            }
            Message::RemoveWebEngineRow(idx) => {
                if idx < self.form.web_engines.len() {
                    self.form.web_engines.remove(idx);
                    self.confirm_close = false;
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
                self.recording_hotkey = false;
                self.hotkey_capture_error = None;
                self.confirm_close = false;
                self.status = StatusNotice::Info("未保存の変更を元に戻しました".to_string());
                Task::none()
            }
            Message::ApplySave => self.start_save(false),
            Message::SaveAndClose => self.start_save(true),
            Message::SaveFinished {
                outcome,
                close_after_save,
            } => {
                self.saving = false;
                if !outcome.file_saved {
                    self.status = StatusNotice::Error(
                        outcome
                            .save_error
                            .unwrap_or_else(|| "設定の保存に失敗しました".to_string()),
                    );
                    return Task::none();
                }

                // 保存成功後はフォームの正規化済み状態を saved_form として同期
                if let Ok(sanitized_cfg) = self.form.to_config() {
                    let normalized_form = SettingsForm::from_config(&sanitized_cfg);
                    self.form = normalized_form.clone();
                    self.saved_form = normalized_form;
                } else {
                    self.saved_form = self.form.clone();
                }
                self.confirm_close = false;

                let backup_note = if outcome.backed_up_corrupt_file {
                    "（破損した旧ファイルは .bak に退避しました）"
                } else {
                    ""
                };

                let mut should_close = close_after_save;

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
                            let detail = error
                                .map(|e| format!(" ({e})"))
                                .unwrap_or_default();
                            self.status = StatusNotice::Warning(format!(
                                "設定を保存しましたが、ホットキー `{hotkey_label}` が他アプリと競合しています{detail}{backup_note}"
                            ));
                        } else if !ok {
                            should_close = false;
                            let detail = error.unwrap_or_else(|| "デーモン反映時にエラーが発生しました".to_string());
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
                    window::get_latest().and_then(window::close)
                } else {
                    Task::none()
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
                if self.is_dirty() {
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

        self.saving = true;
        self.status = StatusNotice::Info("設定を保存しています...".to_string());

        let path = self.config_path.clone();
        let endpoint = self.endpoint.clone();
        Task::perform(
            ipc::save_and_reload(path, cfg, endpoint),
            move |outcome| Message::SaveFinished {
                outcome,
                close_after_save,
            },
        )
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(self)
    }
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
