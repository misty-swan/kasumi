#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;

use tracing::{error, info};
use tracing_subscriber::EnvFilter;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Daemon,
    Ui,
    EnableAutostart,
    DisableAutostart,
    Version,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    mode: Mode,
    config_path: Option<PathBuf>,
}

fn parse_args<I>(args: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter();
    // 実行ファイル名（argv[0]）を読み飛ばす
    let _program = iter.next();

    let mut mode: Option<Mode> = None;
    let mut config_path: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        let Some(arg_str) = arg.to_str() else {
            return Err(format!("不正な UTF-8 引数です: {:?}", arg));
        };

        match arg_str {
            "--daemon" => set_mode(&mut mode, Mode::Daemon)?,
            "--ui" => set_mode(&mut mode, Mode::Ui)?,
            "--enable-autostart" => set_mode(&mut mode, Mode::EnableAutostart)?,
            "--disable-autostart" => set_mode(&mut mode, Mode::DisableAutostart)?,
            "--version" | "-V" => set_mode(&mut mode, Mode::Version)?,
            "--help" | "-h" => set_mode(&mut mode, Mode::Help)?,
            "--config" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "`--config` にはファイルパスを指定してください".to_string())?;
                if value.is_empty() {
                    return Err("`--config` のファイルパスが空です".to_string());
                }
                config_path = Some(PathBuf::from(value));
            }
            other if other.starts_with("--config=") => {
                let value = &other["--config=".len()..];
                if value.is_empty() {
                    return Err("`--config=` のファイルパスが空です".to_string());
                }
                config_path = Some(PathBuf::from(value));
            }
            other => {
                return Err(format!(
                    "不明な引数です: `{other}`\n使い方は `kasumi --help` を確認してください。"
                ));
            }
        }
    }

    // 引数なしで起動した場合は常駐デーモンモードを既定とする
    // （Windows でのダブルクリック起動や単体起動時にそのまま常駐できるようにするため）
    let mode = mode.unwrap_or(Mode::Daemon);

    Ok(CliArgs { mode, config_path })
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
        "\
Kasumi v{VERSION} - Lightweight, keyboard-first application launcher

USAGE:
    kasumi [MODE] [OPTIONS]

MODES:
    --daemon               常駐デーモンとして起動（引数なし時のデフォルト）
    --ui                   検索ウィンドウ UI プロセスとして起動
    --enable-autostart     OS ログイン時の自動起動を有効化
    --disable-autostart    OS ログイン時の自動起動を無効化

OPTIONS:
    --config <PATH>        使用する config.toml のパスを指定
    -V, --version          バージョン情報を表示
    -h, --help             このヘルプメッセージを表示

ENVIRONMENT:
    RUST_LOG               ログレベル設定（既定: info。例: RUST_LOG=debug）
    KASUMI_LOG_FILE        指定時はログをファイルへ追記出力（例: kasumi.log）"
    );
}

fn init_tracing() {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    if let Ok(log_path) = std::env::var("KASUMI_LOG_FILE") {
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
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    format!("kasumi-daemon-{user}")
}

fn run_daemon_mode(config_path: Option<PathBuf>) -> Result<(), String> {
    let mutex_name = daemon_mutex_name();
    let _single_instance = match kasumi_platform::try_acquire_single_instance(&mutex_name) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            info!(
                mutex = %mutex_name,
                "Kasumi デーモンは既に起動しています。二重起動を終了します。"
            );
            return Ok(());
        }
        Err(err) => {
            return Err(format!("多重起動防止ロックの取得に失敗しました: {err}"));
        }
    };

    info!(version = VERSION, ?config_path, "Kasumi デーモンを起動します");

    // デーモンプロセスでは GUI 初期化を一切行わず、Tokio ランタイム上で動作させる
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("Tokio ランタイムの初期化に失敗しました: {err}"))?;

    runtime
        .block_on(kasumi_daemon::run_daemon(config_path))
        .map_err(|err| format!("デーモン実行中にエラーが発生しました: {err}"))
}

fn run_ui_mode(config_path: Option<PathBuf>) -> Result<(), String> {
    info!(version = VERSION, ?config_path, "Kasumi UI を起動します");

    kasumi_ui::run_ui(config_path)
        .map_err(|err| format!("UI 実行中にエラーが発生しました: {err}"))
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

fn main() -> ExitCode {
    kasumi_platform::attach_parent_console();

    let cli = match parse_args(std::env::args_os()) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("エラー: {err}");
            return ExitCode::FAILURE;
        }
    };

    match cli.mode {
        Mode::Version => {
            println!("kasumi {VERSION}");
            return ExitCode::SUCCESS;
        }
        Mode::Help => {
            print_help();
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    init_tracing();

    let result = match cli.mode {
        Mode::Daemon => run_daemon_mode(cli.config_path),
        Mode::Ui => run_ui_mode(cli.config_path),
        Mode::EnableAutostart => run_enable_autostart(),
        Mode::DisableAutostart => run_disable_autostart(),
        Mode::Version | Mode::Help => unreachable!(),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{err}");
            eprintln!("エラー: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn defaults_to_daemon_when_no_args() {
        let parsed = parse_args(os_args(&["kasumi"])).expect("parse should succeed");
        assert_eq!(parsed.mode, Mode::Daemon);
        assert_eq!(parsed.config_path, None);
    }

    #[test]
    fn parses_daemon_with_config_flag() {
        let parsed = parse_args(os_args(&["kasumi", "--daemon", "--config", "custom.toml"]))
            .expect("parse should succeed");
        assert_eq!(parsed.mode, Mode::Daemon);
        assert_eq!(parsed.config_path, Some(PathBuf::from("custom.toml")));
    }

    #[test]
    fn parses_ui_with_equals_config() {
        let parsed = parse_args(os_args(&["kasumi", "--ui", "--config=/tmp/kasumi.toml"]))
            .expect("parse should succeed");
        assert_eq!(parsed.mode, Mode::Ui);
        assert_eq!(parsed.config_path, Some(PathBuf::from("/tmp/kasumi.toml")));
    }

    #[test]
    fn parses_config_only_as_daemon_mode() {
        let parsed = parse_args(os_args(&["kasumi", "--config", "my.toml"]))
            .expect("parse should succeed");
        assert_eq!(parsed.mode, Mode::Daemon);
        assert_eq!(parsed.config_path, Some(PathBuf::from("my.toml")));
    }

    #[test]
    fn parses_autostart_and_meta_flags() {
        assert_eq!(
            parse_args(os_args(&["kasumi", "--enable-autostart"]))
                .unwrap()
                .mode,
            Mode::EnableAutostart
        );
        assert_eq!(
            parse_args(os_args(&["kasumi", "--disable-autostart"]))
                .unwrap()
                .mode,
            Mode::DisableAutostart
        );
        assert_eq!(
            parse_args(os_args(&["kasumi", "-V"])).unwrap().mode,
            Mode::Version
        );
        assert_eq!(
            parse_args(os_args(&["kasumi", "--version"])).unwrap().mode,
            Mode::Version
        );
        assert_eq!(
            parse_args(os_args(&["kasumi", "-h"])).unwrap().mode,
            Mode::Help
        );
        assert_eq!(
            parse_args(os_args(&["kasumi", "--help"])).unwrap().mode,
            Mode::Help
        );
    }

    #[test]
    fn rejects_conflicting_modes() {
        let err = parse_args(os_args(&["kasumi", "--daemon", "--ui"])).unwrap_err();
        assert!(err.contains("複数指定"));
    }

    #[test]
    fn rejects_missing_config_value() {
        let err = parse_args(os_args(&["kasumi", "--config"])).unwrap_err();
        assert!(err.contains("--config"));
    }

    #[test]
    fn rejects_unknown_argument() {
        let err = parse_args(os_args(&["kasumi", "--unknown"])).unwrap_err();
        assert!(err.contains("--unknown"));
    }
}
