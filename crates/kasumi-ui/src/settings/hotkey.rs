//! ホットキー録音イベントの変換およびバリデーションユーティリティ。

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};
use kasumi_platform::HotkeySpec;

/// ホットキー録音中に受信したキーイベントの解釈結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyCapture {
    /// 有効なホットキー文字列（`HotkeySpec::display_label()` 形式）に変換できた。
    Captured(String),
    /// 修飾キーなしの `Escape` が押され、録音をキャンセルした。
    Cancelled,
    /// 修飾キー単体や未識別キーなど、録音待機を継続すべきキー。
    Ignored,
    /// ホットキーとして利用できないキーが押された。
    Unsupported(String),
}

/// ホットキー文字列を `HotkeySpec::parse` で即時検証し、正規化ラベルまたは日本語エラーを返す。
pub fn validate_hotkey(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("ホットキーを入力してください（例: Alt+Space）".to_string());
    }

    HotkeySpec::parse(trimmed)
        .map(|spec| spec.display_label())
        .map_err(|err| format!("無効なホットキー形式です: {err}"))
}

/// Iced の `KeyPressed` イベント（`key`, `modifiers`）を `HotkeySpec` 形式文字列へ変換する。
pub fn key_event_to_hotkey(key: &Key, modifiers: Modifiers) -> HotkeyCapture {
    if matches!(key, Key::Named(Named::Escape)) && modifiers.is_empty() {
        return HotkeyCapture::Cancelled;
    }

    let primary = match key {
        Key::Named(named) => {
            if is_modifier_named(*named) {
                return HotkeyCapture::Ignored;
            }
            match named_key_to_token(*named) {
                Some(tok) => tok.to_string(),
                None => {
                    return HotkeyCapture::Unsupported(format!(
                        "このキー ({named:?}) はホットキーに使用できません"
                    ));
                }
            }
        }
        Key::Character(ch) => match character_key_to_token(ch.as_str()) {
            Some(tok) => tok,
            None => {
                return HotkeyCapture::Unsupported(format!(
                    "この文字キー (`{ch}`) はホットキーに使用できません"
                ));
            }
        },
        Key::Unidentified => return HotkeyCapture::Ignored,
    };

    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if modifiers.control() {
        parts.push("Ctrl");
    }
    if modifiers.alt() {
        parts.push("Alt");
    }
    if modifiers.shift() {
        parts.push("Shift");
    }
    if modifiers.logo() {
        parts.push("Win");
    }
    parts.push(primary.as_str());

    let raw = parts.join("+");
    match HotkeySpec::parse(&raw) {
        Ok(spec) => HotkeyCapture::Captured(spec.display_label()),
        Err(err) => HotkeyCapture::Unsupported(format!("ホットキーの変換に失敗しました: {err}")),
    }
}

fn is_modifier_named(named: Named) -> bool {
    matches!(
        named,
        Named::Control
            | Named::Alt
            | Named::AltGraph
            | Named::Shift
            | Named::Super
            | Named::Meta
            | Named::CapsLock
            | Named::NumLock
            | Named::ScrollLock
            | Named::Fn
            | Named::FnLock
            | Named::Symbol
            | Named::SymbolLock
            | Named::Hyper
    )
}

fn named_key_to_token(named: Named) -> Option<&'static str> {
    match named {
        Named::Space => Some("Space"),
        Named::Enter => Some("Enter"),
        Named::Escape => Some("Escape"),
        Named::Tab => Some("Tab"),
        Named::Backspace => Some("Backspace"),
        Named::Delete => Some("Delete"),
        Named::Insert => Some("Insert"),
        Named::Home => Some("Home"),
        Named::End => Some("End"),
        Named::PageUp => Some("PageUp"),
        Named::PageDown => Some("PageDown"),
        Named::ArrowUp => Some("Up"),
        Named::ArrowDown => Some("Down"),
        Named::ArrowLeft => Some("Left"),
        Named::ArrowRight => Some("Right"),
        Named::NonConvert => Some("Muhenkan"),
        Named::Convert => Some("Henkan"),
        Named::KanaMode
        | Named::HiraganaKatakana
        | Named::Hiragana
        | Named::Katakana
        | Named::Romaji => Some("Kana"),
        Named::Pause => Some("Pause"),
        Named::PrintScreen => Some("PrintScreen"),
        Named::F1 => Some("F1"),
        Named::F2 => Some("F2"),
        Named::F3 => Some("F3"),
        Named::F4 => Some("F4"),
        Named::F5 => Some("F5"),
        Named::F6 => Some("F6"),
        Named::F7 => Some("F7"),
        Named::F8 => Some("F8"),
        Named::F9 => Some("F9"),
        Named::F10 => Some("F10"),
        Named::F11 => Some("F11"),
        Named::F12 => Some("F12"),
        Named::F13 => Some("F13"),
        Named::F14 => Some("F14"),
        Named::F15 => Some("F15"),
        Named::F16 => Some("F16"),
        Named::F17 => Some("F17"),
        Named::F18 => Some("F18"),
        Named::F19 => Some("F19"),
        Named::F20 => Some("F20"),
        Named::F21 => Some("F21"),
        Named::F22 => Some("F22"),
        Named::F23 => Some("F23"),
        Named::F24 => Some("F24"),
        _ => None,
    }
}

fn character_key_to_token(raw: &str) -> Option<String> {
    if raw == " " {
        return Some("Space".to_string());
    }
    let mut chars = raw.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }

    if ch.is_ascii_alphabetic() {
        return Some(ch.to_ascii_uppercase().to_string());
    }
    if ch.is_ascii_digit() {
        return Some(ch.to_string());
    }

    match ch {
        '+' | '=' => Some("=".to_string()),
        '-' => Some("-".to_string()),
        ',' => Some(",".to_string()),
        '.' => Some(".".to_string()),
        '/' => Some("/".to_string()),
        '\\' => Some("\\".to_string()),
        ';' => Some(";".to_string()),
        '\'' => Some("'".to_string()),
        '`' => Some("`".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_standard_modifier_and_key_combinations() {
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Space), Modifiers::ALT),
            HotkeyCapture::Captured("Alt+Space".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Character(" ".into()), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+Space".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(
                &Key::Character("k".into()),
                Modifiers::CTRL | Modifiers::SHIFT
            ),
            HotkeyCapture::Captured("Ctrl+Shift+K".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::F12), Modifiers::LOGO),
            HotkeyCapture::Captured("Win+F12".to_string())
        );
    }

    #[test]
    fn converts_jis_keys_to_hotkey_spec_names() {
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::NonConvert), Modifiers::empty()),
            HotkeyCapture::Captured("Muhenkan".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::NonConvert), Modifiers::ALT),
            HotkeyCapture::Captured("Alt+Muhenkan".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Convert), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+Henkan".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::KanaMode), Modifiers::empty()),
            HotkeyCapture::Captured("Kana".to_string())
        );
    }

    #[test]
    fn handles_escape_cancel_and_modifier_only_ignore() {
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Escape), Modifiers::empty()),
            HotkeyCapture::Cancelled
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Escape), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+Escape".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Control), Modifiers::CTRL),
            HotkeyCapture::Ignored
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Alt), Modifiers::ALT),
            HotkeyCapture::Ignored
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Unidentified, Modifiers::empty()),
            HotkeyCapture::Ignored
        );
    }

    #[test]
    fn converts_symbols_and_arrows_and_validates_text() {
        assert_eq!(
            key_event_to_hotkey(&Key::Character("+".into()), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+=".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Character("/".into()), Modifiers::ALT),
            HotkeyCapture::Captured("Alt+/".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::ArrowUp), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+Up".to_string())
        );
        assert!(matches!(
            key_event_to_hotkey(&Key::Character("あ".into()), Modifiers::empty()),
            HotkeyCapture::Unsupported(_)
        ));

        assert_eq!(validate_hotkey("alt+nonconvert").unwrap(), "Alt+Muhenkan");
        assert!(validate_hotkey("").is_err());
        assert!(validate_hotkey("Ctrl+Alt").is_err());
    }
}
