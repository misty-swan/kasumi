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

/// ホットキー文字列を `HotkeySpec::parse` で即時検証し、Windows 仮想キー対応も含めて確認したうえで
/// 正規化ラベルまたは日本語エラーを返す。
pub fn validate_hotkey(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("ホットキーを入力してください（例: Alt+Space）".to_string());
    }

    let spec = HotkeySpec::parse(trimmed)
        .map_err(|err| format!("無効なホットキー形式です: {err}"))?;

    if !is_supported_key_name(&spec.key) {
        return Err(format!(
            "未対応のキー名です (`{}`): 英数字・F1〜F24・Space・Muhenkan 等を指定してください",
            spec.key
        ));
    }

    Ok(spec.display_label())
}

/// `HotkeySpec.key` が Windows `spec_to_vk` で受理可能なキー名かを検証する。
pub fn is_supported_key_name(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return true;
        }
    }

    if is_function_key_name(key) {
        return true;
    }

    matches!(
        key,
        "Space"
            | "Enter"
            | "Escape"
            | "Tab"
            | "Backspace"
            | "Delete"
            | "Insert"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Up"
            | "Down"
            | "Left"
            | "Right"
            | "Muhenkan"
            | "Henkan"
            | "Kana"
            | "Pause"
            | "PrintScreen"
            | "="
            | "-"
            | ","
            | "."
            | "/"
            | "\\"
            | ";"
            | "'"
            | "`"
            | "["
            | "]"
    )
}

fn is_function_key_name(key: &str) -> bool {
    let Some(rest) = key.strip_prefix('F') else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    rest.parse::<u8>()
        .map(|num| (1..=24).contains(&num))
        .unwrap_or(false)
}

fn is_standalone_recordable_key(key: &str) -> bool {
    matches!(
        key,
        "Muhenkan" | "Henkan" | "Kana" | "Pause" | "PrintScreen"
    ) || is_function_key_name(key)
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

    let has_modifier =
        modifiers.control() || modifiers.alt() || modifiers.shift() || modifiers.logo();
    if !has_modifier && !is_standalone_recordable_key(&primary) {
        return HotkeyCapture::Unsupported(format!(
            "`{primary}` は単体で録音できません。Ctrl / Alt / Shift / Win と組み合わせて押してください"
        ));
    }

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
        Ok(spec) if is_supported_key_name(&spec.key) => {
            HotkeyCapture::Captured(spec.display_label())
        }
        Ok(spec) => HotkeyCapture::Unsupported(format!(
            "未対応のキー名です (`{}`)",
            spec.key
        )),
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
        '[' => Some("[".to_string()),
        ']' => Some("]".to_string()),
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
        assert_eq!(
            key_event_to_hotkey(&Key::Character("[".into()), Modifiers::CTRL),
            HotkeyCapture::Captured("Ctrl+[".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Character("]".into()), Modifiers::ALT),
            HotkeyCapture::Captured("Alt+]".to_string())
        );
        assert!(matches!(
            key_event_to_hotkey(&Key::Character("あ".into()), Modifiers::empty()),
            HotkeyCapture::Unsupported(_)
        ));

        assert_eq!(validate_hotkey("alt+nonconvert").unwrap(), "Alt+Muhenkan");
        assert_eq!(validate_hotkey("Ctrl+[").unwrap(), "Ctrl+[");
        assert_eq!(validate_hotkey("Alt+]").unwrap(), "Alt+]");
        assert_eq!(validate_hotkey("F24").unwrap(), "F24");
        assert!(validate_hotkey("").is_err());
        assert!(validate_hotkey("Ctrl+Alt").is_err());
        assert!(validate_hotkey("Ctrl+FooBar").is_err());
        assert!(validate_hotkey("F99").is_err());
        assert!(validate_hotkey("F0").is_err());
        assert!(validate_hotkey("F01").is_err());
        assert!(validate_hotkey("Alt+あ").is_err());
    }

    #[test]
    fn enforces_modifiers_for_regular_keys_but_allows_special_standalone_keys() {
        // 単体録音が許可される特殊キー
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::NonConvert), Modifiers::empty()),
            HotkeyCapture::Captured("Muhenkan".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Convert), Modifiers::empty()),
            HotkeyCapture::Captured("Henkan".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::KanaMode), Modifiers::empty()),
            HotkeyCapture::Captured("Kana".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::F1), Modifiers::empty()),
            HotkeyCapture::Captured("F1".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::F24), Modifiers::empty()),
            HotkeyCapture::Captured("F24".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::Pause), Modifiers::empty()),
            HotkeyCapture::Captured("Pause".to_string())
        );
        assert_eq!(
            key_event_to_hotkey(&Key::Named(Named::PrintScreen), Modifiers::empty()),
            HotkeyCapture::Captured("PrintScreen".to_string())
        );

        // 修飾キーなしの通常文字・Space・Enter・Backspace 等は拒否して案内
        for key in [
            Key::Character("a".into()),
            Key::Character("1".into()),
            Key::Character("[".into()),
            Key::Named(Named::Space),
            Key::Named(Named::Enter),
            Key::Named(Named::Backspace),
            Key::Named(Named::Tab),
        ] {
            assert!(
                matches!(
                    key_event_to_hotkey(&key, Modifiers::empty()),
                    HotkeyCapture::Unsupported(_)
                ),
                "expected Unsupported for standalone key: {key:?}"
            );
        }
    }
}
