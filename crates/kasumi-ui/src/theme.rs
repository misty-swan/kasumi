use iced::theme::Palette;
use iced::widget::{button, container, scrollable, text_input};
use iced::{Background, Border, Color, Shadow, Theme};

/// コンパイル時定数として `0xRR, 0xGG, 0xBB` から [`Color`] を生成する。
#[inline]
pub const fn rgb8(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

/// コンパイル時定数として `0xRR, 0xGG, 0xBB, alpha` から [`Color`] を生成する。
#[inline]
pub const fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

/// Light / Dark 両テーマで共有するゼロアロケーション静的カラートークン群。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteTokens {
    pub bg_primary: Color,
    pub bg_input: Color,
    pub bg_selected: Color,
    pub bg_hover: Color,
    pub accent: Color,
    /// 選択行（`bg_selected`）上でのマッチ箇所ハイライト文字色（WCAG AA 高コントラスト対応）。
    pub accent_selected: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    /// 非 HiDPI (96 DPI) 環境でもアンチエイリアスで潰れないショートカットバッジ用文字色。
    pub badge_text: Color,
    pub border_subtle: Color,
    pub border_outer: Color,
    pub bg_action_menu: Color,
    pub danger_text: Color,
}

/// Dark テーマ用静的パレットトークン（ヒープ確保 0B）。
pub static DARK_TOKENS: PaletteTokens = PaletteTokens {
    bg_primary: rgb8(0x1C, 0x20, 0x29),
    bg_input: rgb8(0x24, 0x29, 0x36),
    bg_selected: rgb8(0x2D, 0x35, 0x45),
    bg_hover: rgb8(0x25, 0x2B, 0x38),
    accent: rgb8(0x6C, 0xA0, 0xFF),
    accent_selected: rgb8(0x9E, 0xC0, 0xFF),
    text_primary: rgb8(0xF0, 0xF3, 0xF8),
    text_secondary: rgb8(0xB4, 0xBE, 0xCE),
    text_muted: rgb8(0x84, 0x90, 0xA5),
    badge_text: rgb8(0xC8, 0xD3, 0xE6),
    border_subtle: rgba8(0xFF, 0xFF, 0xFF, 0.08),
    border_outer: rgba8(0xFF, 0xFF, 0xFF, 0.15),
    bg_action_menu: rgb8(0x22, 0x27, 0x33),
    danger_text: rgb8(0xFF, 0x7B, 0x7B),
};

/// Light テーマ用静的パレットトークン（ヒープ確保 0B）。
pub static LIGHT_TOKENS: PaletteTokens = PaletteTokens {
    bg_primary: rgb8(0xF7, 0xF9, 0xFC),
    bg_input: rgb8(0xFF, 0xFF, 0xFF),
    bg_selected: rgb8(0xDC, 0xE6, 0xF9),
    bg_hover: rgb8(0xED, 0xF2, 0xFA),
    accent: rgb8(0x1A, 0x66, 0xE0),
    accent_selected: rgb8(0x0B, 0x57, 0xD0),
    text_primary: rgb8(0x16, 0x1B, 0x26),
    text_secondary: rgb8(0x47, 0x52, 0x66),
    text_muted: rgb8(0x68, 0x75, 0x8C),
    badge_text: rgb8(0x37, 0x42, 0x54),
    border_subtle: rgba8(0x0F, 0x17, 0x2A, 0.09),
    border_outer: rgba8(0x0F, 0x17, 0x2A, 0.18),
    bg_action_menu: rgb8(0xFF, 0xFF, 0xFF),
    danger_text: rgb8(0xC5, 0x22, 0x1F),
};

// 後方互換用 Dark デフォルト定数群
pub const BG_PRIMARY: Color = DARK_TOKENS.bg_primary;
pub const BG_INPUT: Color = DARK_TOKENS.bg_input;
pub const BG_SELECTED: Color = DARK_TOKENS.bg_selected;
pub const BG_HOVER: Color = DARK_TOKENS.bg_hover;
pub const ACCENT: Color = DARK_TOKENS.accent;
pub const ACCENT_SELECTED: Color = DARK_TOKENS.accent_selected;
pub const TEXT_PRIMARY: Color = DARK_TOKENS.text_primary;
pub const TEXT_SECONDARY: Color = DARK_TOKENS.text_secondary;
pub const TEXT_MUTED: Color = DARK_TOKENS.text_muted;
pub const BADGE_TEXT: Color = DARK_TOKENS.badge_text;
pub const BORDER_SUBTLE: Color = DARK_TOKENS.border_subtle;
pub const BORDER_OUTER: Color = DARK_TOKENS.border_outer;
pub const BG_ACTION_MENU: Color = DARK_TOKENS.bg_action_menu;
pub const DANGER_TEXT: Color = DARK_TOKENS.danger_text;

const SUCCESS_DARK: Color = rgb8(0x4C, 0xAF, 0x50);
const SUCCESS_LIGHT: Color = rgb8(0x1E, 0x8E, 0x3E);

/// `is_light` フラグから静的パレット参照を O(1)・ゼロアロケーションで返す。
#[inline]
pub const fn palette(is_light: bool) -> &'static PaletteTokens {
    if is_light {
        &LIGHT_TOKENS
    } else {
        &DARK_TOKENS
    }
}

/// Iced の [`Theme`] が保持する `extended_palette().is_dark` から静的パレット参照を自動解決する。
#[inline]
pub fn tokens_for_theme(theme: &Theme) -> &'static PaletteTokens {
    if theme.extended_palette().is_dark {
        &DARK_TOKENS
    } else {
        &LIGHT_TOKENS
    }
}

/// 指定モード（`is_light == true` で Light、`false` で Dark）の Kasumi カスタム [`Theme`] を構築する。
pub fn kasumi_theme_for(is_light: bool) -> Theme {
    let t = palette(is_light);
    let (name, success) = if is_light {
        ("Kasumi Light", SUCCESS_LIGHT)
    } else {
        ("Kasumi Dark", SUCCESS_DARK)
    };

    Theme::custom(
        String::from(name),
        Palette {
            background: t.bg_primary,
            text: t.text_primary,
            primary: t.accent,
            success,
            danger: t.danger_text,
        },
    )
}

/// デフォルト（Dark）の Kasumi カスタム [`Theme`] を返す（後方互換用）。
#[inline]
pub fn kasumi_theme() -> Theme {
    kasumi_theme_for(false)
}

/// ルートウィンドウコンテナ（Windows 11 `DWMWCP_ROUND` と整合する角丸 `8.0`）。
/// 注意: `iced_tiny_skia` のシャドウ黒化バグ回避のため `shadow: Shadow::default()` を厳守する。
pub fn root_container(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_primary)),
        border: Border {
            color: t.border_outer,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// 検索クエリ入力欄スタイル。
pub fn search_input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let t = tokens_for_theme(theme);
    let (border_color, value_color) = match status {
        text_input::Status::Active => (t.border_subtle, t.text_primary),
        text_input::Status::Hovered => (t.border_outer, t.text_primary),
        text_input::Status::Focused => (t.accent, t.text_primary),
        text_input::Status::Disabled => (t.border_subtle, t.text_muted),
    };

    text_input::Style {
        background: Background::Color(t.bg_input),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: t.text_secondary,
        placeholder: t.text_muted,
        value: value_color,
        selection: Color {
            a: 0.28,
            ..t.accent
        },
    }
}

/// 検索結果リストの各行ボタンスタイル。
pub fn result_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let t = tokens_for_theme(theme);
        let background = if selected {
            Some(Background::Color(t.bg_selected))
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => {
                    Some(Background::Color(t.bg_hover))
                }
                button::Status::Active | button::Status::Disabled => {
                    Some(Background::Color(Color::TRANSPARENT))
                }
            }
        };

        let text_color = match status {
            button::Status::Disabled => t.text_muted,
            _ => t.text_primary,
        };

        button::Style {
            background,
            text_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// 選択行の左端に配置する 3px 幅アクセントインジケータバー用スタイル。
pub fn selected_accent_bar(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: None,
        background: Some(Background::Color(t.accent)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 1.5.into(),
        },
        shadow: Shadow::default(),
    }
}

/// アイコン未取得時のプレースホルダコンテナスタイル。
pub fn icon_placeholder(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_secondary),
        background: Some(Background::Color(t.bg_input)),
        border: Border {
            color: t.border_subtle,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// 1px 水平・垂直セパレータ用コンテナスタイル。
pub fn divider(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: None,
        background: Some(Background::Color(t.border_subtle)),
        border: Border::default(),
        shadow: Shadow::default(),
    }
}

/// 検索結果一覧のスクロール領域スタイル。
pub fn result_scrollable(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let t = tokens_for_theme(theme);

    let (v_active, h_active) = match status {
        scrollable::Status::Active => (false, false),
        scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered,
            is_vertical_scrollbar_hovered,
        } => (
            is_vertical_scrollbar_hovered,
            is_horizontal_scrollbar_hovered,
        ),
        scrollable::Status::Dragged {
            is_horizontal_scrollbar_dragged,
            is_vertical_scrollbar_dragged,
        } => (
            is_vertical_scrollbar_dragged,
            is_horizontal_scrollbar_dragged,
        ),
    };

    let make_rail = |emphasized: bool| scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            color: if emphasized {
                t.text_muted
            } else {
                t.border_outer
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 3.0.into(),
            },
        },
    };

    scrollable::Style {
        container: container::Style {
            text_color: None,
            background: None,
            border: Border::default(),
            shadow: Shadow::default(),
        },
        vertical_rail: make_rail(v_active),
        horizontal_rail: make_rail(h_active),
        gap: None,
    }
}

/// アクションメニュー外枠コンテナスタイル。
pub fn action_menu_container(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_action_menu)),
        border: Border {
            color: t.border_outer,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// アクションメニュー内の各項目行ボタンスタイル。
pub fn action_item_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let t = tokens_for_theme(theme);
        let background = if selected {
            Some(Background::Color(t.bg_selected))
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => {
                    Some(Background::Color(t.bg_hover))
                }
                button::Status::Active | button::Status::Disabled => {
                    Some(Background::Color(Color::TRANSPARENT))
                }
            }
        };

        let text_color = match status {
            button::Status::Disabled => t.text_muted,
            _ => t.text_primary,
        };

        button::Style {
            background,
            text_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 5.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// キーボードショートカット表示用バッジコンテナスタイル。
pub fn shortcut_badge(theme: &Theme) -> container::Style {
    let t = tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.badge_text),
        background: Some(Background::Color(t.bg_input)),
        border: Border {
            color: t.border_outer,
            width: 1.0,
            radius: 4.0.into(),
        },
        shadow: Shadow::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb_channel_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(color: Color) -> f32 {
        0.2126 * srgb_channel_to_linear(color.r)
            + 0.7152 * srgb_channel_to_linear(color.g)
            + 0.0722 * srgb_channel_to_linear(color.b)
    }

    fn contrast_ratio(fg: Color, bg: Color) -> f32 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (lighter + 0.05) / (darker + 0.05)
    }

    #[test]
    fn theme_auto_detects_dark_and_light_static_tokens() {
        let dark_theme = kasumi_theme_for(false);
        assert!(dark_theme.extended_palette().is_dark);
        assert!(std::ptr::eq(tokens_for_theme(&dark_theme), &DARK_TOKENS));

        let light_theme = kasumi_theme_for(true);
        assert!(!light_theme.extended_palette().is_dark);
        assert!(std::ptr::eq(tokens_for_theme(&light_theme), &LIGHT_TOKENS));
    }

    #[test]
    fn selected_row_highlight_meets_wcag_aa_high_contrast() {
        assert!(contrast_ratio(DARK_TOKENS.accent_selected, DARK_TOKENS.bg_selected) >= 4.5);
        assert!(contrast_ratio(LIGHT_TOKENS.accent_selected, LIGHT_TOKENS.bg_selected) >= 4.5);
        assert!(contrast_ratio(DARK_TOKENS.badge_text, DARK_TOKENS.bg_input) >= 7.0);
        assert!(contrast_ratio(LIGHT_TOKENS.badge_text, LIGHT_TOKENS.bg_input) >= 7.0);
    }

    #[test]
    fn styles_enforce_zero_shadow_and_dwm_rounding() {
        for is_light in [false, true] {
            let theme = kasumi_theme_for(is_light);
            let root = root_container(&theme);
            assert_eq!(root.shadow, Shadow::default());
            assert_eq!(root.border.radius, 8.0.into());
            assert_eq!(selected_accent_bar(&theme).shadow, Shadow::default());
        }
    }
}
