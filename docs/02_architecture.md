# 02. 拡張前提のアーキテクチャ設計書

## 1. 設計の軸

Kasumi の設計は次の 3 点を軸にする。

1. **常駐と UI の分離:** 常駐デーモンに GUI ライブラリや描画バックエンドを一切リンクせず、待機時メモリを極小化する。
2. **CPU 描画を既定にする:** Iced の `tiny-skia` バックエンドを標準とし、古い内蔵 GPU での描画崩れや VRAM 消費を避ける。
3. **UI を「アプリ専用」にしない:** UI は抽象化された `SearchItem` と `Action` を描画・送信するフロントエンドに徹し、アプリ検索・電卓・Web 検索・システムコマンド（および将来のプラグイン）を同じプロトコル上で扱う。

## 2. プロセス構成とライフサイクル

配布と運用を単純にするため、実行ファイルは `kasumi.exe` 1 つにまとめ、起動引数で常駐デーモン・UI プロセス・設定 GUI・ワンショット CLI を切り替える。

```text
[ワンショット CLI] kasumi (引数なし) / --show / --toggle
  │  ・デーモン未起動時はデーモンを起動して表示
  │  ・常駐時は IPC で TriggerShow / TriggerToggle を送って即終了
  ▼
[常駐] kasumi.exe --daemon
  │  ・グローバルホットキー待機 / システムトレイ管理・通知
  │  ・4 プロバイダ統合検索（App / Calc / Web / System）
  │  ・アプリ一覧・Frecency・Query Affinity 管理（インメモリ + SQLite）
  │  ・アイコンキャッシュ生成（64x64 PNG）と config.toml ホットリロード
  │  ・Named Pipe IPC サーバー（control_task 経由の管理コマンド処理を含む）
  │
  ├── (ホットキー押下 / IPC 双方向フレーム通信)
  │   ▼
  │   [必要時のみ] kasumi.exe --ui [--hidden]
  │        ・RegisterUi ハンドシェイクで常駐 UI セッションとして登録
  │        ・Iced (tiny-skia) による検索ウィンドウ・アクションメニュー描画
  │        ・2 段階アイドル制御（既定 60 秒でキャッシュ解放＋Working Set 解放、
  │          既定 1800 秒でプロセス終了 / 0 指定で常時常駐）
  │
  └── (トレイ「設定...」・警告バルーン・IPC OpenSettings)
      ▼
      [オンデマンド] kasumi.exe --settings [--config <PATH>]
           ・専用ミューテックス kasumi-settings-<token> で単一インスタンス制御
           ・Iced による設定 GUI（閉じると即プロセス終了、常駐メモリ影響 0 MB）
           ・ワンショット IPC（GetDaemonStatus / ReloadConfig / RebuildIndex）でデーモンと連携
```

### UI のライフサイクル（プリウォーム対応ハイブリッド方式 + 2 段階アイドル制御）

毎回プロセスを起動すると初回遅延が目立ち、逆に UI を無制限に常駐させるとメモリを占有する。そこでプリウォームと 2 段階アイドル制御を組み合わせる。

1. **初回プリウォーム（`--ui --hidden`）:** デーモン起動時の初回アプリスキャン完了後、バックグラウンドで `kasumi.exe --ui --hidden` を起動する。UI は非表示のまま `RegisterUi` 登録、初期設定（`ConfigUpdated`）の同期、空クエリ結果の先行取得まで済ませて待機するため、最初のホットキー押下からウォーム速度で表示できる。
2. **常駐 UI 接続とワンショット接続の分離:** 検索 UI プロセスのみが接続直後に `RegisterUi` を送ってアクティブ UI セッションになる。`--show` / `--toggle` などのワンショット CLI や設定 GUI（`--settings`）からの管理コマンド接続は `RegisterUi` を送らず要求フレームだけ流して閉じるため、プリウォーム中・待機中の `--ui` セッションを切断・上書きしない。
3. **コールド再起動:** アイドル終了後に呼び出された場合はデーモンが `kasumi.exe --ui`（`--config` 指定時は同パスを伝播）を起動する。起動直後から表示状態で立ち上がるため、重複 `Show` 送信による先頭入力文字の消失レースを起こさない。
4. **非表示時のキャッシュ保持と再表示高速化:** `Esc` やフォーカス喪失でウィンドウを隠す際、UI 内のアイコン LRU キャッシュ（最大 64 件）を全破棄せず `trim_to(16)` で直近 16 件だけ残し、空クエリ結果を先行取得しておく。これによりメモリを抑えつつ次回表示時のアイコンちらつきを防ぐ。
5. **2 段階アイドル制御と単発タイマー化（`idle_generation`）:** 毎秒のポーリングタイマーは廃止し、非表示化や設定変更のたびに単調増加する `idle_generation` トークンを付した非同期単発タイマーでアイドル遷移を管理する（再表示等で世代が進むと古いタイマー発火は自動無効化される）。
   - **Stage 1（`ui_trim_after_secs`、既定 60 秒）:** 非表示のまま経過するとアイコンキャッシュを全解放し、`trim_working_set()` を呼び出して未使用物理メモリを OS へ返却する。
   - **Stage 2（`ui_idle_timeout_secs`、既定 1800 秒 / `0` で常時常駐）:** 非表示のまま経過すると `ShutdownNotice` を送って UI プロセスを終了し、メモリを完全に OS へ返却する（`0` 指定時は Stage 2 を無効化して常時常駐する）。

## 3. Cargo ワークスペースとモジュール構成

責務と依存方向を明確にするため、ルート CLI と 4 つのライブラリクレートに分割する。

```text
kasumi/
├── Cargo.toml
├── packaging/windows/    # Inno Setup インストーラー定義 (kasumi.iss) とアイコン
├── docs/
├── crates/
│   ├── kasumi-core/      # データモデル(model)、IPC(ipc)、設定(config)、SQLite(db)、
│   │                     # ファジー検索(search)、Frecency/Affinity(frecency)、
│   │                     # ローマ字・標準アプリ辞書(romaji)、軽量電卓(calc)
│   ├── kasumi-platform/  # OS 抽象化トレイト(traits)と OS 別実装(windows / macos / unix_stub)
│   ├── kasumi-daemon/    # デーモン本体、4 プロバイダ(provider)、IPC サーバー、UI 管理、アイコン管理
│   └── kasumi-ui/        # Iced 検索 UI(app / app_input / app_view / app_render / app_window)、
│                         # オンデマンド設定 GUI(settings/{mod,state,view,hotkey,ipc})、
│                         # アイコン LRU(icon_lru)、IPC クライアント(ipc_client)、テーマ(theme)
└── src/
    └── main.rs           # CLI 引数解釈、単一インスタンス制御、--daemon / --ui / --settings 振り分け
```

### 依存の向きと 4 プロバイダ統合

- `kasumi-core`: 他のワークスペースクレートに依存しない純粋ロジック層。
- `kasumi-platform`: `kasumi-core` のモデル型のみを参照し、OS API をトレイト背後に隠蔽する。
- `kasumi-daemon`: `kasumi-core` と `kasumi-platform` に依存する（`kasumi-ui` には依存しない）。内部で `AppProvider`、`CalcProvider`、`WebProvider`、`SystemProvider` の 4 プロバイダを保持し、クエリ受信時に各プロバイダの結果をスコア順に統合して `max_results` 件へ切り詰める（通常候補が存在する場合は `WebProvider` の低スコアフォールバック候補を自動抑制する）。
- `kasumi-ui`: `kasumi-core`（IPC フレーム・DTO・設定永続化・検索ハイライト補助）と `kasumi-platform`（`WindowHelper`、`DialogHelper`、`trim_working_set`、`atomic_write_file` 等）のみに依存する。

## 4. コアトレイトとデータ構造（`kasumi-core`）

検索元を `Provider` トレイトで抽象化し、実行時に当時の入力クエリを受け取れる `execute_with_query` フックを備えることで、クエリ別選択学習（Query-Item Affinity）や計算結果のクエリ書き戻しを統一的に扱う。

```rust
pub const ACTION_LAUNCH: &str = "launch";
pub const ACTION_LAUNCH_ELEVATED: &str = "launch_elevated";
pub const ACTION_OPEN_DIR: &str = "open_dir";
pub const ACTION_COPY_PATH: &str = "copy_path";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MonitorPolicy {
    #[default]
    Cursor,
    ActiveWindow,
    Primary,
}

pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub alt_names: Vec<String>,
    pub exec_path: Option<PathBuf>,
    pub launch_args: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub aumid: Option<String>,
    pub icon_hash: Option<String>,
    pub source: AppSource, // StartMenu | StoreApp | CustomDir
    pub updated_at: i64,
    pub shortcut_path: Option<PathBuf>,
}

pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem>;
    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError>;

    fn execute_with_query(
        &self,
        item_id: &str,
        action_id: &str,
        _query: &str,
    ) -> Result<ExecuteOutcome, CoreError> {
        self.execute(item_id, action_id)
    }
}

pub struct SearchItem {
    pub id: String,
    pub provider_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<IconRef>,
    pub score: u32,
    pub actions: Vec<Action>, // actions[0] が Enter 時の既定アクション
}

pub enum ExecuteOutcome {
    CloseWindow,
    KeepOpen,
    UpdateQuery(String),
}
```

- `AppEntry.shortcut_path` により、`.lnk` や専用スキーム `.url` 自身のパスを保持し、カスタムアイコン抽出・URI ショートカット起動・パスコピーに活用する。
- `ExecuteOutcome::UpdateQuery` は、電卓の「計算を続ける」や `SystemProvider` の 2 段階スリープ確認（`> confirm:sleep` への遷移）で使われる。

## 5. IPC プロトコル

- **トランスポート:**
  - Windows: Named Pipe（`\\.\pipe\kasumi-ipc-<token>`）
  - Unix / macOS: Unix Domain Socket（`<temp_dir>/kasumi-<token>.sock`）
- **フレーミングとシリアライズ:** 4 バイト Big-Endian 長さヘッダ（最大フレーム上限 `256 KiB`）+ `postcard` バイナリシリアライズ。
- **セッション分離と管理コマンド経路:**
  - 常駐検索 UI（`--ui`）のみが接続直後に `RegisterUi` を送り、双方向セッションとして `UiManager` に登録される。
  - ワンショット CLI（`--show` / `--toggle`）やオンデマンド設定 GUI（`--settings`）からの管理コマンド（`ReloadConfig` / `GetDaemonStatus` / `RebuildIndex` / `OpenSettings`）は `RegisterUi` を送らずに `IpcServer` ⇄ `control_task`（`DaemonControlRequest` チャネル）経由で処理・応答し、完了後に接続を閉じる。これにより、プリウォーム中・待機中の `--ui` セッションを一切切断・上書きしない。
- **メッセージ一覧:**
  - **UI / CLI / 設定 GUI → Daemon (`UiToDaemon`):**
    - `RegisterUi`: 常駐 UI プロセスとしてのセッション登録（ワンショット接続と区別）
    - `TriggerShow` / `TriggerToggle`: CLI や二重起動からの表示・トグル要求
    - `Search { seq, query }`: 単調増加 `seq` 付きの検索要求（古い応答による画面上書きを防止）
    - `Execute { item_id, action_id, query }`: アクション実行要求（クエリ学習用に `query` を同梱）
    - `WindowHidden` / `ShutdownNotice` / `Ping`
    - `ReloadConfig`: `config.toml` の即時リロードを要求し、`ConfigReloadResult` を受け取るワンショット管理コマンド
    - `GetDaemonStatus`: 現在のホットキー状態・自動起動状態・スキャン状態を取得し、`DaemonStatus` を受け取るワンショット管理コマンド
    - `RebuildIndex`: アプリインデックスの即時再構築をトリガーするワンショット管理コマンド
    - `OpenSettings`: オンデマンド設定 GUI（`--settings`）の起動を要求する管理コマンド
  - **Daemon → UI / 設定 GUI (`DaemonToUi`):**
    - `Show` / `Refocus` / `Hide` / `Quit`: ウィンドウ表示・再フォーカス・非表示・終了指示
    - `SearchResults { seq, items }`: スコア順マージ済みの検索結果
    - `ExecuteResult { outcome }` / `ExecuteError { message }`: 実行完了通知またはインラインエラー表示用メッセージ
    - `ConfigUpdated { ui_idle_timeout_secs, reset_ime_on_show, monitor_policy, theme, ui_trim_after_secs }`: 起動時およびホットリロード時の UI 設定同期
    - `ConfigReloadResult { ok, hotkey_label, hotkey_conflict, autostart_synced, rescan_triggered, error }`: `ReloadConfig` の適用結果サマリー
    - `DaemonStatus { hotkey_label, hotkey_conflict, autostart_enabled, is_scanning }`: `GetDaemonStatus` への現在ステータス応答
    - `Pong`

## 6. 検索・Frecency・Query-Item Affinity 設計

### インメモリ検索処理
- デーモン起動時にアプリ一覧・利用履歴・クエリ選択履歴をすべてメモリへロードし、検索時のディスク I/O をゼロにする。
- 入力と検索対象（`name`、拡張子を除いた `exec_stem`、`alt_names`、内蔵日本語シノニム、`[aliases]`）に対し、NFKC 互換正規化とカタカナ→ひらがな統一を適用した上で `nucleo-matcher` で照合する。
- スペース区切りの複数語クエリは順不同の AND 条件として評価し、ステム完全一致ボーナス、単語境界イニシャル一致ボーナス、外部辞書不要のローマ字→ひらがな変換照合（`romaji.rs`、Windows 標準日本語アプリ 38 件辞書付き）を組み合わせる。

### 連続減衰 Frecency（72 時間半減期 + 対数キャップ）
- アプリ起動時に `usage` テーブルの `launch_count` と `last_used_at` を更新する。
- 経過秒数 $\Delta t$ に対する重み `decay_weight` は、**72 時間半減期の連続指数減衰** $\exp(-\ln 2 \cdot \Delta t / 72\text{h})$ に、**直近 1 時間以内の線形リセンシーブースト** $1 - \Delta t / 1\text{h}$（最大 $+1.0$）を加算して求める。
- クエリ入力時は `round(22 * ln(1 + launch_count * decay_weight))` に対数圧縮した上で上限 `100`（`MAX_FRECENCY_QUERY_BONUS`）でキャップする。これにより頻繁に起動するアプリでも、別アプリの完全一致ボーナス（`120`）を不当に逆転しないバランスを保つ。
- 空クエリ時は `pinned_apps` 指定アプリを最上部に並べ、残りを広レンジ Frecency スコア（上限 `u32::MAX / 2`）順で返す。

### Query-Item Affinity（クエリ別選択学習）
- クエリ非空でアプリを実行した際、正規化クエリ（`norm_query`、最大 32 文字）と `item_id` の組を `query_affinity` に記録する（テーブル肥大化防止のため上位 1,024 行に自動トリム）。
- 次回検索時、`decay_weight` と対数スケーリングを用いて **完全一致クエリに最大 `+260`**、**前方一致クエリに最大 `+110`** の親和性ボーナスを加算し、ユーザー固有の略称と選択傾向に即座に適応する。

## 7. データ保存とアイコンキャッシュ

### SQLite スキーマ（`%LOCALAPPDATA%\kasumi\kasumi.db`）
SQLite は `rusqlite` を WAL モード（`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;`）で開く。

- **`apps` テーブル:** `id` (PK), `name`, `alt_names`, `exec_path`, `launch_args`, `working_dir`, `aumid`, `icon_hash`, `source`, `updated_at`, `shortcut_path`
  - 既存 DB を開いた際は `PRAGMA table_info(apps)` を検査し、`shortcut_path` 列が未追加であれば `ALTER TABLE apps ADD COLUMN shortcut_path TEXT` で自動マイグレーションを行う。
- **`usage` テーブル:** `item_id` (PK), `launch_count`, `last_used_at`
- **`query_affinity` テーブル:** `norm_query`, `item_id`, `select_count`, `last_used_at`（複合 PK: `(norm_query, item_id)`）

### アイコンキャッシュと UI LRU
- スキャン・差分検出時にバックグラウンドで `64x64` PNG を抽出し、`%LOCALAPPDATA%\kasumi\icons\<hash>.png` へ保存して UI には `IconRef::CachePath` のみを送る。
- UI プロセス側は容量 64 件・1 ファイル上限 2 MiB（TOCTOU サイズガード付き）の `IconLruCache` で表示対象のみ遅延デコードする。
- ウィンドウ非表示時は `trim_to(16)` で直近 16 件のハンドルのみ残し、併せて空クエリの検索結果を先行リクエストしておくことで、待機メモリを抑えながら次回表示初フレームでのアイコン欠け・ちらつきを防ぐ。その後、アイドル Stage 1（`ui_trim_after_secs`、既定 60 秒）到達時にキャッシュを全解放し、`trim_working_set()` で物理メモリを OS へ返却する。

## 8. 設定永続化とホットリロード

設定 GUI（`--settings`）および手動編集による `config.toml` の変更を安全かつ無停止で反映するため、以下の永続化・リロード設計を採用する。

- **コメント保持パッチ（`toml_edit`）:** `kasumi-core` の `render_updated_config_toml` により、既存の `config.toml` を `toml_edit::DocumentMut` としてパースし、ユーザーのコメント・空行・書式（decor）を保持したまま変更値のみを上書きしたパッチを生成する。既存ファイルに TOML 構文破損がある場合は、元の内容を `<path>.bak` へ退避した上で既定テンプレートから安全に再生成する。
- **原子的置換:** 設定 GUI・デーモンでは `render_updated_config_toml` で生成したパッチを `kasumi_platform::atomic_write_file`（同一ディレクトリ内の一時ファイル作成＋`sync_all()`＋原子的リネーム、Windows では `MoveFileExW`）で原子的に置換し、書き込み途中のクラッシュや同時読み込みによる設定ファイル破損を防ぐ。また、`kasumi-core` 単体の `save_config_preserving_comments` も同一ディレクトリ内の一時ファイル作成＋`sync_all()`＋リネームによる安全な保存を提供する。
- **新ホットキー競合時の自動ロールバック:** `ReloadConfig` またはファイル監視によるホットリロードでホットキー変更が要求された際、新しいホットキーの登録が `PlatformError::HotkeyConflict` 等で失敗した場合は、直前まで有効だった旧ホットキーの登録を自動的にロールバック・復元する。リロード結果は `DaemonToUi::ConfigReloadResult` として設定 GUI へ返却され、トレイ状態とあわせて競合を即座に通知する。
