# Kasumi 開発ドキュメント

Kasumi は、低スペック PC での常駐を前提に設計する Rust 製アプリランチャーである。
v0.1 ではアプリ検索と起動に機能を絞り、将来的に電卓やクリップボード履歴、外部プラグインを追加できる土台を整える。

## 対象 OS と開発順

| 優先度 | OS | 対象バージョン | 方針 |
| :--- | :--- | :--- | :--- |
| **Tier 1（v0.1）** | Windows | Windows 10 (21H2 以降) / Windows 11 (x86_64) | 最初に実装と動作検証を完了する |
| **Tier 2（v0.2 以降）** | macOS | macOS 13 以降 (Apple Silicon / Intel) | 署名・公証の手間を避けるため v0.1 では実装しない。OS 依存層の境界だけ先に切る |

## ドキュメント一覧

1. [01_mvp_spec_and_performance.md](./01_mvp_spec_and_performance.md)
   - v0.1 の機能範囲、やらないこと、想定 PC スペック、性能目標と計測方法
2. [02_architecture.md](./02_architecture.md)
   - プロセス構成、Cargo ワークスペース分割、将来拡張用のデータモデル、IPC、キャッシュ設計
3. [03_platform_integration.md](./03_platform_integration.md)
   - Windows の具体実装方針（アプリ取得・アイコン・ホットキー・IME）と、macOS 移植時の想定 API

## 主要技術スタック（v0.1）

- **言語:** Rust (edition 2021 または 2024)
- **GUI:** Iced（`tiny-skia` による CPU 描画を既定とする）
- **検索:** `nucleo-matcher`
- **データ保存:** SQLite（`rusqlite` / WAL モード）
- **設定ファイル:** TOML（`serde` + `toml`）
- **OS API（Windows）:** `windows` クレート（`windows-rs`）
