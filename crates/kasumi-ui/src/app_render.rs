use iced::widget::{
    button, column, container, image, rich_text, row, scrollable, text, text_input, Space,
};
use iced::{Alignment, Element, Font, Length};
use kasumi_core::model::SearchItem;

use super::app_view::{
    action_shortcut_hint, build_highlighted_spans, truncate_middle, ui_text,
};
use super::{
    default_ui_font, KasumiApp, Message, ACTION_MENU_PAD_Y, ACTION_ROW_HEIGHT, ACTION_ROW_SPACING,
    LIST_PAD_Y, ROW_HEIGHT, ROW_SPACING, SUBTITLE_MAX_CHARS,
};
use crate::theme;

fn badge_pill<'a>(
    label: impl text::IntoFragment<'a>,
    tokens: &theme::PaletteTokens,
) -> Element<'a, Message> {
    container(
        ui_text(label)
            .size(11)
            .color(tokens.badge_text)
            .wrapping(text::Wrapping::None),
    )
    .padding([2, 6])
    .style(theme::shortcut_badge)
    .into()
}

fn render_action_menu<'a>(
    item_index: usize,
    item: &'a SearchItem,
    selected_action: usize,
    tokens: &theme::PaletteTokens,
) -> Element<'a, Message> {
    let mut menu_col = column![].spacing(ACTION_ROW_SPACING);

    for (act_idx, action) in item.actions.iter().enumerate() {
        let is_act_selected = act_idx == selected_action;
        let label_color = if is_act_selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        };
        let marker_color = if is_act_selected {
            tokens.accent_selected
        } else {
            tokens.accent
        };
        let marker = if is_act_selected { "▸" } else { " " };

        let mut line = row![
            ui_text(marker).size(12).color(marker_color),
            ui_text(&action.label)
                .size(13)
                .color(label_color)
                .wrapping(text::Wrapping::None),
            Space::with_width(Length::Fill),
        ]
        .spacing(8)
        .height(Length::Fill)
        .align_y(Alignment::Center);

        if let Some(hint) = action_shortcut_hint(&action.id, act_idx == 0) {
            line = line.push(badge_pill(hint, tokens));
        }

        let act_btn = button(line)
            .width(Length::Fill)
            .height(Length::Fixed(ACTION_ROW_HEIGHT))
            .padding([4, 10])
            .style(theme::action_item_row(is_act_selected))
            .on_press(Message::ExecuteActionAt {
                item_index,
                action_index: act_idx,
            });

        menu_col = menu_col.push(act_btn);
    }

    container(menu_col)
        .width(Length::Fill)
        .padding([ACTION_MENU_PAD_Y as u16, 8])
        .style(theme::action_menu_container)
        .into()
}

const ALT_BADGES: [&str; 9] = [
    "Alt+1", "Alt+2", "Alt+3", "Alt+4", "Alt+5", "Alt+6", "Alt+7", "Alt+8", "Alt+9",
];

fn build_item_icon<'a>(
    item: &'a SearchItem,
    handle: Option<&image::Handle>,
    tokens: &theme::PaletteTokens,
) -> Element<'a, Message> {
    if let Some(h) = handle {
        image(h.clone()).width(28).height(28).into()
    } else {
        let initial = item
            .title
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| String::from("?"));
        container(ui_text(initial).size(13).color(tokens.accent))
            .width(28)
            .height(28)
            .center_x(28)
            .center_y(28)
            .style(theme::icon_placeholder)
            .into()
    }
}

impl KasumiApp {
    fn render_item_row<'a>(
        &'a self,
        idx: usize,
        item: &'a SearchItem,
        base_font: Font,
        tokens: &theme::PaletteTokens,
    ) -> Element<'a, Message> {
        let is_selected = idx == self.selected_index;
        let icon_handle = self.result_icons.get(idx).and_then(|opt| opt.as_ref());
        let icon_widget = build_item_icon(item, icon_handle, tokens);

        let highlight_color = if is_selected {
            tokens.accent_selected
        } else {
            tokens.accent
        };
        let title_widget: Element<'_, Message> = if let Some(spans) =
            build_highlighted_spans(&item.title, &self.query, base_font, highlight_color)
        {
            rich_text(spans)
                .size(15)
                .color(tokens.text_primary)
                .wrapping(text::Wrapping::None)
                .into()
        } else {
            ui_text(&item.title)
                .size(15)
                .color(tokens.text_primary)
                .wrapping(text::Wrapping::None)
                .into()
        };

        let mut text_col = column![title_widget].spacing(2).width(Length::Fill);
        if let Some(subtitle) = item.subtitle.as_deref().filter(|s| !s.is_empty()) {
            text_col = text_col.push(
                ui_text(truncate_middle(subtitle, SUBTITLE_MAX_CHARS))
                    .size(11)
                    .color(tokens.text_secondary)
                    .wrapping(text::Wrapping::None),
            );
        }

        let mut trailing = row![].spacing(6).align_y(Alignment::Center);
        if is_selected {
            if let Some(action) = item.actions.first() {
                trailing = trailing.push(
                    ui_text(&action.label)
                        .size(11)
                        .color(tokens.accent_selected)
                        .wrapping(text::Wrapping::None),
                );
            }
            if item.actions.len() >= 2 {
                trailing = trailing.push(badge_pill("Tab", tokens));
            }
        }
        if let Some(&alt_label) = ALT_BADGES.get(idx) {
            trailing = trailing.push(badge_pill(alt_label, tokens));
        }

        let row_content = row![icon_widget, text_col, trailing]
            .spacing(12)
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        button(row_content)
            .width(Length::Fill)
            .height(Length::Fixed(ROW_HEIGHT))
            .padding([6, 12])
            .style(theme::result_row(is_selected))
            .on_press(Message::ExecuteIndex(idx))
            .into()
    }

    pub(super) fn view(&self) -> Element<'_, Message> {
        // Return an empty view while hidden so widgets like text_input do not
        // schedule cursor-blink redraw timers (ControlFlow::WaitUntil).
        if !self.visible {
            return Space::new(0, 0).into();
        }

        let tokens = theme::palette(self.is_light_theme);

        let search_bar = text_input(
            "アプリを検索、計算 (1980*1.1)、コマンド (>)...",
            &self.query,
        )
        .id(self.search_input_id.clone())
        .on_input(Message::QueryChanged)
        .padding([12, 16])
        .size(18)
        .width(Length::Fill)
        .style(theme::search_input);

        let divider = container(Space::with_height(1))
            .width(Length::Fill)
            .style(theme::divider);

        let results_view: Element<'_, Message> = if self.results.is_empty() {
            let empty_label = if self.ipc_tx.is_none() {
                "デーモンに接続中..."
            } else if !self.query.trim().is_empty() {
                "一致する候補がありません (Esc でクリア)"
            } else {
                "アプリを読み込み中..."
            };
            container(ui_text(empty_label).size(14).color(tokens.text_muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
        } else {
            let base_font = default_ui_font();
            let mut list = column![]
                .spacing(ROW_SPACING)
                .padding([LIST_PAD_Y as u16, 0]);

            for (idx, item) in self.results.iter().enumerate() {
                list = list.push(self.render_item_row(idx, item, base_font, tokens));

                if idx == self.selected_index && item.actions.len() >= 2 {
                    if let Some(act_idx) = self.action_menu_index {
                        list = list.push(render_action_menu(idx, item, act_idx, tokens));
                    }
                }
            }

            scrollable(list)
                .id(self.results_scrollable_id.clone())
                .on_scroll(Message::ResultsScrolled)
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

        let left_footer: Element<'_, Message> = if let Some(err) = &self.error_message {
            ui_text(truncate_middle(err, 48))
                .size(11)
                .color(tokens.danger_text)
                .wrapping(text::Wrapping::None)
                .into()
        } else if self.action_menu_index.is_some() {
            ui_text("↑/↓: アクション選択  •  Enter: 実行")
                .size(11)
                .color(tokens.text_muted)
                .into()
        } else {
            ui_text("↑/↓・Ctrl+J/K: 移動  •  Tab: アクション")
                .size(11)
                .color(tokens.text_muted)
                .into()
        };

        let right_hint = if self.action_menu_index.is_some() {
            "Tab / Esc: 閉じる"
        } else if !self.query.is_empty() {
            "Enter: 実行  •  Esc: クリア"
        } else {
            "Enter: 実行  •  Esc: 非表示"
        };

        let footer = row![
            left_footer,
            Space::with_width(Length::Fill),
            ui_text(right_hint).size(11).color(tokens.text_muted),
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
