use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{self, Key};
use iced::event;
use iced::widget::{button, column, container, image, row, scrollable, text, text_input, Space};
use iced::{window, Alignment, Element, Font, Length, Size, Subscription, Task, Theme};
use kasumi_core::ipc::{DaemonToUi, UiToDaemon};
use kasumi_core::model::{ExecuteOutcome, IconRef, SearchItem};
use kasumi_platform::WindowHelper;
use tokio::sync::mpsc;

use crate::icon_lru::IconLruCache;
use crate::ipc_client::{self, IpcEvent};
use crate::theme;

/// Fixed launcher window dimensions.
pub const WINDOW_WIDTH: f32 = 640.0;
pub const WINDOW_HEIGHT: f32 = 440.0;

/// Ignore transient `Unfocused` events immediately after showing the window
/// (e.g. during Win32 foreground handoff or hotkey modifier release).
const UNFOCUS_GRACE_PERIOD: Duration = Duration::from_millis(400);

/// Startup configuration passed into the Iced application.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub endpoint: String,
    pub ui_idle_timeout_secs: u64,
    pub icons_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub enum Message {
    Ipc(IpcEvent),
    QueryChanged(String),
    SelectNext,
    SelectPrev,
    ExecuteSelected,
    ExecuteIndex(usize),
    EscapePressed,
    WindowEvent(window::Id, window::Event),
    IdleTick,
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
    visible: bool,
    shown_at: Option<Instant>,
    hidden_since: Option<Instant>,
    tool_window_configured: bool,
    ui_idle_timeout_secs: u64,
    icon_cache: IconLruCache,
    icons_dir: PathBuf,
    window_helper: Arc<dyn WindowHelper>,
    window_id: Option<window::Id>,
    search_input_id: text_input::Id,
    results_scrollable_id: scrollable::Id,
}

/// Returns the platform-appropriate default UI font with Japanese glyph coverage.
///
/// On Windows 10/11, `"Yu Gothic UI"` is preinstalled and ensures Japanese text
/// renders cleanly without falling back to tofu (`□`) or Chinese glyph variants.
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

/// Creates a `text` widget with `Shaping::Advanced` enabled so CJK characters,
/// symbols, and Unicode glyphs always use full shaping and system font fallback.
fn ui_text<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(content).shaping(text::Shaping::Advanced)
}

/// Runs the Kasumi Iced UI application using the `tiny-skia` software renderer.
pub fn run(config: AppConfig) -> iced::Result {
    iced::application("Kasumi", KasumiApp::update, KasumiApp::view)
        .default_font(default_ui_font())
        .subscription(KasumiApp::subscription)
        .theme(KasumiApp::theme)
        .window(window::Settings {
            size: Size::new(WINDOW_WIDTH, WINDOW_HEIGHT),
            position: window::Position::Centered,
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
    fn new(config: AppConfig) -> (Self, Task<Message>) {
        let search_input_id = text_input::Id::unique();
        let results_scrollable_id = scrollable::Id::unique();
        let focus_task = text_input::focus(search_input_id.clone());

        let app = Self {
            endpoint: config.endpoint,
            ipc_tx: None,
            query: String::new(),
            seq: 0,
            results: Vec::new(),
            result_icons: Vec::new(),
            selected_index: 0,
            visible: true,
            shown_at: Some(Instant::now()),
            hidden_since: None,
            tool_window_configured: false,
            ui_idle_timeout_secs: config.ui_idle_timeout_secs,
            icon_cache: IconLruCache::default(),
            icons_dir: config.icons_dir,
            window_helper: kasumi_platform::default_window_helper(),
            window_id: None,
            search_input_id,
            results_scrollable_id,
        };

        (app, focus_task)
    }

    fn theme(&self) -> Theme {
        theme::kasumi_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let ipc_sub = ipc_client::subscription(self.endpoint.clone()).map(Message::Ipc);

        let window_sub = window::events().map(|(id, event)| Message::WindowEvent(id, event));

        let key_sub = event::listen_with(|ev, status, _id| match ev {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                ..
            }) => {
                if modifiers.control() {
                    let is_n = matches!(physical_key, Physical::Code(Code::KeyN))
                        || matches!(key, Key::Character(ref c) if c.as_ref().eq_ignore_ascii_case("n") || c.as_ref() == "\u{000e}");
                    if is_n {
                        return Some(Message::SelectNext);
                    }
                    let is_p = matches!(physical_key, Physical::Code(Code::KeyP))
                        || matches!(key, Key::Character(ref c) if c.as_ref().eq_ignore_ascii_case("p") || c.as_ref() == "\u{0010}");
                    if is_p {
                        return Some(Message::SelectPrev);
                    }
                }
                match key {
                    Key::Named(Named::ArrowDown) => Some(Message::SelectNext),
                    Key::Named(Named::ArrowUp) => Some(Message::SelectPrev),
                    Key::Named(Named::Escape) => Some(Message::EscapePressed),
                    // Only handle Enter here when text_input did not already capture & submit it.
                    Key::Named(Named::Enter) if status == event::Status::Ignored => {
                        Some(Message::ExecuteSelected)
                    }
                    _ => None,
                }
            }
            _ => None,
        });

        let mut subs = vec![ipc_sub, window_sub, key_sub];

        if !self.visible && self.ui_idle_timeout_secs > 0 {
            subs.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::IdleTick));
        }

        Subscription::batch(subs)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ipc(event) => self.handle_ipc_event(event),
            Message::QueryChanged(new_query) => {
                self.query = new_query;
                self.selected_index = 0;
                self.send_search();
                self.scroll_to_selected()
            }
            Message::SelectNext => {
                if self.visible && !self.results.is_empty() {
                    self.selected_index = (self.selected_index + 1) % self.results.len();
                    return self.scroll_to_selected();
                }
                Task::none()
            }
            Message::SelectPrev => {
                if self.visible && !self.results.is_empty() {
                    if self.selected_index == 0 {
                        self.selected_index = self.results.len() - 1;
                    } else {
                        self.selected_index -= 1;
                    }
                    return self.scroll_to_selected();
                }
                Task::none()
            }
            Message::ExecuteSelected => {
                if self.visible {
                    self.execute_item_at(self.selected_index);
                }
                Task::none()
            }
            Message::ExecuteIndex(idx) => {
                if self.visible {
                    self.selected_index = idx;
                    self.execute_item_at(idx);
                }
                Task::none()
            }
            Message::EscapePressed => {
                if self.visible {
                    self.hide_window()
                } else {
                    Task::none()
                }
            }
            Message::WindowEvent(id, event) => self.handle_window_event(id, event),
            Message::IdleTick => self.handle_idle_tick(),
            Message::NoOp => Task::none(),
        }
    }

    fn handle_ipc_event(&mut self, event: IpcEvent) -> Task<Message> {
        match event {
            IpcEvent::Connected(tx) => {
                self.ipc_tx = Some(tx);
                if self.visible {
                    self.send_search();
                }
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
            DaemonToUi::Show => self.show_window(),
            DaemonToUi::Hide => self.hide_window(),
            DaemonToUi::SearchResults { seq, items } => {
                // Discard stale search results from earlier queries.
                if seq != self.seq {
                    tracing::trace!(
                        "discarding stale search results (got seq={}, expected={})",
                        seq,
                        self.seq
                    );
                    return Task::none();
                }

                self.result_icons = items
                    .iter()
                    .map(|item| self.load_item_icon(item))
                    .collect();
                self.results = items;

                if self.results.is_empty() {
                    self.selected_index = 0;
                } else if self.selected_index >= self.results.len() {
                    self.selected_index = 0;
                }

                Task::none()
            }
            DaemonToUi::ExecuteResult { outcome } => match outcome {
                ExecuteOutcome::CloseWindow => self.hide_window(),
                ExecuteOutcome::KeepOpen => Task::none(),
                ExecuteOutcome::UpdateQuery(new_query) => {
                    self.query = new_query;
                    self.selected_index = 0;
                    self.send_search();
                    text_input::focus(self.search_input_id.clone())
                }
            },
            DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs,
            } => {
                self.ui_idle_timeout_secs = ui_idle_timeout_secs;
                Task::none()
            }
            DaemonToUi::Pong => Task::none(),
        }
    }

    fn handle_window_event(&mut self, id: window::Id, event: window::Event) -> Task<Message> {
        self.window_id = Some(id);

        match event {
            window::Event::Opened { .. } => {
                self.shown_at = Some(Instant::now());
                let needs_tool_window = !self.tool_window_configured;
                self.tool_window_configured = true;
                let helper = Arc::clone(&self.window_helper);
                let platform_task = window::run_with_handle(id, move |handle| {
                    let raw = handle.as_raw();
                    if needs_tool_window {
                        helper.configure_tool_window(raw);
                    }
                    helper.force_foreground(raw);
                    helper.turn_off_ime(raw);
                })
                .map(|_| Message::NoOp);

                Task::batch([
                    platform_task,
                    window::gain_focus(id),
                    text_input::focus(self.search_input_id.clone()),
                ])
            }
            window::Event::Unfocused => {
                if !self.visible {
                    return Task::none();
                }
                if let Some(shown_at) = self.shown_at {
                    if shown_at.elapsed() < UNFOCUS_GRACE_PERIOD {
                        tracing::debug!(
                            elapsed_ms = shown_at.elapsed().as_millis(),
                            "ignoring transient Unfocused within grace period"
                        );
                        return Task::none();
                    }
                }
                tracing::info!("kasumi-ui: hiding window on focus loss");
                self.hide_window()
            }
            window::Event::CloseRequested => self.hide_window(),
            _ => Task::none(),
        }
    }

    fn handle_idle_tick(&mut self) -> Task<Message> {
        if self.visible || self.ui_idle_timeout_secs == 0 {
            return Task::none();
        }

        if let Some(since) = self.hidden_since {
            if since.elapsed() >= Duration::from_secs(self.ui_idle_timeout_secs) {
                tracing::info!(
                    "kasumi-ui idle timeout reached ({}s), sending ShutdownNotice and exiting",
                    self.ui_idle_timeout_secs
                );
                self.send_ipc(UiToDaemon::ShutdownNotice);
                return iced::exit();
            }
        }

        Task::none()
    }

    fn show_window(&mut self) -> Task<Message> {
        self.visible = true;
        self.shown_at = Some(Instant::now());
        self.hidden_since = None;
        self.query.clear();
        self.selected_index = 0;
        self.send_search();

        tracing::info!("kasumi-ui: rendering launcher window (DaemonToUi::Show)");

        let helper = Arc::clone(&self.window_helper);
        let input_id = self.search_input_id.clone();
        let needs_tool_window = !self.tool_window_configured;
        self.tool_window_configured = true;

        self.with_window_id(move |id| {
            let helper = Arc::clone(&helper);
            let input_id = input_id.clone();
            window::change_mode(id, window::Mode::Windowed)
                .chain(
                    window::run_with_handle(id, move |handle| {
                        let raw = handle.as_raw();
                        if needs_tool_window {
                            helper.configure_tool_window(raw);
                        }
                        helper.force_foreground(raw);
                        helper.turn_off_ime(raw);
                    })
                    .map(|_| Message::NoOp),
                )
                .chain(window::gain_focus(id))
                .chain(text_input::focus(input_id))
        })
    }

    fn hide_window(&mut self) -> Task<Message> {
        if !self.visible {
            return Task::none();
        }

        self.visible = false;
        self.shown_at = None;
        self.hidden_since = Some(Instant::now());
        self.icon_cache.clear();
        self.result_icons.clear();
        self.send_ipc(UiToDaemon::WindowHidden);

        self.with_window_id(|id| window::change_mode(id, window::Mode::Hidden))
    }

    fn with_window_id<F>(&self, f: F) -> Task<Message>
    where
        F: Fn(window::Id) -> Task<Message> + Send + 'static,
    {
        if let Some(id) = self.window_id {
            f(id)
        } else {
            window::get_oldest().then(move |opt_id| match opt_id {
                Some(id) => f(id),
                None => Task::none(),
            })
        }
    }

    fn scroll_to_selected(&self) -> Task<Message> {
        let len = self.results.len();
        let y = if len <= 1 {
            0.0
        } else {
            (self.selected_index as f32 / (len - 1) as f32).clamp(0.0, 1.0)
        };
        scrollable::snap_to(
            self.results_scrollable_id.clone(),
            scrollable::RelativeOffset { x: 0.0, y },
        )
    }

    fn send_search(&mut self) {
        self.seq = self.seq.wrapping_add(1);
        let msg = UiToDaemon::Search {
            seq: self.seq,
            query: self.query.clone(),
        };
        self.send_ipc(msg);
    }

    fn execute_item_at(&self, index: usize) {
        let Some(item) = self.results.get(index) else {
            return;
        };
        let Some(action) = item.actions.first() else {
            return;
        };

        self.send_ipc(UiToDaemon::Execute {
            item_id: item.id.clone(),
            action_id: action.id.clone(),
        });
    }

    fn send_ipc(&self, msg: UiToDaemon) {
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

    fn view(&self) -> Element<'_, Message> {
        let search_bar = text_input("Search applications...", &self.query)
            .id(self.search_input_id.clone())
            .on_input(Message::QueryChanged)
            .on_submit(Message::ExecuteSelected)
            .padding([12, 16])
            .size(18)
            .width(Length::Fill)
            .style(theme::search_input);

        let divider = container(Space::with_height(1))
            .width(Length::Fill)
            .style(theme::divider);

        let results_view: Element<'_, Message> = if self.results.is_empty() {
            let empty_label = if self.query.trim().is_empty() {
                "Type to search..."
            } else {
                "No matching results"
            };
            container(ui_text(empty_label).size(14).color(theme::TEXT_MUTED))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
        } else {
            let mut list = column![].spacing(4).padding([4, 0]);

            for (idx, item) in self.results.iter().enumerate() {
                let is_selected = idx == self.selected_index;
                let icon_handle = self.result_icons.get(idx).and_then(|opt| opt.as_ref());

                let icon_widget: Element<'_, Message> = if let Some(handle) = icon_handle {
                    image(handle.clone())
                        .width(28)
                        .height(28)
                        .into()
                } else {
                    let initial = item
                        .title
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_else(|| "?".to_string());
                    container(ui_text(initial).size(13).color(theme::ACCENT))
                        .width(28)
                        .height(28)
                        .center_x(28)
                        .center_y(28)
                        .style(theme::icon_placeholder)
                        .into()
                };

                let mut text_col = column![ui_text(&item.title).size(15).color(theme::TEXT_PRIMARY)]
                    .spacing(2)
                    .width(Length::Fill);

                if let Some(subtitle) = &item.subtitle {
                    if !subtitle.is_empty() {
                        text_col = text_col.push(
                            ui_text(subtitle).size(11).color(theme::TEXT_SECONDARY),
                        );
                    }
                }

                let action_hint: Element<'_, Message> = if is_selected {
                    if let Some(action) = item.actions.first() {
                        ui_text(&action.label).size(11).color(theme::ACCENT).into()
                    } else {
                        Space::with_width(0).into()
                    }
                } else {
                    Space::with_width(0).into()
                };

                let row_content = row![icon_widget, text_col, action_hint]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .width(Length::Fill);

                let row_button = button(row_content)
                    .width(Length::Fill)
                    .padding([8, 12])
                    .style(theme::result_row(is_selected))
                    .on_press(Message::ExecuteIndex(idx));

                list = list.push(row_button);
            }

            scrollable(list)
                .id(self.results_scrollable_id.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new()
                        .width(6)
                        .scroller_width(6)
                        .margin(2)
                        .spacing(8),
                ))
                .style(theme::result_scrollable)
                .into()
        };

        let footer = row![
            ui_text("↑/↓ or Ctrl+P/N: Move").size(11).color(theme::TEXT_MUTED),
            Space::with_width(Length::Fill),
            ui_text("Enter: Launch  •  Esc: Hide")
                .size(11)
                .color(theme::TEXT_MUTED),
        ]
        .padding([6, 4])
        .align_y(Alignment::Center);

        let content = column![search_bar, divider, results_view, footer]
            .spacing(10)
            .padding(14)
            .width(Length::Fill)
            .height(Length::Fill);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::root_container)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ui_font_matches_platform() {
        let font = default_ui_font();
        #[cfg(target_os = "windows")]
        assert_eq!(font, Font::with_name("Yu Gothic UI"));
        #[cfg(target_os = "macos")]
        assert_eq!(font, Font::with_name("Hiragino Sans"));
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        assert_eq!(font, Font::DEFAULT);
    }
}
