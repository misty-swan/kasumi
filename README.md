# Kasumi

低スペックな Windows PC でも軽く常駐する、Rust 製のアプリランチャーです。

Windows 10 (21H2 以降) / Windows 11 (x86_64) を対象に、高速なアプリ検索・ローマ字検索・クエリ別学習に加え、ビルトイン電卓・URL/Web 検索・システムコマンド（`>`）を備えています。

## 特徴

- **省メモリ常駐と 2 段階アイドル制御:** 常駐プロセスでは GUI ライブラリを読み込まず、Windows 実測で待機時メモリ約 5 MB・UI 表示時合計約 18 MB に抑えています。非表示後は 60 秒でアイコンキャッシュ解放＋`EmptyWorkingSet` により物理メモリを OS へ返却しつつ UI プロセスを維持（ウォーム起動 50 ms 以内）し、30 分未使用で UI プロセスを自動終了します。非表示中は単発タイマーのみで待機するため、待機時 CPU 0.0% を厳守します。
- **GPU に依存しない描画:** Iced（`tiny-skia`）による CPU 描画を採用しており、内蔵 GPU や古いドライバ環境でも VRAM 消費や描画崩れが起きにくい構成です。
- **ファジー検索と学習（Frecency）:** `nucleo-matcher` のあいまい検索に、起動回数と最終起動日時による重み付けを組み合わせています。
- **日本語環境対応:** Windows 標準の `Yu Gothic UI` を使った日本語描画に加え、ひらがな・カタカナ・半角カナ・全角英数を区別せず検索できます。呼び出し時は IME を自動でオフにするため、英字入力もそのまま始められます。
- **オンデマンド設定 GUI:** 独立プロセス（`kasumi --settings`）として起動する 5 カテゴリ構成の設定ウィンドウを備えています。閉じればメモリを完全に返却するため、常駐メモリを増やしません。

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

### Scoop による導入・更新

```powershell
scoop install https://github.com/misty-swan/kasumi/releases/latest/download/kasumi.json
scoop update kasumi
```

### アップデート方法（内蔵自己更新）

SHA-256 検証付きの自己更新機能を内蔵しており、インストーラー版（`/VERYSILENT` 更新）とポータブル版（`.exe.old` 退避更新）の両方で自動更新・再起動できます。

- **システムトレイ:** 右クリックメニューから「アップデートを確認」または「vX.Y.Z にアップデートして再起動」を選択
- **コマンドパレット:** ランチャーで `> update`（新バージョン検出時は `update` / `アップデート` / `更新` でも表示）を実行
- **CLI:** `kasumi --check-update`（確認）/ `kasumi --update`（ダウンロード・検証・更新適用）

## 基本操作・ビルトイン機能

| キー | 動作 |
| :--- | :--- |
| `Alt + Space` | ランチャーの表示 / 非表示を切り替え（JIS `Muhenkan` / `Henkan` 等に変更可能） |
| `↑` / `↓`, `Ctrl + P/N`, `Ctrl + K/J` | 候補を移動（単押しで先頭⇔末尾ループ、押しっぱなしで端停止） |
| `PageUp` / `PageDown`, `Ctrl + Home/End` | 6 件スキップ移動 / 先頭・末尾ジャンプ |
| `Enter` / `Alt + 1`〜`9` | 選択中（または 1〜9 番目）の候補を実行 |
| `Tab` / `Ctrl + O` | セカンダリアクションメニューを展開・閉じる |
| `Ctrl + Shift + Enter` | 管理者として実行 |
| `Ctrl + Enter` / `Ctrl + Shift + C` | インストール先フォルダを開く / パス・結果・URL をコピー |
| `Esc` / `Shift + Esc` / `Ctrl + U` | 2 段階 Esc（メニュー閉→クエリ消去→非表示）/ 即非表示 / クエリ全消去 |

- **ローマ字・クエリ別学習:** ローマ字入力（例: `memo` → メモ帳）やシノニム検索に対応し、クエリごとの選択履歴（Query Affinity）を学習して次回から最上位に提示します。
- **電卓・URL/Web 検索・システムコマンド:** 数式（`1980*1.1`, `0xff` 等）の即時計算、URL 直接起動や `g 検索語` / `gh 検索語` 等での Web 検索、`>` プレフィックス（設定 GUI を開く `> settings`、再スキャン、スリープ等）に対応しています。

## 設定（GUI / `config.toml`）

設定は **コンフィグ GUI** または `%APPDATA%\kasumi\config.toml` の直接編集で行えます。

### コンフィグ GUI（`kasumi --settings`）

独立したオンデマンドプロセスとして起動し、閉じればメモリを完全返却します（常駐メモリ増加 0 MB）。

- **開き方:** システムトレイ右クリック「**設定...**」、ランチャーで `> settings`（「設定」）、または CLI の `kasumi --settings`
- **5 カテゴリ 2 ペイン構成:**
  - **一般:** ホットキー録音（JIS キー対応）、省メモリプリセット、自動起動
  - **外観・表示:** テーマ切替＋ミニチュアライブプレビュー、モニター配置、最大表示件数
  - **アプリ・検索:** 追加スキャンフォルダのネイティブ選択ダイアログ、除外設定、ピン留め並び替え、インデックス再構築
  - **エイリアス:** 短縮キーワードの管理
  - **Web 検索:** 検索エンジン・フォールバック設定
- **安全な保存と即時反映:** `toml_edit` でコメントを保持したまま `MoveFileExW` で原子的に保存し、ワンショット IPC でデーモンへ即時反映します（ホットキー競合時は自動ロールバック）。

### 設定ファイル（`config.toml`）

`%APPDATA%\kasumi\config.toml` を直接編集した場合も、保存時にホットリロードで即時反映されます（構文エラー時は既定値へ安全にフォールバック）。

```toml
hotkey = "Alt+Space"          # JIS キー単体 ("Muhenkan", "Henkan") も指定可能
ui_trim_after_secs = 60       # 非表示後メモリトリムまでの秒数 (0 で無効)
ui_idle_timeout_secs = 1800   # 非表示 UI プロセスの自動終了秒数 (既定 30 分、0 で常時常駐)
monitor_policy = "cursor"     # 表示モニター ("cursor" | "active_window" | "primary")
theme = "dark"                # テーマ ("dark" | "light" | "system")
reset_ime_on_show = true      # 表示時に IME を自動でオフにする
web_fallback = true           # 0 件時に Web 検索フォールバック候補を表示
max_results = 10
autostart = false
check_updates = true          # バックグラウンドでの最新バージョン自動確認（24時間周期）
extra_scan_dirs = ["C:\\PortableApps"]
excluded_apps = ["Uninstall"]
pinned_apps = ["Visual Studio Code"]

[aliases]
code = "Visual Studio Code"
```

## CLI オプション

| オプション | 説明 |
| :--- | :--- |
| *（引数なし）* | 未起動ならデーモン起動＋画面表示、常駐中ならランチャーを表示 |
| `--daemon` | バックグラウンドでサイレント常駐（二重起動時は静かに終了） |
| `--show` / `--toggle` | 常駐デーモンのランチャーを表示 / トグル（未起動時は起動＋表示） |
| `--ui [--hidden]` | 検索ウィンドウ UI を起動（`--hidden` で非表示プリウォーム起動） |
| `--settings` | 設定ウィンドウ（GUI）を独立オンデマンドプロセスで開く（`--config <PATH>` 併用可） |
| `--enable-autostart` / `--disable-autostart` | Windows ログイン時の自動起動を登録 / 解除 |
| `--check-update` / `--update` | 最新バージョンの確認 / SHA-256 検証付き自己更新の実行 |
| `--config <PATH>` / `-V` / `-h` | 設定ファイル指定 / バージョン表示 / ヘルプ表示 |

## アーキテクチャ

実行ファイルは `kasumi.exe` 1 つだけで、起動引数によって常駐デーモン・検索 UI・設定 GUI のプロセスを切り替えます。

```text
[常駐] kasumi --daemon
  │  ・グローバルホットキー待機
  │  ・アプリ一覧のスキャン / ファイル監視 / Frecency 管理（インメモリ + SQLite）
  │  ・アイコンキャッシュ管理（PNG）
  │  ・Named Pipe IPC サーバー（4バイト長ヘッダ + postcard）
  │
  ├── ホットキー押下 / IPC 通信
  │   ▼
  │   [必要時のみ] kasumi --ui
  │        ・Iced (tiny-skia) による枠なし検索ウィンドウ描画
  │        ・クエリをデーモンへ送信し、結果リストを表示
  │        ・2 段階アイドル制御（単発タイマーで待機時 CPU 0.0%）:
  │            1) 非表示 60 秒後: アイコンキャッシュ解放 + EmptyWorkingSet で物理メモリ返却（ウォーム維持）
  │            2) 非表示 30 分後: UI プロセスを自動終了してメモリを完全解放
  │
  └── トレイ「設定...」 / > settings / kasumi --settings（ワンショット IPC で即時反映）
      ▼
      [オンデマンド] kasumi --settings
           ・5 カテゴリ 2 ペイン設定 GUI（toml_edit でコメント保持 + 原子的保存）
           ・ウィンドウを閉じるとプロセス終了（常駐メモリ増加 0 MB）
```

### クレート構成

```text
kasumi/
├── src/main.rs           # CLI エントリポイント（--daemon / --ui / --settings / サブコマンド）
├── crates/
│   ├── kasumi-core/      # Provider/SearchItem/Action 定義、検索、Frecency、SQLite、設定
│   ├── kasumi-platform/  # OS 抽象化トレイトと OS 別実装（Windows 実装 / macOS・Unix スタブ）
│   ├── kasumi-daemon/    # デーモン本体、IPC サーバー、UI プロセス管理
│   └── kasumi-ui/        # Iced フロントエンド（検索ウィンドウ / 設定 GUI）
├── packaging/
│   ├── windows/          # Inno Setup インストーラー定義
│   └── scoop/            # Scoop パッケージマニフェスト (kasumi.json)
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

- **プライバシー:** テレメトリや検索履歴・利用状況の外部送信は一切行いません。アップデート確認機能（既定オン）のみ最新バージョン確認のため GitHub Releases API へアクセスしますが、`config.toml` の `check_updates = false` で完全に無効化できます。
- **コード署名ポリシー:** 公式リリース配布物の署名方針は [CODE_SIGNING_POLICY.md](./CODE_SIGNING_POLICY.md) に記載しています。
- **セキュリティ・行動規範:** [SECURITY.md](./SECURITY.md) / [CODE_OF_CONDUCT.md](./CODE_OF_CONDUCT.md)

## ライセンス

[MIT License](./LICENSE)
