use iced::theme::Palette;
use iced::widget::{button, container, scrollable, text_input};
use iced::{Background, Border, Color, Shadow, Theme};

/// Main window background (`#181A1F`).
pub const BG_PRIMARY: Color = Color::from_rgb(
    0x18 as f32 / 255.0,
    0x1A as f32 / 255.0,
    0x1F as f32 / 255.0,
);

/// Search input field background (`#22262E`).
pub const BG_INPUT: Color = Color::from_rgb(
    0x22 as f32 / 255.0,
    0x26 as f32 / 255.0,
    0x2E as f32 / 255.0,
);

/// Selected result row background (`#2D3545`).
pub const BG_SELECTED: Color = Color::from_rgb(
    0x2D as f32 / 255.0,
    0x35 as f32 / 255.0,
    0x45 as f32 / 255.0,
);

/// Hovered result row background (`#252A36`).
pub const BG_HOVER: Color = Color::from_rgb(
    0x25 as f32 / 255.0,
    0x2A as f32 / 255.0,
    0x36 as f32 / 255.0,
);

/// Accent color (`#6C9BFF`).
pub const ACCENT: Color = Color::from_rgb(
    0x6C as f32 / 255.0,
    0x9B as f32 / 255.0,
    0xFF as f32 / 255.0,
);

/// Primary foreground text (`#ECEFF4`).
pub const TEXT_PRIMARY: Color = Color::from_rgb(
    0xEC as f32 / 255.0,
    0xEF as f32 / 255.0,
    0xF4 as f32 / 255.0,
);

/// Secondary subtitle text (`#8E96A4`).
pub const TEXT_SECONDARY: Color = Color::from_rgb(
    0x8E as f32 / 255.0,
    0x96 as f32 / 255.0,
    0xA4 as f32 / 255.0,
);

/// Muted placeholder / hint text (`#5E6673`).
pub const TEXT_MUTED: Color = Color::from_rgb(
    0x5E as f32 / 255.0,
    0x66 as f32 / 255.0,
    0x73 as f32 / 255.0,
);

/// Subtle border and divider color (`#2B303B`).
pub const BORDER_SUBTLE: Color = Color::from_rgb(
    0x2B as f32 / 255.0,
    0x30 as f32 / 255.0,
    0x3B as f32 / 255.0,
);

/// Outer window border color (`#3B4354`), tuned to stand out cleanly against dark editors/terminals.
pub const BORDER_OUTER: Color = Color::from_rgb(
    0x3B as f32 / 255.0,
    0x43 as f32 / 255.0,
    0x54 as f32 / 255.0,
);

/// Action menu panel background (`#1E222B`).
pub const BG_ACTION_MENU: Color = Color::from_rgb(
    0x1E as f32 / 255.0,
    0x22 as f32 / 255.0,
    0x2B as f32 / 255.0,
);

/// Error / failure message text color (`#F47A7A`).
pub const DANGER_TEXT: Color = Color::from_rgb(
    0xF4 as f32 / 255.0,
    0x7A as f32 / 255.0,
    0x7A as f32 / 255.0,
);

/// Constructs the dark minimal Kasumi [`Theme`].
pub fn kasumi_theme() -> Theme {
    Theme::custom(
        "Kasumi Dark".to_string(),
        Palette {
            background: BG_PRIMARY,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            success: Color::from_rgb(0.45, 0.80, 0.56),
            danger: DANGER_TEXT,
        },
    )
}

/// Outer root container framing the borderless launcher window.
/// Note: Keep `shadow` disabled (`Shadow::default()`) because `iced_tiny_skia`
/// has a known rendering bug where container shadows paint over the entire
/// container surface and accumulate across partial redraws.
pub fn root_container(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_PRIMARY)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_OUTER,
            width: 1.0,
            radius: 0.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// Style function for the main search [`text_input`].
pub fn search_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused => ACCENT,
        text_input::Status::Hovered => Color::from_rgba(ACCENT.r, ACCENT.g, ACCENT.b, 0.5),
        text_input::Status::Active | text_input::Status::Disabled => BORDER_SUBTLE,
    };

    text_input::Style {
        background: Background::Color(BG_INPUT),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: TEXT_SECONDARY,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(ACCENT.r, ACCENT.g, ACCENT.b, 0.30),
    }
}

/// Style function for each result list row button.
pub fn result_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_color) = if selected {
            (
                Some(Background::Color(BG_SELECTED)),
                Color::from_rgba(ACCENT.r, ACCENT.g, ACCENT.b, 0.45),
            )
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => {
                    (Some(Background::Color(BG_HOVER)), Color::TRANSPARENT)
                }
                button::Status::Active | button::Status::Disabled => (None, Color::TRANSPARENT),
            }
        };

        button::Style {
            background: bg,
            text_color: TEXT_PRIMARY,
            border: Border {
                color: border_color,
                width: if selected { 1.0 } else { 0.0 },
                radius: 8.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// Subtle badge style for the fallback icon placeholder.
pub fn icon_placeholder(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_INPUT)),
        text_color: Some(ACCENT),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// Horizontal divider separating the search bar, results, and footer.
pub fn divider(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BORDER_SUBTLE)),
        ..container::Style::default()
    }
}

/// Minimal dark scrollbar for the result list.
pub fn result_scrollable(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let scroller_color = match status {
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => ACCENT,
        _ => BORDER_SUBTLE,
    };

    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            color: scroller_color,
            border: Border {
                radius: 3.0.into(),
                ..Border::default()
            },
        },
    };

    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
    }
}

/// Inline secondary action palette container below the selected result row.
pub fn action_menu_container(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_ACTION_MENU)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_OUTER,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
    }
}

/// Style function for an individual row inside the inline secondary action menu.
pub fn action_item_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_color) = if selected {
            (
                Some(Background::Color(BG_SELECTED)),
                Color::from_rgba(ACCENT.r, ACCENT.g, ACCENT.b, 0.55),
            )
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => {
                    (Some(Background::Color(BG_HOVER)), Color::TRANSPARENT)
                }
                button::Status::Active | button::Status::Disabled => (None, Color::TRANSPARENT),
            }
        };

        button::Style {
            background: bg,
            text_color: TEXT_PRIMARY,
            border: Border {
                color: border_color,
                width: if selected { 1.0 } else { 0.0 },
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// Subtle keycap badge style (`Alt+1`, `Tab`, `Ctrl+Enter`, etc.).
pub fn shortcut_badge(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_INPUT)),
        text_color: Some(TEXT_MUTED),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 4.0.into(),
        },
        shadow: Shadow::default(),
    }
}
