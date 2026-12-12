use std::time::Instant;

use iced::event;
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{self, Key, Modifiers};
use iced::widget::text_input;
use iced::Task;
use kasumi_core::model::{ACTION_COPY_PATH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR};

use super::app_view::{
    alt_digit_index, diff_single_inserted_char, is_ime_mode_key, is_ime_process_key,
    matches_ctrl_letter, step_index,
};
use super::{KasumiApp, Message, IME_COMMIT_GRACE, PAGE_STEP};

impl KasumiApp {
    #[cfg(test)]
    pub(super) fn on_ime_preedit(&mut self, preedit_text: &str) {
        self.ime_composing = !preedit_text.is_empty();
    }

    pub(super) fn on_ime_commit(&mut self) {
        self.ime_composing = false;
        self.last_ime_commit_at = Some(Instant::now());
    }

    #[cfg(test)]
    pub(super) fn on_ime_closed(&mut self) {
        self.ime_composing = false;
    }

    pub(super) fn is_ime_blocking_submit_or_escape(&self) -> bool {
        self.ime_composing
            || self
                .last_ime_commit_at
                .is_some_and(|t| t.elapsed() < IME_COMMIT_GRACE)
    }

    pub(super) fn handle_query_changed(&mut self, new_query: String) -> Task<Message> {
        if self.current_modifiers.alt()
            && !self.current_modifiers.control()
            && !self.current_modifiers.shift()
            && !self.current_modifiers.logo()
            && new_query.len() == self.query.len() + 1
        {
            if let Some(inserted) = diff_single_inserted_char(&self.query, &new_query) {
                if ('1'..='9').contains(&inserted) {
                    return Task::none();
                }
            }
        }

        let added_non_ascii = !self.current_modifiers.control()
            && new_query.chars().filter(|c| !c.is_ascii()).count()
                > self.query.chars().filter(|c| !c.is_ascii()).count();
        if self.ime_composing || added_non_ascii {
            self.on_ime_commit();
        }

        self.query = new_query;
        self.selected_index = 0;
        self.action_menu_index = None;
        self.error_message = None;
        self.send_search();
        self.reset_scroll_to_top()
    }

    pub(super) fn handle_keyboard_event(
        &mut self,
        kb_ev: keyboard::Event,
        _status: event::Status,
    ) -> Task<Message> {
        match kb_ev {
            keyboard::Event::ModifiersChanged(mods) => {
                self.current_modifiers = mods;
                if !mods.control() && matches!(self.held_key, Some(Key::Character(_))) {
                    self.held_key = None;
                }
                Task::none()
            }
            keyboard::Event::KeyReleased { key, modifiers, .. } => {
                self.current_modifiers = modifiers;
                if self.held_key.as_ref() == Some(&key)
                    || matches!(key, Key::Named(Named::Control))
                {
                    self.held_key = None;
                }
                Task::none()
            }
            keyboard::Event::KeyPressed {
                key,
                modified_key,
                physical_key,
                modifiers,
                text,
                ..
            } => {
                self.current_modifiers = modifiers;
                if !self.visible {
                    return Task::none();
                }
                if is_ime_process_key(&key) || is_ime_process_key(&modified_key) {
                    self.ime_composing = true;
                    return Task::none();
                }
                if is_ime_mode_key(&key) || is_ime_mode_key(&modified_key) {
                    return Task::none();
                }
                if self.ime_composing {
                    if matches!(key, Key::Named(Named::Enter | Named::Escape)) {
                        self.on_ime_commit();
                        return Task::none();
                    }
                    let direct_ascii = !modifiers.control()
                        && !modifiers.alt()
                        && text
                            .as_deref()
                            .is_some_and(|t| t.chars().all(|c| c.is_ascii_graphic()));
                    if !direct_ascii {
                        return Task::none();
                    }
                    self.ime_composing = false;
                }

                let repeat = self.held_key.as_ref() == Some(&key);
                self.held_key = Some(key.clone());
                self.handle_key_pressed(key, physical_key, modifiers, repeat)
            }
        }
    }

    fn handle_key_pressed(
        &mut self,
        key: Key,
        physical_key: Physical,
        modifiers: Modifiers,
        repeat: bool,
    ) -> Task<Message> {
        if modifiers.alt() && !(self.query.is_empty() && self.shown_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(150))) && !modifiers.control() && !modifiers.shift() && !modifiers.logo() {
            if let Some(idx) = alt_digit_index(&key, physical_key) {
                if idx < self.results.len() {
                    self.selected_index = idx;
                    self.action_menu_index = None;
                    self.execute_primary_at(idx);
                }
                return Task::none();
            }
        }
        if modifiers.control() && !modifiers.alt() && !modifiers.logo() {
            return self.handle_ctrl_shortcut(key, physical_key, modifiers.shift(), repeat);
        }
        self.handle_plain_key(key, modifiers, repeat)
    }

    fn handle_ctrl_shortcut(
        &mut self,
        key: Key,
        physical_key: Physical,
        shift: bool,
        repeat: bool,
    ) -> Task<Message> {
        if matches!(key, Key::Named(Named::Enter)) {
            if self.is_ime_blocking_submit_or_escape() {
                return Task::none();
            }
            self.action_menu_index = None;
            let action = if shift {
                ACTION_LAUNCH_ELEVATED
            } else {
                ACTION_OPEN_DIR
            };
            self.execute_named_action(self.selected_index, &[action]);
            return Task::none();
        }
        if shift && matches_ctrl_letter(&key, physical_key, Code::KeyC, 'c') {
            self.action_menu_index = None;
            self.execute_named_action(self.selected_index, &[ACTION_COPY_PATH, "copy"]);
            return Task::none();
        }
        if !shift {
            if matches_ctrl_letter(&key, physical_key, Code::KeyN, 'n')
                || matches_ctrl_letter(&key, physical_key, Code::KeyJ, 'j')
            {
                return self.move_selection(true, repeat);
            }
            if matches_ctrl_letter(&key, physical_key, Code::KeyP, 'p')
                || matches_ctrl_letter(&key, physical_key, Code::KeyK, 'k')
            {
                return self.move_selection(false, repeat);
            }
            if matches_ctrl_letter(&key, physical_key, Code::KeyO, 'o') {
                return self.toggle_action_menu();
            }
            if matches_ctrl_letter(&key, physical_key, Code::KeyU, 'u') {
                return self.clear_query_and_reset();
            }
            if matches!(key, Key::Named(Named::Home)) {
                return self.jump_to_edge(false);
            }
            if matches!(key, Key::Named(Named::End)) {
                return self.jump_to_edge(true);
            }
        }
        Task::none()
    }

    fn handle_plain_key(&mut self, key: Key, modifiers: Modifiers, repeat: bool) -> Task<Message> {
        match key {
            Key::Named(Named::ArrowDown) => self.move_selection(true, repeat),
            Key::Named(Named::ArrowUp) => self.move_selection(false, repeat),
            Key::Named(Named::PageDown) => self.move_page(true),
            Key::Named(Named::PageUp) => self.move_page(false),
            Key::Named(Named::Tab) if !modifiers.control() && !modifiers.alt() => {
                self.toggle_action_menu()
            }
            Key::Named(Named::Escape) => {
                if self.is_ime_blocking_submit_or_escape() {
                    return Task::none();
                }
                self.handle_escape(modifiers.shift())
            }
            Key::Named(Named::Enter) if !modifiers.control() && !modifiers.alt() => {
                if self.is_ime_blocking_submit_or_escape() {
                    return Task::none();
                }
                self.handle_enter_key()
            }
            _ => Task::none(),
        }
    }

    fn move_selection(&mut self, forward: bool, repeat: bool) -> Task<Message> {
        if let Some(act_idx) = self.action_menu_index {
            if let Some(item) = self.results.get(self.selected_index) {
                let act_len = item.actions.len();
                if act_len > 0 {
                    self.action_menu_index = Some(step_index(act_idx, act_len, forward, repeat));
                }
            }
            return Task::none();
        }
        if self.results.is_empty() {
            return Task::none();
        }
        self.selected_index = step_index(self.selected_index, self.results.len(), forward, repeat);
        self.ensure_selected_visible()
    }

    fn move_page(&mut self, forward: bool) -> Task<Message> {
        if self.results.is_empty() {
            return Task::none();
        }
        self.action_menu_index = None;
        let last = self.results.len() - 1;
        self.selected_index = if forward {
            self.selected_index.saturating_add(PAGE_STEP).min(last)
        } else {
            self.selected_index.saturating_sub(PAGE_STEP)
        };
        self.ensure_selected_visible()
    }

    fn jump_to_edge(&mut self, to_end: bool) -> Task<Message> {
        if self.results.is_empty() {
            return Task::none();
        }
        self.action_menu_index = None;
        self.selected_index = if to_end { self.results.len() - 1 } else { 0 };
        self.ensure_selected_visible()
    }

    fn toggle_action_menu(&mut self) -> Task<Message> {
        let focus_task = text_input::focus(self.search_input_id.clone());
        if self.action_menu_index.is_some() {
            self.action_menu_index = None;
            return focus_task;
        }
        if let Some(item) = self.results.get(self.selected_index) {
            if item.actions.len() >= 2 {
                self.action_menu_index = Some(0);
                return Task::batch([focus_task, self.ensure_selected_visible()]);
            }
        }
        focus_task
    }

    fn clear_query_and_reset(&mut self) -> Task<Message> {
        self.action_menu_index = None;
        self.error_message = None;
        if !self.query.is_empty() {
            self.query.clear();
            self.selected_index = 0;
            self.send_search();
            return self.reset_scroll_to_top();
        }
        Task::none()
    }

    fn handle_escape(&mut self, shift_pressed: bool) -> Task<Message> {
        if self.action_menu_index.is_some() {
            self.action_menu_index = None;
            return Task::none();
        }
        if !self.query.is_empty() && !shift_pressed {
            return self.clear_query_and_reset();
        }
        self.hide_window()
    }

    fn handle_enter_key(&mut self) -> Task<Message> {
        if let Some(act_idx) = self.action_menu_index.take() {
            self.execute_action_index(self.selected_index, act_idx);
        } else {
            self.execute_primary_at(self.selected_index);
        }
        Task::none()
    }
}
