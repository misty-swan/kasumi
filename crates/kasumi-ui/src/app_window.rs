use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::keyboard::Modifiers;
use iced::widget::scrollable;
use iced::{window, Task};
use kasumi_core::ipc::UiToDaemon;

use super::app_view::{build_activation_chain, compute_minimal_scroll_offset};
use super::{
    KasumiApp, Message, FOCUS_IME_RESET_WINDOW, HOT_ICON_RETENTION, UNFOCUS_GRACE_PERIOD,
};

pub(crate) fn compute_idle_schedule(
    ui_trim_after_secs: u64,
    ui_idle_timeout_secs: u64,
    working_set_trimmed: bool,
    elapsed: Duration,
) -> (Option<Duration>, Option<Duration>) {
    let skip_trim = ui_idle_timeout_secs > 0 && ui_trim_after_secs >= ui_idle_timeout_secs;
    let trim_delay = if ui_trim_after_secs > 0 && !working_set_trimmed && !skip_trim {
        Some(Duration::from_secs(ui_trim_after_secs).saturating_sub(elapsed))
    } else {
        None
    };
    let shutdown_delay = if ui_idle_timeout_secs > 0 {
        Some(Duration::from_secs(ui_idle_timeout_secs).saturating_sub(elapsed))
    } else {
        None
    };
    (trim_delay, shutdown_delay)
}

impl KasumiApp {
    pub(super) fn handle_window_event(
        &mut self,
        id: window::Id,
        event: window::Event,
    ) -> Task<Message> {
        self.window_id = Some(id);

        match event {
            window::Event::Opened { .. } => {
                if !self.visible {
                    if !self.tool_window_configured {
                        self.tool_window_configured = true;
                        let helper = Arc::clone(&self.window_helper);
                        return window::run_with_handle(id, move |handle| {
                            helper.configure_tool_window(handle.as_raw());
                        })
                        .map(|_| Message::NoOp);
                    }
                    return Task::none();
                }

                self.shown_at = Some(Instant::now());
                self.activate_window_sequence(id)
            }
            window::Event::Focused => {
                if self.visible
                    && self.reset_ime_on_show
                    && self
                        .shown_at
                        .is_some_and(|t| t.elapsed() <= FOCUS_IME_RESET_WINDOW)
                {
                    let helper = Arc::clone(&self.window_helper);
                    return window::run_with_handle(id, move |handle| {
                        helper.turn_off_ime(handle.as_raw());
                    })
                    .map(|_| Message::NoOp);
                }
                Task::none()
            }
            window::Event::Unfocused => {
                self.held_key = None;
                self.current_modifiers = Modifiers::default();
                self.ime_composing = false;

                if !self.visible {
                    return Task::none();
                }
                if let Some(shown_at) = self.shown_at {
                    let elapsed = shown_at.elapsed();
                    if elapsed < UNFOCUS_GRACE_PERIOD {
                        let remaining = UNFOCUS_GRACE_PERIOD.saturating_sub(elapsed);
                        let gen = self.show_generation;
                        tracing::debug!(
                            elapsed_ms = elapsed.as_millis(),
                            "scheduling post-grace foreground check after transient Unfocused"
                        );
                        return Task::perform(tokio::time::sleep(remaining), move |_| {
                            Message::VerifyForegroundAfterGrace(gen)
                        });
                    }
                }
                tracing::info!("kasumi-ui: hiding window on focus loss");
                self.hide_window()
            }
            window::Event::CloseRequested => self.hide_window(),
            _ => Task::none(),
        }
    }

    pub(super) fn verify_foreground_after_grace(&self, gen: u64) -> Task<Message> {
        if !self.visible || gen != self.show_generation {
            return Task::none();
        }
        let helper = Arc::clone(&self.window_helper);
        self.with_window_id(move |id| {
            let helper = Arc::clone(&helper);
            window::run_with_handle(id, move |handle| {
                helper.is_window_foreground(handle.as_raw())
            })
            .map(move |is_fg| Message::ForegroundVerified(gen, is_fg))
        })
    }

    fn activate_window_sequence(&mut self, id: window::Id) -> Task<Message> {
        let needs_tool_window = !self.tool_window_configured;
        self.tool_window_configured = true;
        let policy = self.monitor_policy;
        let reset_ime = self.reset_ime_on_show;
        let helper = Arc::clone(&self.window_helper);
        let helper_ime = Arc::clone(&self.window_helper);
        let input_id = self.search_input_id.clone();

        build_activation_chain(
            id,
            helper,
            helper_ime,
            input_id,
            needs_tool_window,
            policy,
            reset_ime,
        )
    }

    pub(super) fn abort_idle_tasks(&mut self) {
        for handle in self.idle_task_handles.drain(..) {
            handle.abort();
        }
    }

    pub(super) fn schedule_idle_tasks(&mut self) -> Task<Message> {
        self.abort_idle_tasks();
        self.idle_generation = self.idle_generation.wrapping_add(1);
        let gen = self.idle_generation;

        if self.visible {
            return Task::none();
        }

        let elapsed = self
            .hidden_since
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO);
        let (trim_delay, shutdown_delay) = compute_idle_schedule(
            self.ui_trim_after_secs,
            self.ui_idle_timeout_secs,
            self.working_set_trimmed,
            elapsed,
        );

        tracing::debug!(
            gen,
            ?trim_delay,
            ?shutdown_delay,
            "kasumi-ui: scheduled idle tasks"
        );

        let mut tasks = Vec::new();
        if let Some(delay) = trim_delay {
            let (task, handle) = Task::perform(
                async move {
                    tokio::time::sleep(delay).await;
                    gen
                },
                Message::IdleTrim,
            )
            .abortable();
            self.idle_task_handles.push(handle);
            tasks.push(task);
        }

        if let Some(delay) = shutdown_delay {
            let (task, handle) = Task::perform(
                async move {
                    tokio::time::sleep(delay).await;
                    gen
                },
                Message::IdleShutdown,
            )
            .abortable();
            self.idle_task_handles.push(handle);
            tasks.push(task);
        }

        Task::batch(tasks)
    }

    pub(super) fn handle_idle_trim(&mut self, gen: u64) -> Task<Message> {
        if gen == self.idle_generation
            && !self.visible
            && !self.working_set_trimmed
            && self.ui_trim_after_secs > 0
        {
            self.icon_cache.clear();
            kasumi_platform::trim_working_set();
            self.working_set_trimmed = true;
            tracing::debug!(
                "UI アイドル Stage 1: アイコンキャッシュ解放と Working Set トリミングを実行しました"
            );
        }
        Task::none()
    }

    pub(super) fn handle_idle_shutdown(&mut self, gen: u64) -> Task<Message> {
        if gen == self.idle_generation && !self.visible && self.ui_idle_timeout_secs > 0 {
            tracing::info!(
                "kasumi-ui idle timeout reached ({}s), sending ShutdownNotice and exiting",
                self.ui_idle_timeout_secs
            );
            self.send_ipc(UiToDaemon::ShutdownNotice);
            return iced::exit();
        }
        Task::none()
    }

    pub(super) fn show_window(&mut self) -> Task<Message> {
        self.abort_idle_tasks();
        self.current_modifiers = Default::default();
        self.last_ime_commit_at = None;
        self.visible = true;
        self.show_generation = self.show_generation.wrapping_add(1);
        self.idle_generation = self.idle_generation.wrapping_add(1);
        self.working_set_trimmed = false;
        self.shown_at = Some(Instant::now());
        self.hidden_since = None;
        self.ime_composing = false;
        self.held_key = None;
        self.query.clear();
        self.selected_index = 0;
        self.action_menu_index = None;
        self.error_message = None;
        // Keep prewarmed `results` / `result_icons` intact to avoid first-frame flicker.
        self.send_search();

        tracing::info!("kasumi-ui: showing launcher window (DaemonToUi::Show)");

        let needs_tool_window = !self.tool_window_configured;
        self.tool_window_configured = true;
        let policy = self.monitor_policy;
        let reset_ime = self.reset_ime_on_show;
        let helper = Arc::clone(&self.window_helper);
        let input_id = self.search_input_id.clone();
        let scroll_task = self.reset_scroll_to_top();

        let win_task = self.with_window_id(move |id| {
            let h1 = Arc::clone(&helper);
            let h2 = Arc::clone(&helper);
            let input_id = input_id.clone();
            window::change_mode(id, window::Mode::Windowed).chain(build_activation_chain(
                id,
                h1,
                h2,
                input_id,
                needs_tool_window,
                policy,
                reset_ime,
            ))
        });

        Task::batch([scroll_task, win_task])
    }

    pub(super) fn hide_window(&mut self) -> Task<Message> {
        self.current_modifiers = Default::default();
        self.last_ime_commit_at = None;
        if !self.visible {
            return Task::none();
        }

        self.visible = false;
        self.show_generation = self.show_generation.wrapping_add(1);
        self.shown_at = None;
        self.hidden_since = Some(Instant::now());
        self.ime_composing = false;
        self.held_key = None;
        self.query.clear();
        self.selected_index = 0;
        self.action_menu_index = None;
        self.error_message = None;
        self.icon_cache.trim_to(HOT_ICON_RETENTION);
        self.send_ipc(UiToDaemon::WindowHidden);
        // Prewarm the empty-query list in the background so the next reveal renders immediately.
        self.send_search();

        let idle_task = self.schedule_idle_tasks();

        Task::batch([
            self.reset_scroll_to_top(),
            self.with_window_id(|id| window::change_mode(id, window::Mode::Hidden)),
            idle_task,
        ])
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

    pub(super) fn reset_scroll_to_top(&mut self) -> Task<Message> {
        self.viewport_offset_y = 0.0;
        scrollable::scroll_to(
            self.results_scrollable_id.clone(),
            scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
        )
    }

    pub(super) fn ensure_selected_visible(&mut self) -> Task<Message> {
        let open_actions = self.action_menu_index.and_then(|_| {
            self.results
                .get(self.selected_index)
                .map(|item| item.actions.len())
                .filter(|&n| n >= 2)
        });

        if let Some(new_y) = compute_minimal_scroll_offset(
            self.selected_index,
            self.results.len(),
            open_actions,
            self.viewport_offset_y,
            self.viewport_height,
        ) {
            self.viewport_offset_y = new_y;
            return scrollable::scroll_to(
                self.results_scrollable_id.clone(),
                scrollable::AbsoluteOffset { x: 0.0, y: new_y },
            );
        }
        Task::none()
    }

    pub(crate) fn refocus_window(&mut self) -> iced::Task<crate::app::Message> {
        self.current_modifiers = Default::default();
        self.last_ime_commit_at = None;
        self.ime_composing = false;
        if !self.visible {
            return self.show_window();
        }
        iced::widget::text_input::focus(self.search_input_id.clone())
    }
}
