use std::path::PathBuf;

use iced::event;
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{self, Key, Location, Modifiers};
use iced::Font;
use kasumi_core::ipc::{DaemonToUi, UiToDaemon};
use kasumi_core::model::{
    Action, MonitorPolicy, SearchItem, ACTION_COPY_PATH, ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED,
    ACTION_OPEN_DIR,
};
use tokio::sync::mpsc;

use super::{
    compute_minimal_scroll_offset, default_ui_font, step_index, truncate_middle, AppConfig,
    KasumiApp, Message, ROW_HEIGHT, ROW_SPACING,
};
use crate::ipc_client::IpcEvent;

fn sample_config(start_hidden: bool) -> AppConfig {
    AppConfig {
        endpoint: "test-ipc".to_string(),
        ui_trim_after_secs: kasumi_core::config::DEFAULT_UI_TRIM_AFTER_SECS,
        ui_idle_timeout_secs: 300,
        icons_dir: PathBuf::from("/tmp/kasumi-test-icons"),
        reset_ime_on_show: true,
        monitor_policy: MonitorPolicy::Cursor,
        start_hidden,
    }
}

fn sample_app_item(id: &str, title: &str) -> SearchItem {
    SearchItem {
        id: id.to_string(),
        provider_id: "apps".to_string(),
        title: title.to_string(),
        subtitle: Some(format!(r"C:\Program Files\{title}\{id}.exe")),
        icon: None,
        score: 100,
        actions: vec![
            Action {
                id: ACTION_LAUNCH.to_string(),
                label: "起動".to_string(),
            },
            Action {
                id: ACTION_LAUNCH_ELEVATED.to_string(),
                label: "管理者として実行".to_string(),
            },
            Action {
                id: ACTION_OPEN_DIR.to_string(),
                label: "インストール先を開く".to_string(),
            },
            Action {
                id: ACTION_COPY_PATH.to_string(),
                label: "パスをコピー".to_string(),
            },
        ],
    }
}

fn press_key(app: &mut KasumiApp, key: Key, code: Code, modifiers: Modifiers) {
    let ev = keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: Physical::Code(code),
        location: Location::Standard,
        modifiers,
        text: None,
    };
    let _ = app.update(Message::KeyboardEvent(ev, event::Status::Ignored));
}

fn release_key(app: &mut KasumiApp, key: Key, modifiers: Modifiers) {
    let ev = keyboard::Event::KeyReleased {
        key,
        location: Location::Standard,
        modifiers,
    };
    let _ = app.update(Message::KeyboardEvent(ev, event::Status::Ignored));
}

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

#[test]
fn truncate_middle_handles_utf8_and_preserves_ends() {
    assert_eq!(truncate_middle("short.exe", 60), "short.exe");
    let long = r"C:\Users\misty\AppData\Local\Programs\Microsoft VS Code\bin\Code.exe";
    let truncated = truncate_middle(long, 32);
    assert_eq!(truncated.chars().count(), 32);
    assert!(truncated.starts_with(r"C:\Users\misty"));
    assert!(truncated.ends_with("Code.exe"));
    assert!(truncated.contains('…'));

    let jp = "あいうえおかきくけこさしすせそたちつてと";
    let jp_trunc = truncate_middle(jp, 9);
    assert_eq!(jp_trunc.chars().count(), 9);
    assert!(jp_trunc.starts_with("あいうえ"));
    assert!(jp_trunc.ends_with("ちつてと"));
}

#[test]
fn page_nav_ctrl_u_shift_esc_and_post_grace_focus() {
    let (mut app, _) = KasumiApp::new(sample_config(false));
    let items: Vec<SearchItem> = (0..10)
        .map(|i| sample_app_item(&format!("app_{i}"), &format!("App {i}")))
        .collect();
    app.seq = 1;
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::SearchResults {
        seq: 1,
        items,
    })));
    press_key(&mut app, Key::Named(Named::PageDown), Code::PageDown, Modifiers::default());
    assert_eq!(app.selected_index, 6);
    press_key(&mut app, Key::Named(Named::End), Code::End, Modifiers::CTRL);
    assert_eq!(app.selected_index, 9);
    press_key(&mut app, Key::Named(Named::Home), Code::Home, Modifiers::CTRL);
    assert_eq!(app.selected_index, 0);

    app.query = "abc".to_string();
    press_key(&mut app, Key::Character("u".into()), Code::KeyU, Modifiers::CTRL);
    assert!(app.query.is_empty());

    app.query = "xyz".to_string();
    press_key(&mut app, Key::Named(Named::Escape), Code::Escape, Modifiers::SHIFT);
    assert!(!app.visible);

    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Show)));
    let gen = app.show_generation;
    let _ = app.update(Message::ForegroundVerified(gen, false));
    assert!(!app.visible);
}

#[test]
fn step_index_wraps_on_tap_and_clamps_on_repeat() {
    assert_eq!(step_index(2, 3, true, false), 0);
    assert_eq!(step_index(2, 3, true, true), 2);
    assert_eq!(step_index(0, 3, false, false), 2);
    assert_eq!(step_index(0, 3, false, true), 0);
}

#[test]
fn minimal_scroll_moves_only_when_row_leaves_viewport() {
    let vp_h = 240.0;
    // Rows 0, 1, 2 fit comfortably inside [0, 240]; must return None (no movement).
    assert_eq!(compute_minimal_scroll_offset(0, 10, None, 0.0, vp_h), None);
    assert_eq!(compute_minimal_scroll_offset(1, 10, None, 0.0, vp_h), None);
    assert_eq!(compute_minimal_scroll_offset(2, 10, None, 0.0, vp_h), None);

    // Row 5 overflows bottom of [0, 240] -> scrolls down minimally.
    let down_y = compute_minimal_scroll_offset(5, 10, None, 0.0, vp_h).expect("should scroll down");
    assert!(down_y > 0.0);
    // Once scrolled to `down_y`, row 5 is inside viewport -> None.
    assert_eq!(compute_minimal_scroll_offset(5, 10, None, down_y, vp_h), None);

    // Moving back up above `down_y` scrolls minimally to top of row 1.
    let up_y = compute_minimal_scroll_offset(1, 10, None, down_y, vp_h).expect("should scroll up");
    assert!(up_y < down_y);
    assert!((up_y - (4.0 + (ROW_HEIGHT + ROW_SPACING))).abs() < 0.01);
}

#[test]
fn hidden_prewarm_and_flicker_free_hide_show_cycle() {
    let (mut app, _) = KasumiApp::new(sample_config(true));
    assert!(!app.visible);
    assert!(app.shown_at.is_none());
    assert!(app.hidden_since.is_some());

    let (tx, mut rx) = mpsc::unbounded_channel();
    let _ = app.update(Message::Ipc(IpcEvent::Connected(tx)));
    // Prewarm search is sent immediately even while hidden.
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Search {
            seq: 1,
            query: String::new()
        }
    );

    let items = vec![sample_app_item("vscode", "Visual Studio Code")];
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::SearchResults {
        seq: 1,
        items,
    })));
    assert_eq!(app.results.len(), 1);

    // Showing window keeps prewarmed `results` intact (zero first-frame flicker) and refreshes.
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Show)));
    assert!(app.visible);
    assert_eq!(app.results.len(), 1);
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Search {
            seq: 2,
            query: String::new()
        }
    );

    // Hiding sends WindowHidden AND prewarms empty query in background.
    let _ = app.update(Message::QueryChanged("vsc".to_string()));
    let _ = rx.try_recv().unwrap();
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Hide)));
    assert!(!app.visible);
    assert!(app.query.is_empty());
    assert_eq!(rx.try_recv().unwrap(), UiToDaemon::WindowHidden);
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Search {
            seq: 4,
            query: String::new()
        }
    );
}

#[test]
fn action_menu_direct_shortcuts_and_two_stage_escape() {
    let (mut app, _) = KasumiApp::new(sample_config(false));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _ = app.update(Message::Ipc(IpcEvent::Connected(tx)));
    let _ = rx.try_recv().unwrap();

    let items = vec![
        sample_app_item("vscode", "VS Code"),
        sample_app_item("wt", "Windows Terminal"),
        sample_app_item("notepad", "Notepad"),
    ];
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::SearchResults {
        seq: 1,
        items,
    })));
    app.query = "code".to_string();

    // Tab opens inline action menu, Down selects elevated, Enter executes with query.
    press_key(&mut app, Key::Named(Named::Tab), Code::Tab, Modifiers::default());
    assert_eq!(app.action_menu_index, Some(0));
    press_key(
        &mut app,
        Key::Named(Named::ArrowDown),
        Code::ArrowDown,
        Modifiers::default(),
    );
    release_key(&mut app, Key::Named(Named::ArrowDown), Modifiers::default());
    assert_eq!(app.action_menu_index, Some(1));

    // Stage 1 Escape closes only the action menu without clearing query or hiding.
    press_key(&mut app, Key::Named(Named::Escape), Code::Escape, Modifiers::default());
    assert_eq!(app.action_menu_index, None);
    assert_eq!(app.query, "code");
    assert!(app.visible);

    // Direct modifiers: Ctrl+Shift+Enter -> launch_elevated, Ctrl+Enter -> open_dir, Ctrl+Shift+C -> copy_path
    press_key(
        &mut app,
        Key::Named(Named::Enter),
        Code::Enter,
        Modifiers::CTRL | Modifiers::SHIFT,
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Execute {
            item_id: "vscode".to_string(),
            action_id: ACTION_LAUNCH_ELEVATED.to_string(),
            query: "code".to_string(),
        }
    );

    press_key(&mut app, Key::Named(Named::Enter), Code::Enter, Modifiers::CTRL);
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Execute {
            item_id: "vscode".to_string(),
            action_id: ACTION_OPEN_DIR.to_string(),
            query: "code".to_string(),
        }
    );

    press_key(
        &mut app,
        Key::Character("C".into()),
        Code::KeyC,
        Modifiers::CTRL | Modifiers::SHIFT,
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Execute {
            item_id: "vscode".to_string(),
            action_id: ACTION_COPY_PATH.to_string(),
            query: "code".to_string(),
        }
    );

    // Alt+2 launches second candidate directly.
    press_key(&mut app, Key::Character("2".into()), Code::Digit2, Modifiers::ALT);
    assert_eq!(
        rx.try_recv().unwrap(),
        UiToDaemon::Execute {
            item_id: "wt".to_string(),
            action_id: ACTION_LAUNCH.to_string(),
            query: "code".to_string(),
        }
    );

    // Stage 2 Escape clears non-empty query & error message; Stage 3 Escape hides window.
    app.error_message = Some("起動エラー".to_string());
    press_key(&mut app, Key::Named(Named::Escape), Code::Escape, Modifiers::default());
    assert!(app.query.is_empty());
    assert!(app.error_message.is_none());
    assert!(app.visible);
    let _ = rx.try_recv().unwrap();

    press_key(&mut app, Key::Named(Named::Escape), Code::Escape, Modifiers::default());
    assert!(!app.visible);
}

#[test]
fn ime_composition_and_commit_grace_block_navigation_and_submit() {
    let (mut app, _) = KasumiApp::new(sample_config(false));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _ = app.update(Message::Ipc(IpcEvent::Connected(tx)));
    let _ = rx.try_recv().unwrap();

    let items = vec![
        sample_app_item("a", "Alpha"),
        sample_app_item("b", "Beta"),
    ];
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::SearchResults {
        seq: 1,
        items,
    })));

    // Preedit active -> ArrowDown, Ctrl+N, Tab must NOT hijack IME candidate selection.
    app.on_ime_preedit("めも");
    assert!(app.ime_composing);
    press_key(
        &mut app,
        Key::Named(Named::ArrowDown),
        Code::ArrowDown,
        Modifiers::default(),
    );
    press_key(&mut app, Key::Character("n".into()), Code::KeyN, Modifiers::CTRL);
    press_key(&mut app, Key::Named(Named::Tab), Code::Tab, Modifiers::default());
    assert_eq!(app.selected_index, 0);
    assert_eq!(app.action_menu_index, None);

    // Commit triggers 50ms grace period blocking accidental Enter launch.
    app.on_ime_commit();
    assert!(!app.ime_composing);
    press_key(&mut app, Key::Named(Named::Enter), Code::Enter, Modifiers::default());
    assert!(rx.try_recv().is_err());

    app.on_ime_closed();
    assert!(!app.ime_composing);
}

#[test]
fn idle_stage1_trim_clears_icon_cache_and_resets_on_show() {
    let dir = std::env::temp_dir().join(format!("kasumi-idle-trim-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let icon_path = dir.join("sample.png");
    std::fs::write(&icon_path, b"\x89PNG\r\n\x1a\nfake").unwrap();

    let (mut app, _) = KasumiApp::new(sample_config(true));
    assert!(!app.visible);
    assert!(!app.working_set_trimmed);
    assert!(app.icon_cache.get_or_load(&icon_path).is_some());
    assert!(!app.icon_cache.is_empty());

    let gen = app.idle_generation;
    let _ = app.update(Message::IdleTrim(gen));
    assert!(app.working_set_trimmed);
    assert!(app.icon_cache.is_empty());

    // Re-showing window invalidates idle generation and clears trimmed flag.
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Show)));
    assert!(app.visible);
    assert!(!app.working_set_trimmed);
    assert_ne!(app.idle_generation, gen);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_idle_generation_timers_are_ignored_for_trim_and_shutdown() {
    let dir = std::env::temp_dir().join(format!("kasumi-idle-gen-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let icon_path = dir.join("sample.png");
    std::fs::write(&icon_path, b"\x89PNG\r\n\x1a\nfake").unwrap();

    let (mut app, _) = KasumiApp::new(sample_config(true));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _ = app.update(Message::Ipc(IpcEvent::Connected(tx)));
    let _ = rx.try_recv().unwrap(); // initial prewarm search

    let old_gen = app.idle_generation;
    assert!(app.icon_cache.get_or_load(&icon_path).is_some());

    // Show window -> invalidates `old_gen`.
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Show)));
    let _ = rx.try_recv().unwrap(); // refresh search on show

    // Stale timers firing after re-show must be ignored.
    let _ = app.update(Message::IdleTrim(old_gen));
    let _ = app.update(Message::IdleShutdown(old_gen));
    assert!(!app.working_set_trimmed);
    assert!(!app.icon_cache.is_empty());
    assert!(rx.try_recv().is_err());

    // Hide again -> creates a newer generation; `old_gen` must still be ignored while hidden.
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Hide)));
    let _ = rx.try_recv().unwrap(); // WindowHidden
    let _ = rx.try_recv().unwrap(); // prewarm search
    let new_gen = app.idle_generation;
    assert_ne!(new_gen, old_gen);

    let _ = app.update(Message::IdleTrim(old_gen));
    let _ = app.update(Message::IdleShutdown(old_gen));
    assert!(!app.working_set_trimmed);
    assert!(!app.icon_cache.is_empty());
    assert!(rx.try_recv().is_err());

    // Current generation triggers ShutdownNotice.
    let _ = app.update(Message::IdleShutdown(new_gen));
    assert_eq!(rx.try_recv().unwrap(), UiToDaemon::ShutdownNotice);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn idle_shutdown_does_not_exit_when_timeout_is_zero_and_config_updates_trim() {
    let mut cfg = sample_config(true);
    cfg.ui_idle_timeout_secs = 0;
    let (mut app, _) = KasumiApp::new(cfg);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let _ = app.update(Message::Ipc(IpcEvent::Connected(tx)));
    let _ = rx.try_recv().unwrap(); // initial prewarm search

    let gen = app.idle_generation;
    let _ = app.update(Message::IdleShutdown(gen));
    assert!(rx.try_recv().is_err());

    // ConfigUpdated applies ui_trim_after_secs, theme, and reschedules idle generation while hidden.
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::ConfigUpdated {
        ui_idle_timeout_secs: 0,
        reset_ime_on_show: false,
        monitor_policy: MonitorPolicy::Primary,
        theme: kasumi_core::ThemePreference::Light,
        ui_trim_after_secs: 15,
    })));
    assert_eq!(app.ui_trim_after_secs, 15);
    assert_eq!(app.ui_idle_timeout_secs, 0);
    assert!(app.is_light_theme);
    assert_ne!(app.idle_generation, gen);

    // Launcher ignores settings-specific daemon responses safely.
    let _ = app.update(Message::Ipc(IpcEvent::Message(
        DaemonToUi::ConfigReloadResult {
            ok: true,
            hotkey_label: "Alt+Space".to_string(),
            hotkey_conflict: false,
            autostart_synced: true,
            rescan_triggered: false,
            error: None,
        },
    )));
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::DaemonStatus {
        hotkey_label: "Alt+Space".to_string(),
        hotkey_conflict: false,
        autostart_enabled: false,
        is_scanning: false,
    })));
    assert!(rx.try_recv().is_err());
}

#[test]
fn compute_idle_schedule_boundary_cases() {
    use std::time::Duration;
    use super::app_window::compute_idle_schedule;

    // 通常ケース: 経過時間差し引き
    assert_eq!(
        compute_idle_schedule(30, 300, false, Duration::from_secs(10)),
        (Some(Duration::from_secs(20)), Some(Duration::from_secs(290)))
    );

    // 超過時は 0s に saturate
    assert_eq!(
        compute_idle_schedule(30, 300, false, Duration::from_secs(500)),
        (Some(Duration::ZERO), Some(Duration::ZERO))
    );

    // skip_trim: ui_idle_timeout_secs > 0 かつ ui_trim_after_secs >= ui_idle_timeout_secs
    assert_eq!(
        compute_idle_schedule(300, 300, false, Duration::ZERO),
        (None, Some(Duration::from_secs(300)))
    );
    assert_eq!(
        compute_idle_schedule(600, 300, false, Duration::from_secs(50)),
        (None, Some(Duration::from_secs(250)))
    );

    // ui_trim_after_secs == 0 の場合は trim 無効
    assert_eq!(
        compute_idle_schedule(0, 300, false, Duration::ZERO),
        (None, Some(Duration::from_secs(300)))
    );
    assert_eq!(
        compute_idle_schedule(0, 0, false, Duration::ZERO),
        (None, None)
    );

    // working_set_trimmed == true の場合は trim 再スケジュールしない
    assert_eq!(
        compute_idle_schedule(30, 300, true, Duration::from_secs(40)),
        (None, Some(Duration::from_secs(260)))
    );
    // ui_idle_timeout_secs == 0 で trim のみ有効なケース
    assert_eq!(
        compute_idle_schedule(30, 0, false, Duration::from_secs(5)),
        (Some(Duration::from_secs(25)), None)
    );
}

#[test]
fn config_updated_only_reschedules_idle_when_hidden_and_idle_secs_changed() {
    // start_hidden = false の初回状態で idle_generation == 0
    let (mut app, _) = KasumiApp::new(sample_config(false));
    assert!(app.visible);
    assert_eq!(app.idle_generation, 0);
    assert!(app.idle_task_handles.is_empty());

    // visible == true 中は idle 設定が変わっても idle_generation は変化しない
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::ConfigUpdated {
        ui_idle_timeout_secs: 600,
        reset_ime_on_show: false,
        monitor_policy: MonitorPolicy::Primary,
        theme: kasumi_core::ThemePreference::Light,
        ui_trim_after_secs: 45,
    })));
    assert_eq!(app.idle_generation, 0);
    assert!(app.idle_task_handles.is_empty());
    assert_eq!(app.ui_idle_timeout_secs, 600);
    assert_eq!(app.ui_trim_after_secs, 45);
    assert!(app.is_light_theme);

    // 非表示へ移行すると idle_generation が進みハンドルが保持される
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Hide)));
    assert!(!app.visible);
    let hidden_gen = app.idle_generation;
    assert_eq!(hidden_gen, 1);
    assert_eq!(app.idle_task_handles.len(), 2);

    // 非表示中でもテーマ変更のみ（idle 秒数が同じ）の ConfigUpdated では idle_generation が変化しない
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::ConfigUpdated {
        ui_idle_timeout_secs: 600,
        reset_ime_on_show: true,
        monitor_policy: MonitorPolicy::Cursor,
        theme: kasumi_core::ThemePreference::Dark,
        ui_trim_after_secs: 45,
    })));
    assert!(!app.is_light_theme);
    assert_eq!(app.idle_generation, hidden_gen);

    // 再表示すると保持していた idle_task_handles が abort & clear される
    let _ = app.update(Message::Ipc(IpcEvent::Message(DaemonToUi::Show)));
    assert!(app.visible);
    assert!(app.idle_task_handles.is_empty());
}

#[test]
fn duplicate_or_disabled_idle_trim_is_ignored() {
    let dir = std::env::temp_dir().join(format!("kasumi-dup-trim-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let icon_path = dir.join("sample.png");
    std::fs::write(&icon_path, b"\x89PNG\r\n\x1a\nfake").unwrap();

    // 重複 IdleTrim 無視テスト
    let (mut app, _) = KasumiApp::new(sample_config(true));
    let gen = app.idle_generation;
    assert!(app.icon_cache.get_or_load(&icon_path).is_some());
    let _ = app.update(Message::IdleTrim(gen));
    assert!(app.working_set_trimmed);
    assert!(app.icon_cache.is_empty());

    // 再度アイコンをキャッシュした状態で同じ gen の IdleTrim を再送しても無視される
    assert!(app.icon_cache.get_or_load(&icon_path).is_some());
    let _ = app.update(Message::IdleTrim(gen));
    assert!(!app.icon_cache.is_empty());

    // ui_trim_after_secs == 0 の場合は IdleTrim が無視される
    let mut disabled_cfg = sample_config(true);
    disabled_cfg.ui_trim_after_secs = 0;
    let (mut app2, _) = KasumiApp::new(disabled_cfg);
    let gen2 = app2.idle_generation;
    assert!(app2.icon_cache.get_or_load(&icon_path).is_some());
    let _ = app2.update(Message::IdleTrim(gen2));
    assert!(!app2.working_set_trimmed);
    assert!(!app2.icon_cache.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}
