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
