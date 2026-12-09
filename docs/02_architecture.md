# 02. 拡張前提のアーキテクチャ設計書

## 1. 設計の軸

Kasumi の設計は次の 3 点を軸にする。

1. **常駐と UI の分離:** 常駐デーモンに GUI ライブラリや描画バックエンドをリンクしない。
2. **CPU 描画を既定にする:** Iced の `tiny-skia` を標準にし、古い GPU での描画崩れや VRAM 消費を避ける（GPU 描画は将来のオプトインとする）。
3. **UI を「アプリ専用」にしない:** UI は抽象化された検索結果リストを表示するだけにとどめ、後から電卓やプラグインを足しても UI 側を大きく変えずに済むようにする。

## 2. プロセス構成とライフサイクル

配布と運用を単純にするため、実行ファイルは `kasumi.exe` の 1 つにまとめる。起動引数で役割を切り替える 2 プロセス構成をとる。

```text
[常駐] kasumi.exe --daemon
  │  ・グローバルホットキー待機
  │  ・アプリ一覧と Frecency の保持（インメモリ + SQLite）
  │  ・アイコンキャッシュ管理
  │  ・Named Pipe IPC サーバー
  │
  ├── (ホットキー押下 / IPC 通信)
  ▼
[必要時のみ] kasumi.exe --ui
     ・Iced による検索ウィンドウ描画
     ・入力クエリをデーモンへ送信し、結果リストを表示
     ・非表示のまま 5 分間操作がなければプロセス自体を終了
```

### UI のライフサイクル（ハイブリッド方式）

毎回プロセスを起動すると起動遅延が気になり、逆に UI を常駐させ続けるとメモリを圧迫する。そこで両者の中間をとる。

1. **初回呼び出し:** デーモンが `kasumi.exe --ui` を起動し、IPC 接続後にウィンドウを表示する。
2. **非表示時:** `Esc` やフォーカス喪失でウィンドウを隠す（プロセスは生かしたまま待機）。
3. **再呼び出し（ウォーム）:** デーモンが既存の UI プロセスに `Show` メッセージを送り、即座に再表示する。
4. **アイドル終了:** 非表示のまま設定時間（既定 5 分）が経過したら、UI プロセスを終了してメモリを OS へ返す。

## 3. Cargo ワークスペース構成

機能追加時の影響範囲を限定するため、最初から 4 つのクレートに分ける。

```text
kasumi/
├── Cargo.toml
├── docs/
├── crates/
│   ├── kasumi-core/      # Provider/Item/Action 定義、検索、Frecency、SQLite、設定
│   ├── kasumi-platform/  # OS 抽象化トレイトと OS 別実装（windows 実装 / macos スタブ）
│   ├── kasumi-daemon/    # デーモン本体、IPC サーバー、UI プロセス管理
│   └── kasumi-ui/        # Iced フロントエンド（汎用リスト描画と入力制御）
└── src/
    └── main.rs           # --daemon / --ui / サブコマンドの振り分け
```

### 依存の向き

- `kasumi-core`: 他のワークスペースクレートに依存しない。
- `kasumi-platform`: `kasumi-core` の型定義のみ参照する。
- `kasumi-daemon`: `kasumi-core` と `kasumi-platform` に依存する。`kasumi-ui` には依存しない。
- `kasumi-ui`: `kasumi-core`（IPC メッセージ型・表示用 DTO）と最小限のウィンドウ制御に依存する。

## 4. 将来拡張のためのデータモデル（`kasumi-core`）

v0.1 で実装するのはアプリ起動だけだが、検索元を `Provider` として抽象化しておく。

```rust
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem>;
    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError>;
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

pub struct Action {
    pub id: String,
    pub label: String,
}

pub enum ExecuteOutcome {
    CloseWindow,
    KeepOpen,
    UpdateQuery(String),
}
```

- v0.1 では `AppProvider` のみをデーモンに登録する。
- 将来的に電卓（`CalcProvider`）、クリップボード履歴（`ClipboardProvider`）、外部プラグイン（`PluginProvider`）を追加する際は、このトレイトを実装して登録するだけで検索結果に統合できる。

## 5. IPC プロトコル

- **トランスポート:**
  - Windows: Named Pipe（`\\.\pipe\kasumi-ipc-<ユーザー識別子>`）
  - macOS（将来）: Unix Domain Socket（`$TMPDIR/kasumi.sock`）
- **フレーミングとシリアライズ:** 4 バイト長ヘッダ + `postcard`（または `bincode`）によるバイナリシリアライズ。JSON パースのオーバーヘッドを避ける。
- **主なメッセージ:**
  - **UI → Daemon:** `Search { seq, query }`, `Execute { item_id, action_id }`, `WindowHidden`, `ShutdownNotice`
  - **Daemon → UI:** `Show`, `Hide`, `SearchResults { seq, items }`, `ConfigUpdated`
- 入力が連続したときに古い検索結果で画面を上書きしないよう、すべての検索リクエストに単調増加の `seq` 番号を振る。

## 6. 検索・Frecency 設計

### 検索処理
- デーモン起動時にアプリ一覧をメモリへロードし、検索時はディスク I/O を発生させない。
- `nucleo-matcher` で `title`、`alt_names`、`exec_name` の各フィールドを照合し、最も高いスコアを採用する。

### Frecency スコア
- 起動のたびに `usage` テーブルの `launch_count` を加算し、`last_used_at` を更新する。
- 経過時間に応じた減衰係数を掛ける単純な式でスコアを算出する。
  - 直近 24 時間以内: `× 4.0`
  - 7 日以内: `× 2.0`
  - 30 日以内: `× 1.0`
  - それ以前: `× 0.5`
- 検索クエリがある場合は「ファジーマッチスコア + Frecency ボーナス」で並べ替える。クエリが空のときは Frecency 順の上位件数（例: 10 件）を返す。

## 7. データ保存とアイコンキャッシュ

### SQLite スキーマ（`%LOCALAPPDATA%\kasumi\kasumi.db`）
SQLite は `rusqlite` を WAL モードで開く。

- **`apps` テーブル:** `id`, `name`, `alt_names`, `exec_path`, `launch_args`, `working_dir`, `aumid`, `icon_hash`, `source`, `updated_at`
- **`usage` テーブル:** `item_id`, `launch_count`, `last_used_at`

### アイコンの扱い
- `.exe` や `.lnk` から毎回アイコンを抽出すると描画が引っかかる。
- アプリのスキャン時にアイコンを抽出し、`64x64`（または `32x32`）の PNG に縮小して `%LOCALAPPDATA%\kasumi\icons\<hash>.png` へ保存する。
- UI 側にはファイルパス（またはキャッシュキー）だけ渡し、実際に画面へ表示する分だけ読み込む。
- UI プロセス内のアイコンキャッシュは直近 64 件程度の LRU に制限し、非表示時に破棄する。
