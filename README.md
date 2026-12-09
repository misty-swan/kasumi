# Kasumi

低スペックな Windows PC でも軽く常駐する、Rust 製のアプリランチャーです。

v0.1 は Windows 10 (21H2 以降) / Windows 11 (x86_64) を対象に、アプリの検索と起動に機能を絞っています。電卓やクリップボード履歴、プラグインなどは今後のバージョンで追加できる構造にしています。

## 特徴

- **省メモリ常駐:** 常駐プロセスでは GUI ライブラリを読み込まず、Windows 実測で待機時メモリ約 5 MB・CPU 0.0%・UI 表示時合計約 18 MB に抑えています。
- **GPU に依存しない描画:** Iced（`tiny-skia`）による CPU 描画を採用しており、内蔵 GPU や古いドライバ環境でも VRAM 消費や描画崩れが起きにくい構成です。
- **ファジー検索と学習（Frecency）:** `nucleo-matcher` のあいまい検索に、起動回数と最終起動日時による重み付けを組み合わせています。
- **日本語環境対応:** Windows 標準の `Yu Gothic UI` を使った日本語描画に加え、ひらがな・カタカナ・半角カナ・全角英数を区別せず検索できます。呼び出し時は IME を自動でオフにするため、英字入力もそのまま始められます。

## インストール（Windows）

### インストーラー版（おすすめ）

1. [GitHub Releases](https://github.com/misty-swan/kasumi/releases) から **`kasumi-setup-x86_64.exe`** をダウンロードして実行します。
2. 画面の案内に従って進めると、`%LOCALAPPDATA%\Programs\Kasumi` へインストールされます（管理者権限は不要です）。
3. スタートメニューへの登録、Windows 起動時の自動起動（既定オン）、インストール直後の起動まで自動で完了します。

アンインストールは Windows の「設定 → アプリ → インストールされているアプリ」から行えます。

> **初回実行時に Windows の警告が出る場合**
>
> 現時点ではバイナリにデジタル署名が入っていないため、初回実行時に Windows の保護画面（SmartScreen）が表示されることがあります。その場合は **「詳細情報」→「実行」** を選んで進めてください。
>
> PowerShell から実行してブロックされる場合は、以下のコマンドでダウンロード時のブロックフラグを解除できます。
>
> ```powershell
> Unblock-File .\kasumi-setup-x86_64.exe
> ```
>
> OSS 向けの無料コード署名（SignPath Foundation）への対応を予定しています。

### ポータブル版（ZIP）

インストールせずに試したい場合は、[GitHub Releases](https://github.com/misty-swan/kasumi/releases) から **`kasumi-windows-x86_64.zip`** をダウンロードして任意のフォルダに展開し、`kasumi.exe` を実行してください。

ログイン時の自動起動を登録・解除する場合は、展開先フォルダで PowerShell から以下を実行します。

```powershell
# 自動起動を有効化
.\kasumi.exe --enable-autostart

# 自動起動を無効化
.\kasumi.exe --disable-autostart
```

## 基本操作

| キー | 動作 |
| :--- | :--- |
| `Alt + Space` | ランチャーの表示 / 非表示を切り替え（`config.toml` で変更可能） |
| `↑` / `↓` または `Ctrl + P` / `Ctrl + N` | 候補を移動 |
| `Enter` | 選択中のアプリを起動して閉じる |
| `Esc` | ランチャーを閉じる（ウィンドウ外クリックでも自動で閉じます） |

## 設定ファイル（`config.toml`）

設定ファイルは `%APPDATA%\kasumi\config.toml` に置きます（アプリ一覧の SQLite DB とアイコンキャッシュは `%LOCALAPPDATA%\kasumi\` に保存されます）。ファイルがない場合は既定値で動作します。

```toml
# ランチャーを呼び出すグローバルホットキー（既定: "Alt+Space"）
hotkey = "Alt+Space"

# 非表示のまま UI プロセスを終了するまでの秒数（既定: 300）
ui_idle_timeout_secs = 300

# スタートメニュー以外に追加でスキャンするフォルダ
extra_scan_dirs = [
    "C:\\PortableApps",
]

# 検索結果から除外するアプリ名（部分一致）
excluded_apps = [
    "Uninstall",
]

# 表示する候補の最大件数（既定: 10、上限: 100）
max_results = 10

# ログイン時の自動起動フラグ（既定: false）
autostart = false
```

## CLI オプション

```text
kasumi [MODE] [OPTIONS]
```

| オプション | 説明 |
| :--- | :--- |
| *（引数なし）* | 常駐デーモンとして起動（`--daemon` と同じ） |
| `--daemon` | 常駐デーモンとして起動 |
| `--ui` | 検索ウィンドウ UI を起動（通常はデーモンから自動起動） |
| `--enable-autostart` | Windows ログイン時の自動起動を登録 |
| `--disable-autostart` | Windows ログイン時の自動起動を解除 |
| `--config <PATH>` | 読み込む `config.toml` のパスを指定 |
| `-V`, `--version` | バージョンを表示 |
| `-h`, `--help` | ヘルプを表示 |

## アーキテクチャ

実行ファイルは `kasumi.exe` 1 つだけで、起動引数によって常駐デーモンと UI の 2 プロセスを切り替えます。

```text
[常駐] kasumi --daemon
  │  ・グローバルホットキー待機
  │  ・アプリ一覧のスキャン / ファイル監視 / Frecency 管理（インメモリ + SQLite）
  │  ・アイコンキャッシュ管理（PNG）
  │  ・Named Pipe IPC サーバー（4バイト長ヘッダ + postcard）
  │
  ├── ホットキー押下 / IPC 通信
  ▼
[必要時のみ] kasumi --ui
     ・Iced (tiny-skia) による枠なし検索ウィンドウ描画
     ・クエリをデーモンへ送信し、結果リストを表示
     ・非表示のまま設定時間（既定 300 秒）が過ぎると自動終了してメモリを解放
```

### クレート構成

```text
kasumi/
├── src/main.rs           # CLI エントリポイント（--daemon / --ui / サブコマンド）
├── crates/
│   ├── kasumi-core/      # Provider/SearchItem/Action 定義、検索、Frecency、SQLite、設定
│   ├── kasumi-platform/  # OS 抽象化トレイトと OS 別実装（Windows 実装 / macOS・Unix スタブ）
│   ├── kasumi-daemon/    # デーモン本体、IPC サーバー、UI プロセス管理
│   └── kasumi-ui/        # Iced フロントエンド
├── packaging/windows/    # Inno Setup インストーラー定義
└── docs/                 # 仕様書・アーキテクチャ・OS 連携設計
```

詳しい設計は [docs/README.md](./docs/README.md) にまとめています。

## 開発・ビルド

### Windows ネイティブビルド

Rust（edition 2021 対応、MSVC ツールチェーン）が必要です。

```powershell
# デバッグビルド
cargo build

# リリースビルド（LTO / strip / opt-level="s" 有効）
cargo build --release
```

ビルドしたバイナリは `target\release\kasumi.exe` に出力されます。

### テストとクロスチェック

```bash
# ワークスペース全体のテスト
cargo test --workspace

# Linux / macOS から Windows 向けコードの型チェック
rustup target add x86_64-pc-windows-gnu
cargo check --workspace --target x86_64-pc-windows-gnu
```

### ログ出力とパフォーマンス計測（Windows）

Release ビルドはコンソール窓を出さずに常駐するため、ログを残したいときは `KASUMI_LOG_FILE` を指定して起動します。

```powershell
$env:RUST_LOG="info"; $env:KASUMI_LOG_FILE="$PWD\kasumi.log"; Start-Process .\kasumi.exe
```

メモリ使用量と CPU 時間は PowerShell から確認できます。

```powershell
Get-Process kasumi | Select-Object Id, @{N='PrivateMB';E={[math]::Round($_.PrivateMemorySize64/1MB,2)}}, @{N='WorkingSetMB';E={[math]::Round($_.WorkingSet64/1MB,2)}}, CPU
```

## コード署名・プライバシー

- **プライバシー:** ローカル環境だけで動作し、テレメトリや利用状況の外部送信は一切行いません。
- **コード署名ポリシー:** 公式リリース配布物の署名方針は [CODE_SIGNING_POLICY.md](./CODE_SIGNING_POLICY.md) に記載しています。
- **セキュリティ・行動規範:** [SECURITY.md](./SECURITY.md) / [CODE_OF_CONDUCT.md](./CODE_OF_CONDUCT.md)

## ライセンス

[MIT License](./LICENSE)
