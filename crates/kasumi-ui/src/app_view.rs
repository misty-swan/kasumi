use std::borrow::Cow;
use std::sync::Arc;

use iced::font::Weight;
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::Key;
use iced::widget::{span, text, text_input};
use iced::{window, Color, Font, Task};
use kasumi_core::model::{
    MonitorPolicy, ACTION_COPY_PATH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
use kasumi_core::search::compute_highlight_char_mask;
use kasumi_platform::WindowHelper;

use super::{
    Message, ACTION_MENU_PAD_Y, ACTION_ROW_HEIGHT, ACTION_ROW_SPACING, LIST_PAD_Y, ROW_HEIGHT,
    ROW_SPACING, WINDOW_HEIGHT, WINDOW_WIDTH,
};

/// Creates a `text` widget using `Shaping::Basic` for pure-ASCII strings and `Shaping::Advanced` for CJK / Unicode glyphs.
pub(super) fn ui_text<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    let frag = content.into_fragment();
    let shaping = if frag.is_ascii() {
        text::Shaping::Basic
    } else {
        text::Shaping::Advanced
    };
    text(frag).shaping(shaping)
}

/// Truncates a single-line string in the middle so both prefix and filename tail remain visible.
pub fn truncate_middle(input: &str, max_chars: usize) -> Cow<'_, str> {
    if max_chars == 0 {
        return Cow::Borrowed("");
    }
    let clean: Cow<'_, str> = if input.contains(['\r', '\n']) {
        Cow::Owned(input.replace(['\r', '\n'], " "))
    } else {
        Cow::Borrowed(input)
    };

    let total = clean.chars().count();
    if total <= max_chars {
        return clean;
    }
    if max_chars == 1 {
        return Cow::Borrowed("…");
    }

    let head_len = (max_chars - 1) / 2;
    let tail_len = (max_chars - 1) - head_len;
    let mut out = String::with_capacity(max_chars * 3);
    out.extend(clean.chars().take(head_len));
    out.push('…');
    out.extend(clean.chars().skip(total - tail_len));
    Cow::Owned(out)
}

/// Computes the next selection index for single-press wrap-around vs. held-key clamp.
pub fn step_index(current: usize, len: usize, forward: bool, repeat: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let clamped = current.min(len - 1);
    if forward {
        if clamped + 1 < len {
            clamped + 1
        } else if repeat {
            len - 1
        } else {
            0
        }
    } else if clamped > 0 {
        clamped - 1
    } else if repeat {
        0
    } else {
        len - 1
    }
}

pub(super) fn action_shortcut_hint(action_id: &str, is_primary: bool) -> Option<&'static str> {
    if is_primary {
        return Some("Enter");
    }
    match action_id {
        ACTION_LAUNCH_ELEVATED => Some("Ctrl+Shift+Enter"),
        ACTION_OPEN_DIR => Some("Ctrl+Enter"),
        ACTION_COPY_PATH | "copy" => Some("Ctrl+Shift+C"),
        _ => None,
    }
}

pub(super) fn alt_digit_index(key: &Key, physical_key: Physical) -> Option<usize> {
    match physical_key {
        Physical::Code(Code::Digit1) => return Some(0),
        Physical::Code(Code::Digit2) => return Some(1),
        Physical::Code(Code::Digit3) => return Some(2),
        Physical::Code(Code::Digit4) => return Some(3),
        Physical::Code(Code::Digit5) => return Some(4),
        Physical::Code(Code::Digit6) => return Some(5),
        Physical::Code(Code::Digit7) => return Some(6),
        Physical::Code(Code::Digit8) => return Some(7),
        Physical::Code(Code::Digit9) => return Some(8),
        _ => {}
    }
    if let Key::Character(c) = key {
        let mut chars = c.chars();
        if let (Some(ch @ '1'..='9'), None) = (chars.next(), chars.next()) {
            return Some((ch as usize) - ('1' as usize));
        }
    }
    None
}

pub(super) fn matches_ctrl_letter(
    key: &Key,
    physical_key: Physical,
    code: Code,
    ascii_lower: char,
) -> bool {
    let ctrl_byte = (ascii_lower as u8).wrapping_sub(b'a').wrapping_add(1) as char;
    matches!(physical_key, Physical::Code(c) if c == code)
        || matches!(key, Key::Character(c) if {
            let mut chars = c.chars();
            matches!((chars.next(), chars.next()), (Some(ch), None)
                if ch.to_ascii_lowercase() == ascii_lower || ch == ctrl_byte)
        })
}

pub(super) fn is_ime_process_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(Named::Process | Named::Compose | Named::Convert)
    )
}

pub(super) fn is_ime_mode_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            Named::NonConvert
                | Named::Alphanumeric
                | Named::Eisu
                | Named::KanjiMode
                | Named::KanaMode
                | Named::Hiragana
                | Named::Katakana
                | Named::HiraganaKatakana
                | Named::Romaji
                | Named::Zenkaku
                | Named::Hankaku
                | Named::ZenkakuHankaku
                | Named::ModeChange
                | Named::NextCandidate
                | Named::PreviousCandidate
                | Named::SingleCandidate
                | Named::AllCandidates
        )
    )
}

pub(super) fn diff_single_inserted_char(old: &str, new: &str) -> Option<char> {
    let mut old_it = old.chars().peekable();
    let mut new_it = new.chars().peekable();
    while let (Some(&oc), Some(&nc)) = (old_it.peek(), new_it.peek()) {
        if oc == nc {
            old_it.next();
            new_it.next();
        } else {
            break;
        }
    }
    let inserted = new_it.next()?;
    if old_it.eq(new_it) {
        Some(inserted)
    } else {
        None
    }
}

pub fn compute_minimal_scroll_offset(
    selected_index: usize,
    total_items: usize,
    open_action_count: Option<usize>,
    viewport_offset_y: f32,
    viewport_height: f32,
) -> Option<f32> {
    if total_items == 0 || viewport_height <= 0.0 {
        return None;
    }
    let idx = selected_index.min(total_items - 1);
    let row_top = if idx == 0 {
        0.0
    } else {
        LIST_PAD_Y + (idx as f32) * (ROW_HEIGHT + ROW_SPACING)
    };
    let mut band_bottom = LIST_PAD_Y + (idx as f32) * (ROW_HEIGHT + ROW_SPACING) + ROW_HEIGHT;

    if let Some(act_count) = open_action_count.filter(|&n| n >= 2) {
        let menu_h = ROW_SPACING
            + ACTION_MENU_PAD_Y * 2.0
            + 2.0
            + (act_count as f32) * ACTION_ROW_HEIGHT
            + ((act_count - 1) as f32) * ACTION_ROW_SPACING;
        band_bottom += menu_h;
    }
    if idx + 1 == total_items {
        band_bottom += LIST_PAD_Y;
    }

    if row_top < viewport_offset_y {
        return Some(row_top.max(0.0));
    }
    if band_bottom > viewport_offset_y + viewport_height {
        let target = (band_bottom - viewport_height).min(row_top).max(0.0);
        if (target - viewport_offset_y).abs() > 0.5 {
            return Some(target);
        }
    }
    None
}

pub(super) fn build_activation_chain(
    id: window::Id,
    helper_pre: Arc<dyn WindowHelper>,
    helper_ime: Arc<dyn WindowHelper>,
    input_id: text_input::Id,
    needs_tool_window: bool,
    policy: MonitorPolicy,
    reset_ime: bool,
) -> Task<Message> {
    let step1 = window::run_with_handle(id, move |handle| {
        let raw = handle.as_raw();
        if needs_tool_window {
            helper_pre.configure_tool_window(raw);
        }
        helper_pre.position_on_monitor(raw, WINDOW_WIDTH, WINDOW_HEIGHT, policy);
        helper_pre.force_foreground(raw);
    })
    .map(|_| Message::NoOp);

    let step4 = if reset_ime {
        window::run_with_handle(id, move |handle| {
            helper_ime.turn_off_ime(handle.as_raw());
        })
        .map(|_| Message::NoOp)
    } else {
        Task::none()
    };

    step1
        .chain(window::gain_focus(id))
        .chain(text_input::focus(input_id))
        .chain(step4)
}

pub(super) fn build_highlighted_spans<'a>(
    title: &'a str,
    query: &str,
    base_font: Font,
    highlight_color: Color,
) -> Option<Vec<text::Span<'a, Message, Font>>> {
    if query.trim().is_empty() || title.is_empty() {
        return None;
    }
    let mask = compute_highlight_char_mask(title, query);
    if mask.len() != title.chars().count() || !mask.iter().any(|&m| m) {
        return None;
    }

    let bold_font = Font {
        weight: Weight::Bold,
        ..base_font
    };
    let mut spans: Vec<text::Span<'a, Message, Font>> = Vec::new();
    let mut run_start_byte = 0usize;
    let mut current_flag: Option<bool> = None;

    for ((byte_idx, _ch), &is_hit) in title.char_indices().zip(mask.iter()) {
        match current_flag {
            None => {
                run_start_byte = byte_idx;
                current_flag = Some(is_hit);
            }
            Some(prev) if prev != is_hit => {
                let segment = &title[run_start_byte..byte_idx];
                spans.push(if prev {
                    span(segment).color(highlight_color).font(bold_font)
                } else {
                    span(segment)
                });
                run_start_byte = byte_idx;
                current_flag = Some(is_hit);
            }
            Some(_) => {}
        }
    }
    if let Some(last_flag) = current_flag {
        let segment = &title[run_start_byte..];
        spans.push(if last_flag {
            span(segment).color(highlight_color).font(bold_font)
        } else {
            span(segment)
        });
    }
    Some(spans)
}
