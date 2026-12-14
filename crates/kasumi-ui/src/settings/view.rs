//! 設定ウィンドウの 2 ペイン UI 描画（Iced 0.13 + `tiny-skia`）。
//!
//! すべてのコンテナ・ボタンスタイルで `Shadow::default()` を厳守し、
//! 色指定は `crate::theme::tokens_for_theme` / `crate::theme::palette` に統一する。

use iced::widget::{
    button, column, container, horizontal_space, row, scrollable, slider, text, text_input,
    toggler, Column, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Theme};
use kasumi_core::{MonitorPolicy, ThemePreference};

use crate::settings::state::{
    is_web_engine_search_template, MemoryPreset, SettingsCategory, StatusNotice, ValidationReport,
    WebUrlPreset, HOTKEY_PRESETS,
};
use crate::settings::{Message, SettingsApp};
use crate::theme::{self, PaletteTokens};

/// 日本語を含むすべてのテキストを `Shaping::Advanced` で描画するためのヘルパー。
fn jp<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(content).shaping(text::Shaping::Advanced)
}

/// 設定ウィンドウ全体のルートビューを構築する。
pub fn view(app: &SettingsApp) -> Element<'_, Message> {
    let report = app.form.validate();

    let sidebar = view_sidebar(app);
    let content_body = match app.active_category {
        SettingsCategory::General => view_general(app, &report),
        SettingsCategory::Appearance => view_appearance(app),
        SettingsCategory::AppsSearch => view_apps_search(app),
        SettingsCategory::Aliases => view_aliases(app, &report),
        SettingsCategory::WebSearch => view_web_search(app, &report),
    };

    let right_pane = scrollable(
        container(content_body)
            .width(Length::Fill)
            .padding(Padding::from([20, 24])),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(theme::result_scrollable);

    let main_area = row![
        sidebar,
        container(Space::with_width(1.0))
            .width(1.0)
            .height(Length::Fill)
            .style(theme::divider),
        right_pane,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let mut root = column![main_area].width(Length::Fill).height(Length::Fill);

    if app.confirm_close {
        root = root.push(view_close_confirm_bar());
    }

    root = root.push(
        container(Space::with_height(1.0))
            .width(Length::Fill)
            .height(1.0)
            .style(theme::divider),
    );
    root = root.push(view_action_bar(app, &report));

    container(root)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(window_bg_style)
        .into()
}

fn view_sidebar(app: &SettingsApp) -> Element<'_, Message> {
    let mut nav = column![
        container(
            column![
                jp("Kasumi 設定").size(16),
                daemon_status_badge(app),
            ]
            .spacing(6),
        )
        .padding(Padding::from([16, 14])),
        container(Space::with_height(1.0))
            .width(Length::Fill)
            .height(1.0)
            .style(theme::divider),
        Space::with_height(8.0),
    ]
    .width(Length::Fixed(178.0))
    .height(Length::Fill)
    .spacing(2);

    for cat in SettingsCategory::ALL {
        let selected = app.active_category == cat;
        let indicator: Element<'_, Message> = if selected {
            container(Space::new(3.0, 18.0))
                .style(theme::selected_accent_bar)
                .into()
        } else {
            Space::with_width(3.0).into()
        };

        let item = button(
            row![indicator, jp(cat.label()).size(14)]
                .spacing(10)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(Padding::from([9, 12]))
        .style(sidebar_item_style(selected))
        .on_press(Message::SelectCategory(cat));

        nav = nav.push(container(item).padding(Padding::from([0, 8])));
    }

    container(nav)
        .width(Length::Fixed(178.0))
        .height(Length::Fill)
        .style(sidebar_container_style)
        .into()
}

fn daemon_status_badge(app: &SettingsApp) -> Element<'_, Message> {
    let (label, kind) = match app.daemon_connected {
        Some(true) if app.daemon_hotkey_conflict => ("デーモン起動中 (競合)", BadgeKind::Danger),
        Some(true) if app.daemon_is_scanning => ("デーモン起動中 (検索更新)", BadgeKind::Accent),
        Some(true) => ("デーモン起動中", BadgeKind::Success),
        Some(false) => ("デーモン未起動", BadgeKind::Muted),
        None => ("状態確認中...", BadgeKind::Muted),
    };
    pill_badge(label, kind)
}

// ============================================================================
// カテゴリ 1: 一般
// ============================================================================

fn view_general<'a>(app: &'a SettingsApp, report: &ValidationReport) -> Element<'a, Message> {
    let mut col = column![
        section_header("一般", "グローバルホットキー、起動動作、省メモリ設定"),
    ]
    .spacing(16)
    .width(Length::Fill);

    // --- ホットキーカード ---
    let mut hk_card = column![
        jp("グローバルホットキー").size(14),
        jp("ランチャーを呼び出すショートカットキーを設定します。").size(12).style(muted_text_style),
    ]
    .spacing(8);

    if app.daemon_hotkey_conflict {
        let active_label = app
            .daemon_hotkey_label
            .as_deref()
            .unwrap_or(&app.form.hotkey);
        hk_card = hk_card.push(banner_box(
            format!(
                "警告: デーモンでホットキー `{active_label}` の登録が他アプリと競合しています。別のキーへ変更してください。"
            ),
            BannerKind::Danger,
        ));
    }

    let record_label = if app.recording_hotkey {
        "キーを押してください... / Esc でキャンセル"
    } else {
        "キーを録音"
    };

    let hk_input_row = row![
        text_input("例: Alt+Space", &app.form.hotkey)
            .on_input_maybe((!app.recording_hotkey).then_some(Message::HotkeyChanged))
            .padding(Padding::from([8, 10]))
            .size(14)
            .style(theme::search_input)
            .width(Length::Fill),
        button(jp(record_label).size(13))
            .padding(Padding::from([8, 12]))
            .style(if app.recording_hotkey {
                primary_button_style
            } else {
                secondary_button_style
            })
            .on_press(Message::ToggleRecordHotkey),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    hk_card = hk_card.push(hk_input_row);

    let mut presets_row = row![jp("プリセット:").size(12).style(muted_text_style)]
        .spacing(6)
        .align_y(Alignment::Center);
    for preset in HOTKEY_PRESETS {
        let active = app.form.hotkey.eq_ignore_ascii_case(preset);
        presets_row = presets_row.push(
            button(jp(preset).size(12))
                .padding(Padding::from([4, 10]))
                .style(chip_button_style(active))
                .on_press(Message::ApplyHotkeyPreset(preset)),
        );
    }
    hk_card = hk_card.push(presets_row);

    if let Some(ref err) = app.hotkey_capture_error {
        hk_card = hk_card.push(jp(err.as_str()).size(12).style(danger_text_style));
    } else if let Some(ref err) = report.hotkey_error {
        hk_card = hk_card.push(jp(err.clone()).size(12).style(danger_text_style));
    } else if let Ok(normalized) = crate::settings::hotkey::validate_hotkey(&app.form.hotkey) {
        hk_card = hk_card.push(
            jp(format!("有効なホットキー: {normalized}"))
                .size(12)
                .style(muted_text_style),
        );
    }

    col = col.push(card(hk_card));

    // --- 起動・基本動作トグルカード ---
    let toggles_card = column![
        jp("起動と基本動作").size(14),
        toggle_row(
            "OS ログイン時に自動起動する",
            "バックグラウンドで Kasumi デーモンを自動起動します。",
            app.form.autostart,
            Message::AutostartToggled,
        ),
        horizontal_divider(),
        toggle_row(
            "起動時にアップデートを確認する",
            "GitHub Releases で新しいバージョンを自動チェックします。",
            app.form.check_updates,
            Message::CheckUpdatesToggled,
        ),
        horizontal_divider(),
        toggle_row(
            "表示時に IME を半角英数へリセットする",
            "ランチャーを開いた直後にローマ字・英数入力を素早く開始できます。",
            app.form.reset_ime_on_show,
            Message::ResetImeToggled,
        ),
    ]
    .spacing(10);

    col = col.push(card(toggles_card));

    // --- UI 待機・省メモリモードカード ---
    let mut mem_card = column![
        jp("UI 待機・省メモリモード").size(14),
        jp("非表示後のメモリ圧縮と UI プロセス自動終了のタイミングを調整します（0 で無効）。")
            .size(12)
            .style(muted_text_style),
    ]
    .spacing(10);

    let mut preset_col = Column::new().spacing(6);
    for preset in MemoryPreset::ALL {
        let active = app.form.matches_memory_preset(preset);
        preset_col = preset_col.push(
            button(jp(preset.label()).size(12))
                .width(Length::Fill)
                .padding(Padding::from([7, 10]))
                .style(chip_button_style(active))
                .on_press(Message::ApplyMemoryPreset(preset)),
        );
    }
    mem_card = mem_card.push(preset_col);

    let trim_col = column![
        jp("メモリ圧縮までの秒数 (ui_trim_after_secs)")
            .size(12)
            .style(secondary_text_style),
        text_input("60", &app.form.ui_trim_after_secs_input)
            .on_input(Message::UiTrimInputChanged)
            .padding(Padding::from([7, 10]))
            .size(13)
            .style(theme::search_input),
    ]
    .spacing(4)
    .width(Length::Fill);

    let idle_col = column![
        jp("アイドル終了までの秒数 (ui_idle_timeout_secs)")
            .size(12)
            .style(secondary_text_style),
        text_input("1800", &app.form.ui_idle_timeout_secs_input)
            .on_input(Message::UiIdleInputChanged)
            .padding(Padding::from([7, 10]))
            .size(13)
            .style(theme::search_input),
    ]
    .spacing(4)
    .width(Length::Fill);

    mem_card = mem_card.push(row![trim_col, idle_col].spacing(12));

    if let Some(ref err) = report.ui_trim_error {
        mem_card = mem_card.push(
            jp(format!("メモリ圧縮秒数: {err}"))
                .size(12)
                .style(danger_text_style),
        );
    }
    if let Some(ref err) = report.ui_idle_error {
        mem_card = mem_card.push(
            jp(format!("アイドル終了秒数: {err}"))
                .size(12)
                .style(danger_text_style),
        );
    }

    col = col.push(card(mem_card));
    col.into()
}

// ============================================================================
// カテゴリ 2: 外観・表示
// ============================================================================

fn view_appearance(app: &SettingsApp) -> Element<'_, Message> {
    let is_light_preview = app.resolved_is_light();
    let preview_tokens = theme::palette(is_light_preview);

    // テーマ選択
    let theme_buttons = row![
        theme_choice_button("Dark", ThemePreference::Dark, app.form.theme),
        theme_choice_button("Light", ThemePreference::Light, app.form.theme),
        theme_choice_button("System", ThemePreference::System, app.form.theme),
    ]
    .spacing(8);

    let theme_card = column![
        jp("外観テーマ").size(14),
        jp("ランチャーおよび設定画面のカラーテーマを選択します。")
            .size(12)
            .style(muted_text_style),
        theme_buttons,
        Space::with_height(4.0),
        jp("ランチャーライブプレビュー")
            .size(12)
            .style(secondary_text_style),
        view_launcher_miniature_preview(preview_tokens),
    ]
    .spacing(10);

    // モニター表示位置
    let monitor_buttons = row![
        monitor_choice_button("カーソル位置", MonitorPolicy::Cursor, app.form.monitor_policy),
        monitor_choice_button(
            "アクティブウィンドウ",
            MonitorPolicy::ActiveWindow,
            app.form.monitor_policy,
        ),
        monitor_choice_button("プライマリ", MonitorPolicy::Primary, app.form.monitor_policy),
    ]
    .spacing(8);

    let monitor_card = column![
        jp("マルチモニター表示位置").size(14),
        jp("ランチャーをどのモニター上に表示するかを選択します。")
            .size(12)
            .style(muted_text_style),
        monitor_buttons,
    ]
    .spacing(10);

    // 最大表示件数
    let max_results_card = column![
        row![
            jp("検索結果の最大表示件数").size(14),
            horizontal_space(),
            pill_badge(format!("{} 件", app.form.max_results), BadgeKind::Accent),
        ]
        .align_y(Alignment::Center),
        jp("1 〜 100 件の範囲で表示候補の上限を設定します。")
            .size(12)
            .style(muted_text_style),
        slider(
            1..=100,
            app.form.max_results as u32,
            Message::MaxResultsChanged,
        )
        .width(Length::Fill),
    ]
    .spacing(10);

    column![
        section_header("外観・表示", "テーマ、モニター位置、表示件数"),
        card(theme_card),
        card(monitor_card),
        card(max_results_card),
    ]
    .spacing(16)
    .width(Length::Fill)
    .into()
}

fn theme_choice_button<'a>(
    label: &'static str,
    pref: ThemePreference,
    current: ThemePreference,
) -> Element<'a, Message> {
    button(jp(label).size(13))
        .padding(Padding::from([7, 16]))
        .style(chip_button_style(pref == current))
        .on_press(Message::ThemeSelected(pref))
        .into()
}

fn monitor_choice_button<'a>(
    label: &'static str,
    policy: MonitorPolicy,
    current: MonitorPolicy,
) -> Element<'a, Message> {
    button(jp(label).size(13))
        .padding(Padding::from([7, 14]))
        .style(chip_button_style(policy == current))
        .on_press(Message::MonitorPolicySelected(policy))
        .into()
}

/// 選択中テーマの `PaletteTokens` を使ったランチャーミニチュアライブプレビュー。
fn view_launcher_miniature_preview<'a>(t: &'static PaletteTokens) -> Element<'a, Message> {
    let search_bar = container(
        row![
            jp("vis").size(13).color(t.text_primary),
            horizontal_space(),
            container(jp("ESC").size(10).color(t.badge_text))
                .padding(Padding::from([2, 6]))
                .style(move |_| container::Style {
                    text_color: Some(t.badge_text),
                    background: Some(Background::Color(t.bg_primary)),
                    border: Border {
                        color: t.border_outer,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    shadow: Shadow::default(),
                }),
        ]
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding::from([8, 12]))
    .style(move |_| container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_input)),
        border: Border {
            color: t.accent,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    });

    // 選択中候補行（3px アクセントバー + マッチハイライト + バッジ）
    let selected_row = container(
        row![
            container(Space::new(3.0, 28.0)).style(move |_| container::Style {
                text_color: None,
                background: Some(Background::Color(t.accent)),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 1.5.into(),
                },
                shadow: Shadow::default(),
            }),
            container(jp("VS").size(11).color(t.text_secondary))
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0))
                .center_x(Length::Fixed(28.0))
                .center_y(Length::Fixed(28.0))
                .style(move |_| container::Style {
                    text_color: Some(t.text_secondary),
                    background: Some(Background::Color(t.bg_input)),
                    border: Border {
                        color: t.border_subtle,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    shadow: Shadow::default(),
                }),
            column![
                row![
                    jp("Vis").size(13).color(t.accent_selected),
                    jp("ual Studio Code").size(13).color(t.text_primary),
                ]
                .spacing(0),
                jp(r"C:\Programs\VSCode\Code.exe")
                    .size(11)
                    .color(t.text_secondary),
            ]
            .spacing(2),
            horizontal_space(),
            container(jp("Enter").size(10).color(t.badge_text))
                .padding(Padding::from([2, 6]))
                .style(move |_| container::Style {
                    text_color: Some(t.badge_text),
                    background: Some(Background::Color(t.bg_input)),
                    border: Border {
                        color: t.border_outer,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    shadow: Shadow::default(),
                }),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding::from([7, 10]))
    .style(move |_| container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_selected)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    });

    // 非選択候補行
    let normal_row = container(
        row![
            Space::with_width(3.0),
            container(jp("Vi").size(11).color(t.text_secondary))
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0))
                .center_x(Length::Fixed(28.0))
                .center_y(Length::Fixed(28.0))
                .style(move |_| container::Style {
                    text_color: Some(t.text_secondary),
                    background: Some(Background::Color(t.bg_input)),
                    border: Border {
                        color: t.border_subtle,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    shadow: Shadow::default(),
                }),
            column![
                row![
                    jp("Vi").size(13).color(t.accent),
                    jp("valdi").size(13).color(t.text_primary),
                ]
                .spacing(0),
                jp(r"C:\Programs\Vivaldi\vivaldi.exe")
                    .size(11)
                    .color(t.text_muted),
            ]
            .spacing(2),
            horizontal_space(),
            container(jp("Alt+2").size(10).color(t.badge_text))
                .padding(Padding::from([2, 6]))
                .style(move |_| container::Style {
                    text_color: Some(t.badge_text),
                    background: Some(Background::Color(t.bg_input)),
                    border: Border {
                        color: t.border_outer,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    shadow: Shadow::default(),
                }),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding::from([7, 10]))
    .style(move |_| container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(Color::TRANSPARENT)),
        border: Border::default(),
        shadow: Shadow::default(),
    });

    container(
        column![
            search_bar,
            container(Space::with_height(1.0))
                .width(Length::Fill)
                .height(1.0)
                .style(move |_| container::Style {
                    text_color: None,
                    background: Some(Background::Color(t.border_subtle)),
                    border: Border::default(),
                    shadow: Shadow::default(),
                }),
            selected_row,
            normal_row,
        ]
        .spacing(6),
    )
    .width(Length::Fill)
    .padding(12)
    .style(move |_| container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_primary)),
        border: Border {
            color: t.border_outer,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
    })
    .into()
}

// ============================================================================
// カテゴリ 3: アプリ・検索
// ============================================================================

fn view_apps_search(app: &SettingsApp) -> Element<'_, Message> {
    let mut col = column![
        section_header(
            "アプリ・検索",
            "追加スキャンフォルダ、除外ルール、ピン留めアプリ、インデックス再構築"
        ),
    ]
    .spacing(16)
    .width(Length::Fill);

    // --- 追加スキャン対象フォルダ ---
    let mut dirs_card = column![
        row![
            column![
                jp("追加スキャン対象フォルダ").size(14),
                jp("スタートメニュー以外に実行ファイルを検索するフォルダ（%USERPROFILE% や ~ が利用可）")
                    .size(12)
                    .style(muted_text_style),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(jp(if app.picking_folder {
                "選択中..."
            } else {
                "フォルダを追加..."
            })
            .size(12))
            .padding(Padding::from([6, 12]))
            .style(secondary_button_style)
            .on_press_maybe((!app.picking_folder).then_some(Message::PickScanDirFolder)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        row![
            text_input(
                r"例: C:\Tools または %USERPROFILE%\scoop\shims",
                &app.new_scan_dir_input
            )
            .on_input(Message::NewScanDirInputChanged)
            .on_submit(Message::AddScanDirManual)
            .padding(Padding::from([7, 10]))
            .size(13)
            .style(theme::search_input)
            .width(Length::Fill),
            button(jp("追加").size(12))
                .padding(Padding::from([7, 14]))
                .style(secondary_button_style)
                .on_press(Message::AddScanDirManual),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if app.form.extra_scan_dirs.is_empty() {
        dirs_card = dirs_card.push(
            jp("追加フォルダは登録されていません。")
                .size(12)
                .style(muted_text_style),
        );
    } else {
        let mut list = Column::new().spacing(6);
        for (idx, dir) in app.form.extra_scan_dirs.iter().enumerate() {
            let badge = match app.scan_dir_exists.get(dir.as_str()).copied() {
                Some(true) => pill_badge("OK", BadgeKind::Success),
                Some(false) => pill_badge("未存在", BadgeKind::Danger),
                None => pill_badge("確認中", BadgeKind::Muted),
            };
            list = list.push(list_item_container(
                row![
                    jp(dir.as_str()).size(13).width(Length::Fill),
                    badge,
                    button(jp("削除").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(danger_button_style)
                        .on_press(Message::RemoveScanDir(idx)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ));
        }
        dirs_card = dirs_card.push(list);
    }
    col = col.push(card(dirs_card));

    // --- 除外アプリルール ---
    let mut excl_card = column![
        jp("除外アプリルール (excluded_apps)").size(14),
        jp("検索結果から除外するアプリ名やパスを指定します（`*` ワイルドカード・部分一致対応）。")
            .size(12)
            .style(muted_text_style),
        row![
            text_input("例: OneDrive* または Uninstall", &app.new_excluded_app_input)
                .on_input(Message::NewExcludedAppInputChanged)
                .on_submit(Message::AddExcludedApp)
                .padding(Padding::from([7, 10]))
                .size(13)
                .style(theme::search_input)
                .width(Length::Fill),
            button(jp("追加").size(12))
                .padding(Padding::from([7, 14]))
                .style(secondary_button_style)
                .on_press(Message::AddExcludedApp),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if app.form.excluded_apps.is_empty() {
        excl_card = excl_card.push(
            jp("除外ルールは登録されていません。")
                .size(12)
                .style(muted_text_style),
        );
    } else {
        let mut list = Column::new().spacing(6);
        for (idx, rule) in app.form.excluded_apps.iter().enumerate() {
            list = list.push(list_item_container(
                row![
                    jp(rule.as_str()).size(13).width(Length::Fill),
                    button(jp("削除").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(danger_button_style)
                        .on_press(Message::RemoveExcludedApp(idx)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ));
        }
        excl_card = excl_card.push(list);
    }
    col = col.push(card(excl_card));

    // --- ピン留めアプリ ---
    let mut pin_card = column![
        jp("ピン留めアプリ (pinned_apps)").size(14),
        jp("検索欄が空のときに最上段へ固定表示するアプリ一覧です。↑ / ↓ で表示順を変更できます。")
            .size(12)
            .style(muted_text_style),
        row![
            text_input("例: Windows Terminal", &app.new_pinned_app_input)
                .on_input(Message::NewPinnedAppInputChanged)
                .on_submit(Message::AddPinnedApp)
                .padding(Padding::from([7, 10]))
                .size(13)
                .style(theme::search_input)
                .width(Length::Fill),
            button(jp("追加").size(12))
                .padding(Padding::from([7, 14]))
                .style(secondary_button_style)
                .on_press(Message::AddPinnedApp),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    let pin_len = app.form.pinned_apps.len();
    if pin_len == 0 {
        pin_card = pin_card.push(
            jp("ピン留めアプリは登録されていません。")
                .size(12)
                .style(muted_text_style),
        );
    } else {
        let mut list = Column::new().spacing(6);
        for (idx, app_name) in app.form.pinned_apps.iter().enumerate() {
            list = list.push(list_item_container(
                row![
                    jp(format!("{}.", idx + 1))
                        .size(12)
                        .style(muted_text_style)
                        .width(Length::Fixed(22.0)),
                    jp(app_name.as_str()).size(13).width(Length::Fill),
                    button(jp("↑").size(12))
                        .padding(Padding::from([4, 8]))
                        .style(secondary_button_style)
                        .on_press_maybe((idx > 0).then_some(Message::MovePinnedUp(idx))),
                    button(jp("↓").size(12))
                        .padding(Padding::from([4, 8]))
                        .style(secondary_button_style)
                        .on_press_maybe(
                            (idx + 1 < pin_len).then_some(Message::MovePinnedDown(idx))
                        ),
                    button(jp("削除").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(danger_button_style)
                        .on_press(Message::RemovePinnedApp(idx)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ));
        }
        pin_card = pin_card.push(list);
    }
    col = col.push(card(pin_card));

    // --- インデックス再構築 ---
    let rebuild_card = row![
        column![
            jp("アプリインデックスの再構築").size(14),
            jp("起動中の Kasumi デーモンへ即座にアプリ一覧の再スキャンを要求します。")
                .size(12)
                .style(muted_text_style),
        ]
        .spacing(2)
        .width(Length::Fill),
        button(jp(if app.rebuilding_index {
            "要求中..."
        } else {
            "今すぐインデックスを再構築"
        })
        .size(12))
        .padding(Padding::from([8, 14]))
        .style(secondary_button_style)
        .on_press_maybe((!app.rebuilding_index).then_some(Message::RebuildIndexPressed)),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    col = col.push(card(rebuild_card));
    col.into()
}

// ============================================================================
// カテゴリ 4: エイリアス
// ============================================================================

fn view_aliases<'a>(app: &'a SettingsApp, report: &ValidationReport) -> Element<'a, Message> {
    let mut table_card = column![
        row![
            column![
                jp("短縮エイリアス一覧").size(14),
                jp("短いキーワードで特定のアプリを即座に呼び出せます（例: wt → Windows Terminal）。")
                    .size(12)
                    .style(muted_text_style),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(jp("+ 追加").size(12))
                .padding(Padding::from([6, 12]))
                .style(secondary_button_style)
                .on_press(Message::AddAliasRow),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if app.form.aliases.is_empty() {
        table_card = table_card.push(
            jp("エイリアスはまだ登録されていません。「+ 追加」から作成できます。")
                .size(12)
                .style(muted_text_style),
        );
    } else {
        table_card = table_card.push(
            row![
                jp("短縮名")
                    .size(12)
                    .style(secondary_text_style)
                    .width(Length::FillPortion(2)),
                jp("対象アプリ名")
                    .size(12)
                    .style(secondary_text_style)
                    .width(Length::FillPortion(3)),
                Space::with_width(Length::Fixed(58.0)),
            ]
            .spacing(8),
        );

        let mut rows_col = Column::new().spacing(8);
        for (idx, row_data) in app.form.aliases.iter().enumerate() {
            let row_err = report.alias_row_errors.get(idx).and_then(|e| e.as_deref());
            let mut item_col = column![
                row![
                    text_input("例: wt", &row_data.key)
                        .on_input(move |v| Message::AliasKeyChanged(idx, v))
                        .padding(Padding::from([7, 10]))
                        .size(13)
                        .style(theme::search_input)
                        .width(Length::FillPortion(2)),
                    text_input("例: Windows Terminal", &row_data.value)
                        .on_input(move |v| Message::AliasValueChanged(idx, v))
                        .padding(Padding::from([7, 10]))
                        .size(13)
                        .style(theme::search_input)
                        .width(Length::FillPortion(3)),
                    button(jp("削除").size(12))
                        .padding(Padding::from([6, 10]))
                        .style(danger_button_style)
                        .width(Length::Fixed(58.0))
                        .on_press(Message::RemoveAliasRow(idx)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(4);

            if let Some(err) = row_err {
                item_col = item_col.push(jp(err.to_string()).size(11).style(danger_text_style));
            }
            rows_col = rows_col.push(item_col);
        }
        table_card = table_card.push(rows_col);
    }

    column![
        section_header("エイリアス", "アプリの短縮呼び出し設定"),
        card(table_card),
    ]
    .spacing(16)
    .width(Length::Fill)
    .into()
}

// ============================================================================
// カテゴリ 5: Web 検索
// ============================================================================

fn view_web_search<'a>(app: &'a SettingsApp, report: &ValidationReport) -> Element<'a, Message> {
    let mut fallback_card = column![
        toggle_row(
            "Web 検索フォールバックを有効にする",
            "一致するアプリがない場合に既定の Web 検索候補を表示します。",
            app.form.web_fallback,
            Message::WebFallbackToggled,
        ),
        horizontal_divider(),
        jp("既定の Web 検索 URL テンプレート (default_web_url)")
            .size(13)
            .style(secondary_text_style),
        text_input(
            "https://www.google.com/search?q={query}",
            &app.form.default_web_url
        )
        .on_input(Message::DefaultWebUrlChanged)
        .padding(Padding::from([7, 10]))
        .size(13)
        .style(theme::search_input),
    ]
    .spacing(10);

    let mut presets_row = row![jp("プリセット:").size(12).style(muted_text_style)]
        .spacing(6)
        .align_y(Alignment::Center);
    for preset in WebUrlPreset::ALL {
        let active = app.form.default_web_url.trim() == preset.url();
        presets_row = presets_row.push(
            button(jp(preset.label()).size(12))
                .padding(Padding::from([4, 10]))
                .style(chip_button_style(active))
                .on_press(Message::ApplyWebUrlPreset(preset)),
        );
    }
    fallback_card = fallback_card.push(presets_row);

    if let Some(ref warn) = report.default_web_url_warning {
        fallback_card = fallback_card.push(banner_box(warn.clone(), BannerKind::Warning));
    }

    // --- カスタム Web エンジンテーブル ---
    let mut engines_card = column![
        row![
            column![
                jp("カスタム Web 検索・クイックリンク (web_engines)").size(14),
                jp("URL に `{query}` を含むと検索エンジン、含まない場合は固定リンクとして動作します。")
                    .size(12)
                    .style(muted_text_style),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(jp("+ 追加").size(12))
                .padding(Padding::from([6, 12]))
                .style(secondary_button_style)
                .on_press(Message::AddWebEngineRow),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if app.form.web_engines.is_empty() {
        engines_card = engines_card.push(
            jp("カスタム Web エンジンはまだ登録されていません。")
                .size(12)
                .style(muted_text_style),
        );
    } else {
        engines_card = engines_card.push(
            row![
                jp("プレフィックス")
                    .size(12)
                    .style(secondary_text_style)
                    .width(Length::FillPortion(2)),
                jp("URL テンプレート")
                    .size(12)
                    .style(secondary_text_style)
                    .width(Length::FillPortion(4)),
                jp("種別")
                    .size(12)
                    .style(secondary_text_style)
                    .width(Length::Fixed(72.0)),
                Space::with_width(Length::Fixed(58.0)),
            ]
            .spacing(8),
        );

        let mut rows_col = Column::new().spacing(8);
        for (idx, row_data) in app.form.web_engines.iter().enumerate() {
            let is_search = is_web_engine_search_template(&row_data.value);
            let badge = if is_search {
                pill_badge("検索", BadgeKind::Accent)
            } else {
                pill_badge("固定リンク", BadgeKind::Muted)
            };
            let row_err = report
                .web_engine_row_errors
                .get(idx)
                .and_then(|e| e.as_deref());

            let mut item_col = column![
                row![
                    text_input("例: cr", &row_data.key)
                        .on_input(move |v| Message::WebEngineKeyChanged(idx, v))
                        .padding(Padding::from([7, 10]))
                        .size(13)
                        .style(theme::search_input)
                        .width(Length::FillPortion(2)),
                    text_input("https://crates.io/search?q={query}", &row_data.value)
                        .on_input(move |v| Message::WebEngineValueChanged(idx, v))
                        .padding(Padding::from([7, 10]))
                        .size(13)
                        .style(theme::search_input)
                        .width(Length::FillPortion(4)),
                    container(badge)
                        .width(Length::Fixed(72.0))
                        .center_x(Length::Fixed(72.0)),
                    button(jp("削除").size(12))
                        .padding(Padding::from([6, 10]))
                        .style(danger_button_style)
                        .width(Length::Fixed(58.0))
                        .on_press(Message::RemoveWebEngineRow(idx)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(4);

            if let Some(err) = row_err {
                item_col = item_col.push(jp(err.to_string()).size(11).style(danger_text_style));
            }
            rows_col = rows_col.push(item_col);
        }
        engines_card = engines_card.push(rows_col);
    }

    column![
        section_header("Web 検索", "フォールバック検索とカスタム検索エンジン"),
        card(fallback_card),
        card(engines_card),
    ]
    .spacing(16)
    .width(Length::Fill)
    .into()
}

// ============================================================================
// クローズ確認バー・下部固定アクションバー
// ============================================================================

fn view_close_confirm_bar<'a>() -> Element<'a, Message> {
    container(
        row![
            jp("未保存の変更があります。変更を破棄して設定ウィンドウを閉じますか？")
                .size(13)
                .width(Length::Fill),
            button(jp("キャンセル").size(12))
                .padding(Padding::from([6, 12]))
                .style(secondary_button_style)
                .on_press(Message::CancelClose),
            button(jp("破棄して閉じる").size(12))
                .padding(Padding::from([6, 12]))
                .style(danger_button_style)
                .on_press(Message::ConfirmDiscardAndClose),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding::from([10, 16]))
    .style(confirm_bar_style)
    .into()
}

fn view_action_bar<'a>(app: &'a SettingsApp, report: &ValidationReport) -> Element<'a, Message> {
    let dirty = app.is_dirty();
    let has_errors = report.has_blocking_errors();
    let can_save = !app.saving && !has_errors;

    let status_el: Element<'a, Message> = match &app.status {
        StatusNotice::Error(msg) => jp(msg.as_str()).size(12).style(danger_text_style).into(),
        StatusNotice::Warning(msg) => jp(msg.as_str()).size(12).style(warning_text_style).into(),
        StatusNotice::Success(_) | StatusNotice::Info(_) if has_errors => jp(report
            .first_blocking_error()
            .unwrap_or("入力エラーがあります")
            .to_string())
            .size(12)
            .style(danger_text_style)
            .into(),
        StatusNotice::Success(msg) => jp(msg.as_str()).size(12).style(success_text_style).into(),
        StatusNotice::Info(msg) => jp(msg.as_str()).size(12).style(secondary_text_style).into(),
        StatusNotice::None => {
            if has_errors {
                jp(report
                    .first_blocking_error()
                    .unwrap_or("入力エラーがあります")
                    .to_string())
                    .size(12)
                    .style(danger_text_style)
                    .into()
            } else if dirty {
                jp("未保存の変更があります")
                    .size(12)
                    .style(accent_text_style)
                    .into()
            } else {
                jp("変更なし").size(12).style(muted_text_style).into()
            }
        }
    };

    let bar = row![
        button(jp("config.toml を開く").size(12))
            .padding(Padding::from([7, 12]))
            .style(secondary_button_style)
            .on_press(Message::OpenConfigFile),
        container(status_el).width(Length::Fill).padding(Padding::from([0, 8])),
        button(jp("元に戻す").size(12))
            .padding(Padding::from([7, 12]))
            .style(secondary_button_style)
            .on_press_maybe((dirty && !app.saving).then_some(Message::ResetChanges)),
        button(jp(if app.saving { "保存中..." } else { "適用" }).size(12))
            .padding(Padding::from([7, 14]))
            .style(secondary_button_style)
            .on_press_maybe(can_save.then_some(Message::ApplySave)),
        button(jp("保存して閉じる").size(12))
            .padding(Padding::from([7, 14]))
            .style(primary_button_style)
            .on_press_maybe(can_save.then_some(Message::SaveAndClose)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    container(bar)
        .width(Length::Fill)
        .padding(Padding::from([12, 16]))
        .style(action_bar_style)
        .into()
}

// ============================================================================
// 共通 UI 部品・スタイル（すべて Shadow::default() & tokens_for_theme 使用）
// ============================================================================

fn section_header<'a>(title: &'a str, subtitle: &'a str) -> Element<'a, Message> {
    column![
        jp(title).size(18),
        jp(subtitle).size(12).style(muted_text_style),
    ]
    .spacing(4)
    .into()
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(14)
        .style(card_container_style)
        .into()
}

fn list_item_container<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(Padding::from([6, 10]))
        .style(list_item_style)
        .into()
}

fn horizontal_divider<'a>() -> Element<'a, Message> {
    container(Space::with_height(1.0))
        .width(Length::Fill)
        .height(1.0)
        .style(theme::divider)
        .into()
}

fn toggle_row<'a>(
    title: &'a str,
    desc: &'a str,
    value: bool,
    on_toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    row![
        column![
            jp(title).size(13),
            jp(desc).size(12).style(muted_text_style),
        ]
        .spacing(2)
        .width(Length::Fill),
        toggler(value).on_toggle(on_toggle),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

#[derive(Clone, Copy)]
enum BadgeKind {
    Accent,
    Success,
    Danger,
    Muted,
}

fn pill_badge<'a>(label: impl text::IntoFragment<'a>, kind: BadgeKind) -> Element<'a, Message> {
    container(jp(label).size(11))
        .padding(Padding::from([2, 8]))
        .style(move |theme: &Theme| {
            let t = theme::tokens_for_theme(theme);
            let ext = theme.extended_palette();
            let (fg, bg, border) = match kind {
                BadgeKind::Accent => (
                    t.accent_selected,
                    Color { a: 0.16, ..t.accent },
                    Color { a: 0.45, ..t.accent },
                ),
                BadgeKind::Success => {
                    let s = ext.success.base.color;
                    (s, Color { a: 0.15, ..s }, Color { a: 0.45, ..s })
                }
                BadgeKind::Danger => (
                    t.danger_text,
                    Color {
                        a: 0.15,
                        ..t.danger_text
                    },
                    Color {
                        a: 0.45,
                        ..t.danger_text
                    },
                ),
                BadgeKind::Muted => (t.badge_text, t.bg_input, t.border_outer),
            };
            container::Style {
                text_color: Some(fg),
                background: Some(Background::Color(bg)),
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                shadow: Shadow::default(),
            }
        })
        .into()
}

#[derive(Clone, Copy)]
enum BannerKind {
    Warning,
    Danger,
}

fn banner_box<'a>(msg: String, kind: BannerKind) -> Element<'a, Message> {
    container(jp(msg).size(12))
        .width(Length::Fill)
        .padding(Padding::from([8, 10]))
        .style(move |theme: &Theme| {
            let t = theme::tokens_for_theme(theme);
            let color = match kind {
                BannerKind::Danger => t.danger_text,
                BannerKind::Warning => warning_color_for(theme),
            };
            container::Style {
                text_color: Some(color),
                background: Some(Background::Color(Color { a: 0.14, ..color })),
                border: Border {
                    color: Color { a: 0.45, ..color },
                    width: 1.0,
                    radius: 6.0.into(),
                },
                shadow: Shadow::default(),
            }
        })
        .into()
}

fn warning_color_for(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        theme::rgb8(0xF5, 0xB9, 0x42)
    } else {
        theme::rgb8(0x9A, 0x5B, 0x00)
    }
}

fn window_bg_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_primary)),
        border: Border::default(),
        shadow: Shadow::default(),
    }
}

fn sidebar_container_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_action_menu)),
        border: Border::default(),
        shadow: Shadow::default(),
    }
}

fn card_container_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_action_menu)),
        border: Border {
            color: t.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn list_item_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_input)),
        border: Border {
            color: t.border_subtle,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn action_bar_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(t.bg_action_menu)),
        border: Border::default(),
        shadow: Shadow::default(),
    }
}

fn confirm_bar_style(theme: &Theme) -> container::Style {
    let t = theme::tokens_for_theme(theme);
    let warn = warning_color_for(theme);
    container::Style {
        text_color: Some(t.text_primary),
        background: Some(Background::Color(Color { a: 0.16, ..warn })),
        border: Border {
            color: Color { a: 0.45, ..warn },
            width: 1.0,
            radius: 0.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn sidebar_item_style(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let t = theme::tokens_for_theme(theme);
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

        button::Style {
            background,
            text_color: if selected {
                t.text_primary
            } else {
                t.text_secondary
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

fn primary_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let t = theme::tokens_for_theme(theme);
    let is_dark = theme.extended_palette().is_dark;
    let fg = if is_dark {
        theme::rgb8(0x0F, 0x17, 0x2A)
    } else {
        theme::rgb8(0xFF, 0xFF, 0xFF)
    };
    let bg = match status {
        button::Status::Active => t.accent,
        button::Status::Hovered | button::Status::Pressed => t.accent_selected,
        button::Status::Disabled => Color { a: 0.35, ..t.accent },
    };

    button::Style {
        background: Some(Background::Color(bg)),
        text_color: match status {
            button::Status::Disabled => t.text_muted,
            _ => fg,
        },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn secondary_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let t = theme::tokens_for_theme(theme);
    let bg = match status {
        button::Status::Active => t.bg_input,
        button::Status::Hovered | button::Status::Pressed => t.bg_hover,
        button::Status::Disabled => Color {
            a: 0.45,
            ..t.bg_input
        },
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: match status {
            button::Status::Disabled => t.text_muted,
            _ => t.text_primary,
        },
        border: Border {
            color: t.border_outer,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn danger_button_style(theme: &Theme, status: button::Status) -> button::Style {
    let t = theme::tokens_for_theme(theme);
    let bg = match status {
        button::Status::Active => Color {
            a: 0.12,
            ..t.danger_text
        },
        button::Status::Hovered | button::Status::Pressed => Color {
            a: 0.24,
            ..t.danger_text
        },
        button::Status::Disabled => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: match status {
            button::Status::Disabled => t.text_muted,
            _ => t.danger_text,
        },
        border: Border {
            color: Color {
                a: 0.45,
                ..t.danger_text
            },
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
    }
}

fn chip_button_style(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let t = theme::tokens_for_theme(theme);
        let (bg, border_color, fg) = if selected {
            (t.bg_selected, t.accent, t.accent_selected)
        } else {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => t.bg_hover,
                _ => t.bg_input,
            };
            (bg, t.border_outer, t.text_primary)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                color: border_color,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

fn secondary_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(theme::tokens_for_theme(theme).text_secondary),
    }
}

fn muted_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(theme::tokens_for_theme(theme).text_muted),
    }
}

fn danger_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(theme::tokens_for_theme(theme).danger_text),
    }
}

fn accent_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(theme::tokens_for_theme(theme).accent_selected),
    }
}

fn warning_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(warning_color_for(theme)),
    }
}

fn success_text_style(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(theme.extended_palette().success.base.color),
    }
}
