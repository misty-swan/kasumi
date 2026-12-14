#[path = "app_input.rs"]
mod app_input;
#[path = "app_render.rs"]
mod app_render;
#[path = "app_view.rs"]
mod app_view;
#[path = "app_window.rs"]
mod app_window;
#[cfg(test)]
#[path = "app_tests.rs"]
mod app_tests;

pub use app_view::{compute_minimal_scroll_offset, step_index, truncate_middle};

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::event;
use iced::keyboard::{self, Key, Modifiers};
use iced::widget::{image, scrollable, text_input};
use iced::{window, Font, Size, Subscription, Task, Theme};
use kasumi_core::ipc::{DaemonToUi, UiToDaemon};
use kasumi_core::model::{ExecuteOutcome, IconRef, MonitorPolicy, SearchItem};
use kasumi_platform::WindowHelper;
use tokio::sync::mpsc;

use crate::icon_lru::IconLruCache;
use crate::ipc_client::{self, IpcEvent};
use crate::theme;

/// Fixed launcher window dimensions.
pub const WINDOW_WIDTH: f32 = 640.0;
pub const WINDOW_HEIGHT: f32 = 440.0;

pub(self) const UNFOCUS_GRACE_PERIOD: Duration = Duration::from_millis(400);
pub(self) const FOCUS_IME_RESET_WINDOW: Duration = Duration::from_millis(500);
pub(self) const IME_COMMIT_GRACE: Duration = Duration::from_millis(50);
pub(self) const HOT_ICON_RETENTION: usize = 16;
pub(self) const PAGE_STEP: usize = 6;
pub(self) const SUBTITLE_MAX_CHARS: usize = 60;

pub(self) const LIST_PAD_Y: f32 = 4.0;
pub(self) const ROW_HEIGHT: f32 = 52.0;
pub(self) const ROW_SPACING: f32 = 4.0;
pub(self) const ACTION_MENU_PAD_Y: f32 = 6.0;
pub(self) const ACTION_ROW_HEIGHT: f32 = 30.0;
pub(self) const ACTION_ROW_SPACING: f32 = 2.0;
const DEFAULT_VIEWPORT_HEIGHT: f32 = 310.0;

/// Startup configuration passed into the Iced application.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub endpoint: String,
    pub ui_trim_after_secs: u64,
    pub ui_idle_timeout_secs: u64,
    pub icons_dir: PathBuf,
    pub reset_ime_on_show: bool,
    pub monitor_policy: MonitorPolicy,
    pub start_hidden: bool,
}

#[derive(Debug, Clone)]
pub enum Message {
    Ipc(IpcEvent),
    QueryChanged(String),
    KeyboardEvent(keyboard::Event, event::Status),
    ExecuteIndex(usize),
    ExecuteActionAt {
        item_index: usize,
        action_index: usize,
    },
    ResultsScrolled(scrollable::Viewport),
    WindowEvent(window::Id, window::Event),
    VerifyForegroundAfterGrace(u64),
    ForegroundVerified(u64, bool),
    IdleTrim(u64),
    IdleShutdown(u64),
    NoOp,
}

pub struct KasumiApp {
    endpoint: String,
    ipc_tx: Option<mpsc::UnboundedSender<UiToDaemon>>,
    query: String,
    seq: u64,
    results: Vec<SearchItem>,
    result_icons: Vec<Option<image::Handle>>,
    selected_index: usize,
    action_menu_index: Option<usize>,
    error_message: Option<String>,
    visible: bool,
    show_generation: u64,
    shown_at: Option<Instant>,
    hidden_since: Option<Instant>,
    tool_window_configured: bool,
    ui_trim_after_secs: u64,
    ui_idle_timeout_secs: u64,
    idle_generation: u64,
    idle_task_handles: Vec<iced::task::Handle>,
    working_set_trimmed: bool,
    reset_ime_on_show: bool,
    monitor_policy: MonitorPolicy,
    ime_composing: bool,
    last_ime_commit_at: Option<Instant>,
    held_key: Option<Key>,
    current_modifiers: Modifiers,
    viewport_offset_y: f32,
    viewport_height: f32,
    icon_cache: IconLruCache,
    icons_dir: PathBuf,
    window_helper: Arc<dyn WindowHelper>,
    window_id: Option<window::Id>,
    search_input_id: text_input::Id,
    results_scrollable_id: scrollable::Id,

    pub(crate) theme_pref: kasumi_core::ThemePreference,
    pub(crate) is_light_theme: bool,
}

/// Returns the platform-appropriate default UI font with Japanese glyph coverage.
pub fn default_ui_font() -> Font {
    #[cfg(target_os = "windows")]
    {
        Font::with_name("Yu Gothic UI")
    }
    #[cfg(target_os = "macos")]
    {
        Font::with_name("Hiragino Sans")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Font::DEFAULT
    }
}

/// Runs the Kasumi Iced UI application using the `tiny-skia` software renderer.
pub fn run(config: AppConfig) -> iced::Result {
    let initial_visible = !config.start_hidden;

    iced::application("Kasumi", KasumiApp::update, KasumiApp::view)
        .default_font(default_ui_font())
        .subscription(KasumiApp::subscription)
        .theme(KasumiApp::theme)
        .window(window::Settings {
            size: Size::new(WINDOW_WIDTH, WINDOW_HEIGHT),
            position: window::Position::Centered,
            visible: initial_visible,
            resizable: false,
            decorations: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            #[cfg(windows)]
            platform_specific: window::settings::PlatformSpecific {
                skip_taskbar: true,
                ..Default::default()
            },
            ..window::Settings::default()
        })
        .run_with(move || KasumiApp::new(config))
}

impl KasumiApp {
    pub(self) fn new(config: AppConfig) -> (Self, Task<Message>) {
        let search_input_id = text_input::Id::unique();
        let results_scrollable_id = scrollable::Id::unique();
        let visible = !config.start_hidden;
        let now = Instant::now();

        let mut app = Self {
            endpoint: config.endpoint,
            ipc_tx: None,
            query: String::new(),
            seq: 0,
            results: Vec::new(),
            result_icons: Vec::new(),
            selected_index: 0,
            action_menu_index: None,
            error_message: None,
            visible,
            show_generation: 1,
            shown_at: if visible { Some(now) } else { None },
            hidden_since: if visible { None } else { Some(now) },
            tool_window_configured: false,
            ui_trim_after_secs: config.ui_trim_after_secs,
            ui_idle_timeout_secs: config.ui_idle_timeout_secs,
            idle_generation: 0,
            idle_task_handles: Vec::new(),
            working_set_trimmed: false,
            reset_ime_on_show: config.reset_ime_on_show,
            monitor_policy: config.monitor_policy,
            ime_composing: false,
            last_ime_commit_at: None,
            held_key: None,
            current_modifiers: Modifiers::default(),
            viewport_offset_y: 0.0,
            viewport_height: DEFAULT_VIEWPORT_HEIGHT,
            icon_cache: IconLruCache::default(),
            icons_dir: config.icons_dir,
            window_helper: kasumi_platform::default_window_helper(),
            window_id: None,
            search_input_id,
            results_scrollable_id,
            theme_pref: kasumi_core::ThemePreference::Dark,
            is_light_theme: false,
        };

        let init_task = if visible {
            text_input::focus(app.search_input_id.clone())
        } else {
            app.schedule_idle_tasks()
        };

        (app, init_task)
    }

    pub fn theme(&self) -> Theme {
        theme::kasumi_theme_for(self.is_light_theme)
    }

    fn subscription(&self) -> Subscription<Message> {
        let ipc_sub = ipc_client::subscription(self.endpoint.clone()).map(Message::Ipc);
        let window_sub = event::listen_with(|ev, _status, id| match ev {
            iced::Event::Window(
                win_ev @ (window::Event::Opened { .. }
                | window::Event::Focused
                | window::Event::Unfocused
                | window::Event::CloseRequested),
            ) => Some(Message::WindowEvent(id, win_ev)),
            _ => None,
        });
        let mut subs = vec![ipc_sub, window_sub];
        if self.visible {
            subs.push(event::listen_with(|ev, status, _id| match ev {
                iced::Event::Keyboard(kb_ev) => Some(Message::KeyboardEvent(kb_ev, status)),
                _ => None,
            }));
        }
        Subscription::batch(subs)
    }

    pub(self) fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ipc(event) => self.handle_ipc_event(event),
            Message::QueryChanged(new_query) => self.handle_query_changed(new_query),
            Message::KeyboardEvent(kb_ev, status) => self.handle_keyboard_event(kb_ev, status),
            Message::ExecuteIndex(idx) => {
                if self.visible && idx < self.results.len() {
                    self.selected_index = idx;
                    self.action_menu_index = None;
                    self.execute_primary_at(idx);
                }
                Task::none()
            }
            Message::ExecuteActionAt {
                item_index,
                action_index,
            } => {
                if self.visible {
                    self.selected_index = item_index;
                    self.action_menu_index = None;
                    self.execute_action_index(item_index, action_index);
                }
                Task::none()
            }
            Message::ResultsScrolled(viewport) => {
                self.viewport_offset_y = viewport.absolute_offset().y;
                let h = viewport.bounds().height;
                if h > 0.0 {
                    self.viewport_height = h;
                }
                Task::none()
            }
            Message::WindowEvent(id, event) => self.handle_window_event(id, event),
            Message::VerifyForegroundAfterGrace(gen) => self.verify_foreground_after_grace(gen),
            Message::ForegroundVerified(gen, is_fg) => {
                if self.visible && gen == self.show_generation && !is_fg {
                    tracing::info!("kasumi-ui: hiding window after grace-period foreground check");
                    return self.hide_window();
                }
                Task::none()
            }
            Message::IdleTrim(gen) => self.handle_idle_trim(gen),
            Message::IdleShutdown(gen) => self.handle_idle_shutdown(gen),
            Message::NoOp => Task::none(),
        }
    }

    fn handle_ipc_event(&mut self, event: IpcEvent) -> Task<Message> {
        match event {
            IpcEvent::Connected(tx) => {
                self.ipc_tx = Some(tx);
                self.send_search();
                Task::none()
            }
            IpcEvent::Disconnected => {
                self.ipc_tx = None;
                Task::none()
            }
            IpcEvent::Message(msg) => self.handle_daemon_message(msg),
        }
    }

    fn handle_daemon_message(&mut self, msg: DaemonToUi) -> Task<Message> {
        match msg {
            DaemonToUi::Refocus => self.refocus_window(),
            DaemonToUi::Quit => iced::exit(),
            DaemonToUi::Show => self.show_window(),
            DaemonToUi::Hide => self.hide_window(),
            DaemonToUi::SearchResults { seq, items } => {
                if seq != self.seq {
                    return Task::none();
                }
                self.result_icons = items.iter().map(|item| self.load_item_icon(item)).collect();
                self.results = items;

                if self.results.is_empty() || self.selected_index >= self.results.len() {
                    self.selected_index = 0;
                    self.action_menu_index = None;
                } else if let Some(act_idx) = self.action_menu_index {
                    let act_len = self.results[self.selected_index].actions.len();
                    if act_len < 2 || act_idx >= act_len {
                        self.action_menu_index = None;
                    }
                }
                Task::none()
            }
            DaemonToUi::ExecuteResult { outcome } => match outcome {
                ExecuteOutcome::CloseWindow => self.hide_window(),
                ExecuteOutcome::KeepOpen => Task::none(),
                ExecuteOutcome::UpdateQuery(new_query) => {
                    self.query = new_query;
                    self.selected_index = 0;
                    self.action_menu_index = None;
                    self.error_message = None;
                    self.send_search();
                    Task::batch([
                        Task::batch([text_input::focus(self.search_input_id.clone()), text_input::move_cursor_to_end(self.search_input_id.clone())]),
                        self.reset_scroll_to_top(),
                    ])
                }
            },
            DaemonToUi::ExecuteError { message } => {
                self.error_message = Some(message);
                Task::none()
            }
            DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs,
                reset_ime_on_show,
                monitor_policy,
                theme,
                ui_trim_after_secs,
            } => {
                self.theme_pref = theme;
                self.is_light_theme = match theme {
                    kasumi_core::ThemePreference::Dark => false,
                    kasumi_core::ThemePreference::Light => true,
                    kasumi_core::ThemePreference::System => {
                        self.window_helper.is_system_light_theme().unwrap_or(false)
                    }
                };
                self.window_helper.sync_window_theme(self.is_light_theme);
                let old_trim_after_secs = self.ui_trim_after_secs;
                let old_idle_timeout_secs = self.ui_idle_timeout_secs;
                let idle_config_changed = old_idle_timeout_secs != ui_idle_timeout_secs
                    || old_trim_after_secs != ui_trim_after_secs;
                if idle_config_changed {
                    tracing::info!(
                        old_trim_after_secs,
                        new_trim_after_secs = ui_trim_after_secs,
                        old_idle_timeout_secs,
                        new_idle_timeout_secs = ui_idle_timeout_secs,
                        visible = self.visible,
                        "kasumi-ui: idle config updated via ConfigUpdated"
                    );
                }
                self.ui_idle_timeout_secs = ui_idle_timeout_secs;
                self.ui_trim_after_secs = ui_trim_after_secs;
                self.reset_ime_on_show = reset_ime_on_show;
                self.monitor_policy = monitor_policy;
                if !self.visible && idle_config_changed {
                    self.schedule_idle_tasks()
                } else {
                    Task::none()
                }
            }
            DaemonToUi::Pong
            | DaemonToUi::ConfigReloadResult { .. }
            | DaemonToUi::DaemonStatus { .. } => Task::none(),
        }
    }

    pub(self) fn send_search(&mut self) {
        self.seq = self.seq.wrapping_add(1);
        let msg = UiToDaemon::Search {
            seq: self.seq,
            query: self.query.clone(),
        };
        self.send_ipc(msg);
    }

    pub(self) fn execute_primary_at(&mut self, index: usize) {
        let Some((item_id, action_id)) = self.results.get(index).and_then(|item| {
            item.actions
                .first()
                .map(|act| (item.id.clone(), act.id.clone()))
        }) else {
            return;
        };
        self.send_execute(item_id, action_id);
    }

    pub(self) fn execute_action_index(&mut self, item_index: usize, action_index: usize) {
        let Some((item_id, action_id)) = self.results.get(item_index).and_then(|item| {
            item.actions
                .get(action_index)
                .map(|act| (item.id.clone(), act.id.clone()))
        }) else {
            return;
        };
        self.send_execute(item_id, action_id);
    }

    pub(self) fn execute_named_action(&mut self, item_index: usize, candidate_ids: &[&str]) {
        let Some(item) = self.results.get(item_index) else {
            return;
        };
        let found = candidate_ids
            .iter()
            .find_map(|wanted| item.actions.iter().find(|a| a.id == *wanted))
            .map(|a| (item.id.clone(), a.id.clone()));
        if let Some((item_id, action_id)) = found {
            self.send_execute(item_id, action_id);
        }
    }

    fn send_execute(&mut self, item_id: String, action_id: String) {
        self.error_message = None;
        self.send_ipc(UiToDaemon::Execute {
            item_id,
            action_id,
            query: self.query.clone(),
        });
    }

    pub(self) fn send_ipc(&self, msg: UiToDaemon) {
        if let Some(tx) = &self.ipc_tx {
            if let Err(err) = tx.send(msg) {
                tracing::warn!("failed to enqueue IPC message: {}", err);
            }
        }
    }

    fn load_item_icon(&mut self, item: &SearchItem) -> Option<image::Handle> {
        let path = match item.icon.as_ref()? {
            IconRef::CachePath(p) => p.clone(),
            IconRef::CacheKey(key) => self.icons_dir.join(format!("{key}.png")),
        };
        self.icon_cache.get_or_load(&path)
    }
}
