#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;

use kasumi_core::UiToDaemon;
use kasumi_daemon::{run_daemon_with_options, send_cli_command, DaemonOptions};
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    AutoLaunch,
    Daemon,
    Show,
    Toggle,
    Ui,
    Settings,
    EnableAutostart,
    DisableAutostart,
    CheckUpdate,
    Update,
    Version,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    mode: Mode,
    config_path: Option<PathBuf>,
    ui_hidden: bool,
}

fn parse_args<I: IntoIterator<Item = OsString>>(args: I) -> Result<CliArgs, String> {
    let mut iter = args.into_iter();
    let _ = iter.next();
    let mut mode: Option<Mode> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut ui_hidden = false;

    while let Some(arg) = iter.next() {
        let Some(s) = arg.to_str() else {
            return Err(format!("不正な UTF-8 引数です: {:?}", arg));
        };
        match s {
            "--wait-pid" => { let _ = iter.next(); }
            "--daemon" => set_mode(&mut mode, Mode::Daemon)?,
            "--show" => set_mode(&mut mode, Mode::Show)?,
            "--toggle" => set_mode(&mut mode, Mode::Toggle)?,
            "--ui" => set_mode(&mut mode, Mode::Ui)?,
            "--settings" => set_mode(&mut mode, Mode::Settings)?,
            "--hidden" => ui_hidden = true,
            "--enable-autostart" => set_mode(&mut mode, Mode::EnableAutostart)?,
            "--disable-autostart" => set_mode(&mut mode, Mode::DisableAutostart)?,
            "--check-update" => set_mode(&mut mode, Mode::CheckUpdate)?,
            "--update" => set_mode(&mut mode, Mode::Update)?,
            "--version" | "-V" => set_mode(&mut mode, Mode::Version)?,
            "--help" | "-h" => set_mode(&mut mode, Mode::Help)?,
            "--config" => {
                let v = iter.next().ok_or_else(|| "`--config` にはファイルパスを指定してください".to_string())?;
                if v.is_empty() { return Err("`--config` のファイルパスが空です".to_string()); }
                config_path = Some(PathBuf::from(v));
            }
            other if other.starts_with("--config=") => {
                let v = &other["--config=".len()..];
                if v.is_empty() { return Err("`--config=` のファイルパスが空です".to_string()); }
                config_path = Some(PathBuf::from(v));
            }
            other => return Err(format!("不明な引数です: `{other}`\n使い方は `kasumi --help` を確認してください。")),
        }
    }
    let mode = mode.unwrap_or(Mode::AutoLaunch);
    if ui_hidden && mode != Mode::Ui {
        return Err("`--hidden` は `--ui` と同時に指定してください".to_string());
    }
    Ok(CliArgs { mode, config_path, ui_hidden })
}
fn set_mode(slot: &mut Option<Mode>, next: Mode) -> Result<(), String> {
    if let Some(existing) = slot {
        if *existing != next {
            return Err(format!(
                "実行モードを同時に複数指定することはできません ({existing:?} と {next:?})"
            ));
        }
    }
    *slot = Some(next);
    Ok(())
}

fn print_help() {
    println!(
        "Kasumi v{VERSION} - Lightweight, keyboard-first application launcher\n\nUSAGE:\n    kasumi [MODE] [OPTIONS]\n\nMODES:\n    (引数なし)             未起動なら起動して画面表示、常駐中ならランチャーを表示\n    --daemon               バックグラウンドでサイレント常駐\n    --show                 ランチャーを表示（未起動ならデーモン起動＋表示）\n    --toggle               ランチャー表示/非表示を切替（未起動なら起動＋表示）\n    --ui [--hidden]        検索ウィンドウ UI プロセスとして起動\n    --settings             設定ウィンドウ (GUI) を開く\n    --enable-autostart     OS ログイン時の自動起動を有効化\n    --disable-autostart    OS ログイン時の自動起動を無効化\n    --check-update         GitHub Releases の最新バージョンを確認\n    --update               最新バージョンをダウンロード・検証して自己更新\n\nOPTIONS:\n    --config <PATH>        使用する config.toml のパスを指定\n    -V, --version          バージョン情報を表示\n    -h, --help             このヘルプメッセージを表示"
    );
}

fn init_tracing() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    if let Ok(log_path) = std::env::var("KASUMI_LOG_FILE") {
        {
            let log_p = std::path::Path::new(&log_path);
            if let Ok(meta) = std::fs::metadata(log_p) {
                if meta.len() > 1_048_576 {
                    let mut old_os = log_p.as_os_str().to_os_string();
                    old_os.push(".old");
                    let _ = std::fs::rename(log_p, std::path::PathBuf::from(old_os));
                }
            }
        }
        let trimmed = log_path.trim();
        if !trimmed.is_empty() {
            if let Ok(file) = OpenOptions::new().create(true).append(true).open(trimmed) {
                let _ = tracing_subscriber::fmt()
                    .with_env_filter(env_filter)
                    .with_target(true)
                    .with_ansi(false)
                    .with_writer(Mutex::new(file))
                    .try_init();
                return;
            }
        }
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(true)
        .try_init();
}

fn daemon_mutex_name() -> String {
    kasumi_core::daemon_mutex_name()
}

fn run_or_signal(config_path: Option<PathBuf>, show_on_startup: bool, cmd: Option<UiToDaemon>) -> Result<(), String> {
    let mutex_name = daemon_mutex_name();
    let rt = || tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).thread_keep_alive(std::time::Duration::from_secs(10)).build().map_err(|e| format!("Tokio 初期化失敗: {e}"));
    match kasumi_platform::try_acquire_single_instance(&mutex_name) {
        Ok(Some(_guard)) => {
            info!(version = VERSION, ?config_path, show_on_startup, "Kasumi デーモンを起動します");
            rt()?.block_on(run_daemon_with_options(DaemonOptions { config_path, show_on_startup })).map_err(|e| format!("デーモン実行エラー: {e}"))
        }
        Ok(None) => match cmd {
            Some(c) => rt()?.block_on(send_cli_command(c)).map_err(|e| format!("IPC コマンド送信失敗: {e}")),
            None => { info!(mutex = %mutex_name, "Kasumi デーモンは既に起動しています。"); Ok(()) }
        },
        Err(e) => Err(format!("多重起動防止ロックの取得に失敗しました: {e}")),
    }
}

fn run_enable_autostart() -> Result<(), String> {
    let current_exe = std::env::current_exe()
        .map_err(|err| format!("現在の実行ファイルパスの取得に失敗しました: {err}"))?;

    let manager = kasumi_platform::default_autostart_manager();
    manager
        .enable(&current_exe)
        .map_err(|err| format!("自動起動の有効化に失敗しました: {err}"))?;

    println!("自動起動を有効にしました: {}", current_exe.display());
    Ok(())
}

fn run_disable_autostart() -> Result<(), String> {
    let manager = kasumi_platform::default_autostart_manager();
    manager
        .disable()
        .map_err(|err| format!("自動起動の無効化に失敗しました: {err}"))?;

    println!("自動起動を無効にしました。");
    Ok(())
}

fn run_check_update() -> Result<(), String> {
    let updater = kasumi_platform::default_updater();
    let rel = updater
        .fetch_latest_release(VERSION)
        .map_err(|err| format!("アップデートの確認に失敗しました: {err}"))?;
    if kasumi_core::is_newer_version(VERSION, &rel.version) {
        println!(
            "新しいバージョン v{} が利用可能です: {} (kasumi --update で更新できます)",
            rel.version, rel.html_url
        );
    } else {
        println!("Kasumi v{VERSION} は最新バージョンです。");
    }
    Ok(())
}

fn run_self_update() -> Result<(), String> {
    let updater = kasumi_platform::default_updater();
    let rel = updater
        .fetch_latest_release(VERSION)
        .map_err(|err| format!("アップデートの確認に失敗しました: {err}"))?;
    if !kasumi_core::is_newer_version(VERSION, &rel.version) {
        println!("Kasumi v{VERSION} は既に最新バージョンです。");
        return Ok(());
    }
    let current_exe = std::env::current_exe()
        .map_err(|err| format!("現在の実行ファイルパスの取得に失敗しました: {err}"))?;
    println!("Kasumi v{} をダウンロード・検証しています...", rel.version);
    updater
        .download_and_spawn_update(&rel, &current_exe)
        .map_err(|err| format!("アップデートの適用に失敗しました: {err}"))?;
    println!("アップデートを開始しました。");
    Ok(())
}

fn run_settings_window(config_path: Option<PathBuf>) -> Result<(), String> {
    let mutex_name = kasumi_core::settings_mutex_name();
    match kasumi_platform::try_acquire_single_instance(&mutex_name) {
        Ok(Some(_guard)) => {
            info!(
                version = VERSION,
                ?config_path,
                "Kasumi 設定ウィンドウを起動します"
            );
            kasumi_ui::run_settings(config_path)
        }
        Ok(None) => {
            info!(
                mutex = %mutex_name,
                "Kasumi 設定ウィンドウは既に起動しています。"
            );
            Ok(())
        }
        Err(e) => Err(format!(
            "設定ウィンドウの多重起動防止ロック取得に失敗しました: {e}"
        )),
    }
}

fn main() -> ExitCode {
    kasumi_platform::harden_process_security();
    if let Some(code) = handle_early_v04_cli_flags() {
        return std::process::ExitCode::from(code);
    }
    kasumi_platform::attach_parent_console();
    kasumi_platform::cleanup_old_executable();
    let cli = match parse_args(std::env::args_os()) {
        Ok(c) => c,
        Err(e) => { eprintln!("エラー: {e}"); return ExitCode::FAILURE; }
    };
    match cli.mode {
        Mode::Version => { println!("kasumi {VERSION}"); return ExitCode::SUCCESS; }
        Mode::Help => { print_help(); return ExitCode::SUCCESS; }
        _ => {}
    }
    init_tracing();
    let res = match cli.mode {
        Mode::AutoLaunch | Mode::Show => run_or_signal(cli.config_path, true, Some(UiToDaemon::TriggerShow)),
        Mode::Toggle => run_or_signal(cli.config_path, true, Some(UiToDaemon::TriggerToggle)),
        Mode::Daemon => run_or_signal(cli.config_path, false, None),
        Mode::Ui => kasumi_ui::run_ui_with_options(cli.config_path, cli.ui_hidden).map_err(|e| format!("UI 実行エラー: {e}")),
        Mode::Settings => run_settings_window(cli.config_path),
        Mode::EnableAutostart => run_enable_autostart(),
        Mode::DisableAutostart => run_disable_autostart(),
        Mode::CheckUpdate => run_check_update(),
        Mode::Update => run_self_update(),
        Mode::Version | Mode::Help => unreachable!(),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { error!("{e}"); eprintln!("エラー: {e}"); ExitCode::FAILURE }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn os_args(items: &[&str]) -> Vec<OsString> { items.iter().map(OsString::from).collect() }

    #[test]
    fn defaults_to_autolaunch() {
        let p = parse_args(os_args(&["kasumi"])).unwrap();
        assert_eq!(p.mode, Mode::AutoLaunch);
        assert!(!p.ui_hidden);
        assert_eq!(parse_args(os_args(&["kasumi", "--config", "a.toml"])).unwrap().mode, Mode::AutoLaunch);
    }

    #[test]
    fn parses_daemon_show_toggle_and_ui_hidden() {
        assert_eq!(parse_args(os_args(&["kasumi", "--daemon", "--config", "c.toml"])).unwrap().mode, Mode::Daemon);
        assert_eq!(parse_args(os_args(&["kasumi", "--show"])).unwrap().mode, Mode::Show);
        assert_eq!(parse_args(os_args(&["kasumi", "--toggle"])).unwrap().mode, Mode::Toggle);
        let ui = parse_args(os_args(&["kasumi", "--ui", "--hidden", "--config=/tmp/k.toml"])).unwrap();
        assert_eq!(ui.mode, Mode::Ui);
        assert!(ui.ui_hidden);
        assert_eq!(ui.config_path, Some(PathBuf::from("/tmp/k.toml")));
    }

    #[test]
    fn parses_autostart_meta_and_rejects_errors() {
        assert_eq!(parse_args(os_args(&["kasumi", "--enable-autostart"])).unwrap().mode, Mode::EnableAutostart);
        assert_eq!(parse_args(os_args(&["kasumi", "--disable-autostart"])).unwrap().mode, Mode::DisableAutostart);
        assert_eq!(parse_args(os_args(&["kasumi", "--check-update"])).unwrap().mode, Mode::CheckUpdate);
        assert_eq!(parse_args(os_args(&["kasumi", "--update"])).unwrap().mode, Mode::Update);
        assert_eq!(parse_args(os_args(&["kasumi", "-V"])).unwrap().mode, Mode::Version);
        assert_eq!(parse_args(os_args(&["kasumi", "-h"])).unwrap().mode, Mode::Help);
        assert!(parse_args(os_args(&["kasumi", "--check-update", "--update"])).unwrap_err().contains("複数指定"));
        assert!(parse_args(os_args(&["kasumi", "--daemon", "--ui"])).unwrap_err().contains("複数指定"));
        assert!(parse_args(os_args(&["kasumi", "--show", "--hidden"])).is_err());
        assert!(parse_args(os_args(&["kasumi", "--config"])).is_err());
        assert!(parse_args(os_args(&["kasumi", "--unknown"])).is_err());
    }

    #[test]
    fn parses_settings_mode_and_rejects_conflicts() {
        let s = parse_args(os_args(&["kasumi", "--settings"])).unwrap();
        assert_eq!(s.mode, Mode::Settings);
        assert_eq!(s.config_path, None);
        assert!(!s.ui_hidden);

        let s_cfg = parse_args(os_args(&["kasumi", "--settings", "--config", "custom.toml"])).unwrap();
        assert_eq!(s_cfg.mode, Mode::Settings);
        assert_eq!(s_cfg.config_path, Some(PathBuf::from("custom.toml")));

        assert!(parse_args(os_args(&["kasumi", "--settings", "--daemon"])).unwrap_err().contains("複数指定"));
        assert!(parse_args(os_args(&["kasumi", "--settings", "--hidden"])).is_err());
    }
}


fn handle_early_v04_cli_flags() -> Option<u8> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wait-pid" => {
                if let Some(pid_str) = args.get(i + 1) {
                    if let Ok(pid) = pid_str.parse::<u32>() {
                        kasumi_platform::wait_for_process_exit(pid, 15_000);
                    }
                    i += 2;
                    continue;
                }
            }
            "--check-config" => {
                #[cfg(windows)]
                kasumi_platform::windows::attach_parent_console();
                let cfg_path = kasumi_core::config_path();
                match kasumi_core::load_config(Some(&cfg_path)) {
                    Ok(cfg) => {
                        println!("OK: 設定ファイルは正常です ({})", cfg_path.display());
                        println!("  hotkey         = {:?}", cfg.hotkey);
                        println!("  theme          = {:?}", cfg.theme);
                        println!("  max_results    = {}", cfg.max_results);
                        println!("  aliases        = {} 件", cfg.aliases.len());
                        println!("  web_engines    = {} 件", cfg.web_engines.len());
                        for dir in cfg.expanded_extra_scan_dirs() {
                            let status = if dir.is_dir() { "OK" } else { "MISSING" };
                            println!("  extra_scan_dir = {} [{}]", dir.display(), status);
                        }
                        return Some(0);
                    }
                    Err(err) => {
                        eprintln!("ERROR: 設定ファイルの検証に失敗しました ({}): {err}", cfg_path.display());
                        return Some(1);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
