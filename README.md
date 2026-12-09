# Kasumi

**Kasumi** は、低スペック PC での常駐を前提に設計された、Rust 製の軽量・キーボードファーストなアプリランチャーです。

v0.1 では Windows 10 (21H2 以降) / Windows 11 (x86_64) を対象に、アプリの高速検索と起動に機能を絞って実装しています。将来的に電卓・クリップボード履歴・外部プラグインを追加できる拡張前提の設計を採用しています。

## 主な特徴（v0.1）

- **省メモリ常駐:** 常駐デーモンに GUI ライブラリを初期化せず、待機時メモリ 10 MB 以下・CPU 使用率 0.0% を目標に設計
- **CPU 描画による安定動作:** Iced (`tiny-skia`) を標準とし、内蔵 GPU や古いドライバ環境でも VRAM 消費や描画崩れを回避
- **高速ファジー検索 + Frecency:** `nucleo-matcher` と起動頻度・最終起動日時（SQLite WAL モード）によるランキング
- **キーボード完結操作:** グローバルホットキー（既定: `Alt + Space`）、自動 IME オフ、`↑`/`↓` または `Ctrl + P`/`Ctrl + N` で選択、`Enter` で起動、`Esc` またはフォーカス喪失で非表示

## アーキテクチャ構成

配布と運用を単純化するため、**単一バイナリ（`kasumi.exe`）を起動引数で 2 プロセスに切り替える構成**をとっています。

```text
[常駐] kasumi --daemon
  │  ・グローバルホットキー待機
  │  ・アプリ一覧スキャン / ファイル監視 / Frecency 管理（インメモリ + SQLite）
  │  ・アイコンキャッシュ管理（PNG）
  │  ・Named Pipe IPC サーバー（4バイト長ヘッダ + postcard）
  │
  ├── ホットキー押下 / IPC 通信
  ▼
[必要時のみ] kasumi --ui
     ・Iced (tiny-skia) による枠なし検索ウィンドウ描画
     ・クエリをデーモンへ送信し、結果リストを表示
     ・非表示のまま設定時間（既定 300 秒）操作がなければ自動終了しメモリを解放
```

### Cargo ワークスペース（4 クレート + ルートバイナリ）

```text
kasumi/
├── src/main.rs           # 単一バイナリ CLI エントリポイント（--daemon / --ui / サブコマンド）
├── crates/
│   ├── kasumi-core/      # Provider/SearchItem/Action 定義、検索、Frecency、SQLite、設定
│   ├── kasumi-platform/  # OS 抽象化トレイトと OS 別実装（Windows 実装 / macOS・Unix スタブ）
│   ├── kasumi-daemon/    # デーモン本体、IPC サーバー、UI プロセスライフサイクル管理
│   └── kasumi-ui/        # Iced フロントエンド（汎用リスト描画とキーボード入力制御）
└── docs/                 # 仕様書・アーキテクチャ・OS 連携設計ドキュメント
```

詳細設計は [docs/README.md](./docs/README.md) を参照してください。

## ビルド方法

### Windows ネイティブビルド

Rust ツールチェーン（edition 2021 対応、MSVC ツールチェーン）が必要です。

```powershell
# デバッグビルド
cargo build

# リリースビルド（LTO / strip / opt-level="s" 有効）
cargo build --release
```

生成されたバイナリは `target\release\kasumi.exe` に出力されます。

### Linux / macOS からのクロスチェック

Windows 向けコードの型チェックを他 OS から行う場合は、`x86_64-pc-windows-gnu`（または `x86_64-pc-windows-msvc`）ターゲットを追加して `cargo check` を実行します。

```bash
# ホスト環境（スタブ実装）でのビルド・チェック
cargo check --workspace

# Windows ターゲット向けクロスチェック
rustup target add x86_64-pc-windows-gnu
cargo check --workspace --target x86_64-pc-windows-gnu
```

## 使い方

```text
kasumi [MODE] [OPTIONS]
```

| オプション | 説明 |
| :--- | :--- |
| *（引数なし）* | 常駐デーモンとして起動（`--daemon` と同等） |
| `--daemon` | 常駐デーモンとして起動（GUI 初期化なし） |
| `--ui` | 検索ウィンドウ UI プロセスとして起動（通常はデーモンが自動起動） |
| `--enable-autostart` | OS ログイン時の自動起動を有効化 |
| `--disable-autostart` | OS ログイン時の自動起動を無効化 |
| `--config <PATH>` | 使用する `config.toml` のパスを指定（`--daemon` / `--ui` と併用可） |
| `-V`, `--version` | バージョン情報を表示 |
| `-h`, `--help` | ヘルプを表示 |

```powershell
# 常駐デーモンを起動（ダブルクリック起動でも同様）
.\kasumi.exe

# カスタム設定ファイルを指定して起動
.\kasumi.exe --daemon --config C:\path\to\config.toml

# ログイン時の自動起動を登録 / 解除
.\kasumi.exe --enable-autostart
.\kasumi.exe --disable-autostart
```

## 設定ファイル（`config.toml`）

既定の設定ファイルパスは `%APPDATA%\kasumi\config.toml` です（SQLite DB とアイコンキャッシュは `%LOCALAPPDATA%\kasumi\` に保存されます）。ファイルが存在しない場合は既定値で動作します。

```toml
# ランチャー呼び出し用グローバルホットキー（既定: "Alt+Space"）
hotkey = "Alt+Space"

# 非表示状態が続いたときに UI プロセスを終了するまでの秒数（既定: 300）
ui_idle_timeout_secs = 300

# スタートメニュー以外に追加でスキャンするディレクトリ
extra_scan_dirs = [
    "C:\\PortableApps",
]

# 検索結果から除外するアプリ名（部分一致 / 名前指定）
excluded_apps = [
    "Uninstall",
]

# 表示する最大候補件数（既定: 10）
max_results = 10

# ログイン時の自動起動設定フラグ（既定: false）
autostart = false
```

## テスト実行方法

```bash
# ワークスペース全体のユニットテストを実行
cargo test --workspace

# 特定クレートのテストのみ実行
cargo test -p kasumi-core
cargo test --bin kasumi
```

## パフォーマンス計測方法

### レイテンシ計測（`RUST_LOG=info`）

`tracing` のタイムスタンプ付きログを用いて、ホットキー受信・IPC 送信・UI 受信・初回描画完了までの経過時間を確認できます。

```powershell
# PowerShell の場合
$env:RUST_LOG="info"
.\target\release\kasumi.exe --daemon
```

```bash
# bash / zsh の場合
RUST_LOG=info ./target/release/kasumi --daemon
```

より詳細なトレースが必要な場合は `RUST_LOG=debug` または `RUST_LOG=kasumi_daemon=debug,kasumi_ui=debug` を指定してください。ウォーム時（50 ms 以内）・コールド時（150 ms 以内）・検索応答（10 ms 以内）について、10 回連続実行時の p50 / p95 を確認することを推奨します。

### メモリ・CPU 計測（Windows）

- **メモリ:** Process Explorer または `GetProcessMemoryInfo` で `kasumi.exe` の **Private Working Set** を確認します（目標: 待機時デーモン単体 10 MB 以下、UI 表示時合計 35 MB 以下）。
- **CPU:** アイドル状態で 5 分間放置し、カーネル時間・ユーザー時間の増加がないこと（待機時 0.0%）を確認します。

## ライセンス

MIT
