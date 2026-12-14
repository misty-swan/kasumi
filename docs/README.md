# Kasumi 開発ドキュメント

Kasumi は、低スペック PC での常駐を前提に設計した Rust 製アプリランチャーである。
v0.1 では高速なアプリ検索・起動（ローマ字照合・クエリ別選択学習対応）を中核としつつ、常駐メモリや依存クレートを肥大化させない範囲でビルトイン電卓（四則演算・基数変換・単位換算）、URL 直接起動・Web 検索、システムコマンド（`>`）を統合し、将来のクリップボード履歴や外部プラグインを追加できる拡張基盤を備える。

## 対象 OS と開発順

| 優先度 | OS | 対象バージョン | 方針 |
| :--- | :--- | :--- | :--- |
| **Tier 1（v0.1）** | Windows | Windows 10 (21H2 以降) / Windows 11 (x86_64) | 本実装および Inno Setup インストーラー・ポータブル ZIP 配布を提供 |
| **Tier 2（v0.2 以降）** | macOS / Linux | macOS 13 以降 (Apple Silicon / Intel) ほか | 署名・公証や環境差異の検証を後回しにするため、v0.1 では OS 抽象化トレイトとスタブのみ用意する |

## ドキュメント一覧

1. [01_mvp_spec_and_performance.md](./01_mvp_spec_and_performance.md)
   - v0.1 の実装仕様（表示制御・2 段階アイドル制御、スキャン、検索・ランキング・ビルトイン機能、キーボード操作、コンフィグ GUI・設定・トレイ運用）、Non-Goals、想定 PC スペック、性能目標と計測方法
2. [02_architecture.md](./02_architecture.md)
   - 常駐デーモン・検索 UI・オンデマンド設定 GUI（`--settings`）のプロセス構成と 2 段階アイドル制御（プリウォーム・単発タイマー化対応）、Cargo ワークスペース構成、4 プロバイダ統合データモデル、IPC プロトコル、Frecency / Query Affinity、SQLite・アイコンキャッシュ設計
3. [03_platform_integration.md](./03_platform_integration.md)
   - `kasumi-platform` のトレイト境界、Windows 具体実装（アプリ取得・64x64 アイコン抽出・JIS 対応ホットキー・トレイ通知・Per-Monitor DPI・IME/フォーカス制御・Working Set トリム・原子的ファイル置換・インストーラー配布）、macOS 移植時の想定 API

## 主要技術スタック（v0.1）

- **言語:** Rust (edition 2021)
- **GUI:** Iced（`tiny-skia` による CPU 描画を既定とする）
- **非同期・IPC:** Tokio（Named Pipe / Unix Domain Socket）+ `postcard`
- **検索:** `nucleo-matcher` + 内蔵ローマ字変換・日本語標準アプリ辞書
- **データ保存:** SQLite（`rusqlite` / WAL モード）
- **ファイル監視・設定:** `notify` / TOML（`serde` + `toml` + `toml_edit`）
- **OS API（Windows）:** `windows` クレート（`windows-rs`）
