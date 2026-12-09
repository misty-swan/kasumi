# 03. OS 連携仕様書（Windows 優先・macOS 将来設計）

## 1. OS 抽象化の境界（`kasumi-platform`）

OS 固有の処理はすべて `kasumi-platform` クレートに閉じ込める。`kasumi-daemon` や `kasumi-ui` からはトレイト経由でのみ呼び出す。

```rust
pub trait AppScanner: Send + Sync {
    fn scan_apps(&self, extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError>;
}

pub trait IconExtractor: Send + Sync {
    fn extract_png(&self, entry: &AppEntry, size: u32) -> Result<Option<Vec<u8>>, PlatformError>;
}

pub trait AppLauncher: Send + Sync {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError>;
}

pub trait WindowHelper: Send + Sync {
    fn turn_off_ime(&self, window_handle: RawWindowHandle);
    fn force_foreground(&self, window_handle: RawWindowHandle);
}
```

- `crates/kasumi-platform/src/windows/`: v0.1 で本実装する。
- `crates/kasumi-platform/src/macos/`: v0.1 ではコンパイルを通すためのスタブのみ置く。

---

## 2. Windows 実装方針（Tier 1 / v0.1）

Windows API の呼び出しには Microsoft 公式の `windows` クレート（`windows-rs`）を使う。

### 2.1 アプリ一覧の取得
Windows のアプリは従来型（Win32）と Microsoft Store 型（UWP / MSIX）が混在するため、次の 2 系統で収集して名寄せする。

1. **スタートメニューの走査（`.lnk`）**
   - 対象ディレクトリ:
     - `%ProgramData%\Microsoft\Windows\Start Menu\Programs`
     - `%APPDATA%\Microsoft\Windows\Start Menu\Programs`
   - `IShellLinkW` を使ってリンク先の実行ファイルパス、引数、作業ディレクトリ、アイコン参照先を取得する。
   - リンク先が存在しないもの、名前に `Uninstall` / `アンインストール` / `Help` / `Readme` を含むもの、拡張子が `.url` や `.chm` のものは既定で除外する。

2. **Microsoft Store アプリの列挙**
   - `SHGetKnownFolderItem` で `FOLDERID_AppsFolder` を開き、配下の `IShellItem` を列挙して表示名と `AppUserModelId`（AUMID）を取得する。
   - スタートメニュー側で既に拾った同一アプリとは、表示名・実行パス・AUMID を照合して重複をまとめる。

3. **差分更新（ファイル監視）**
   - ポーリングは行わない。`ReadDirectoryChangesW`（または `notify` クレート）でスタートメニューの変更を監視し、変更があったときだけバックグラウンドで再スキャンする。

### 2.2 アイコン抽出
- **Win32 アプリ / `.lnk`:** `SHGetFileInfoW` または `ExtractIconExW` で `HICON` を取得し、`GetDIBits` で RGBA ビットマップを取り出して PNG に変換する。
- **Store アプリ:** `IShellItemImageFactory::GetImage` で `HBITMAP` を取得し、同様に PNG 化する。
- **注意点:** COM 呼び出しは専用のスレッド（`CoInitializeEx` 済み）で実行し、スキャン処理がホットキー待機や UI を止めないようにする。`HICON` や `HBITMAP` などの GDI ハンドルは取得後に必ず解放し、リークを防ぐ。

### 2.3 グローバルホットキー
- デーモン内に非表示のメッセージ専用ウィンドウ（`HWND_MESSAGE`）を作成し、`RegisterHotKey` でホットキーを登録する。
- `GetMessageW` ループで待機するため、アイドル時の CPU 使用率は 0% になる。
- 低レベルキーボードフック（`WH_KEYBOARD_LL`）は入力遅延やセキュリティソフトの誤検知につながるため採用しない。

### 2.4 ウィンドウ制御と IME 制御
- **タスクバー非表示:** ウィンドウ拡張スタイルに `WS_EX_TOOLWINDOW` を付与する。
- **フォーカス取得:** Windows はバックグラウンドプロセスからの `SetForegroundWindow` を制限している。ホットキー受信直後はフォアグラウンド遷移が許可されやすいため、デーモンが `AllowSetForegroundWindow` で UI プロセスへ権限を渡してから `Show` を送る。
- **自動非表示:** UI 側でフォーカス喪失（`WM_ACTIVATE` の `WA_INACTIVE`）を検知したらウィンドウを隠す。
- **IME 自動オフ:** ウィンドウがアクティブになったタイミングで `ImmGetContext` → `ImmSetOpenStatus(himc, FALSE)` → `ImmReleaseContext` を呼び、直接入力へ戻す。

### 2.5 アプリ起動
- **Win32 アプリ:** `ShellExecuteExW` を使い、リンクに設定された作業ディレクトリと引数を引き継いで起動する。「管理者として実行」のときは verb に `"runas"` を指定する。
- **Store アプリ:** `IApplicationActivationManager::ActivateApplication` に AUMID を渡して起動する。

### 2.6 自動起動と配布（v0.1）
- **自動起動:** レジストリ `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` に `kasumi.exe --daemon` を登録する（管理者権限不要）。
- **配布形態:** v0.1 は単一のポータブル実行ファイル（ZIP 配布）を基本とする。インストーラー（MSI）や winget 登録は動作が安定してから検討する。

---

## 3. macOS 実装メモ（Tier 2 / v0.2 以降）

macOS 版は v0.1 では実装しないが、Windows 実装時に抽象化が偏らないよう想定 API をここに控えておく。

### 後回しにする理由
- 配布時に Developer ID 証明書によるコード署名と Apple の公証（Notarization）が必要になる。
- 署名なしで配布すると Gatekeeper の警告が出て検証・利用のハードルが上がる。

### 将来実装時の想定アプローチ
- **アプリ一覧取得:** `/Applications`、`/System/Applications`、`~/Applications` 配下の `.app` バンドルを走査し、`Info.plist` から `CFBundleDisplayName`、`CFBundleName`、`CFBundleIdentifier` を読む。
- **アイコン抽出:** `NSWorkspace` の `iconForFile:` から画像データを取得し、Windows 版と同じく `64x64` PNG に変換してキャッシュする。
- **グローバルホットキー:** アクセシビリティ権限が不要な Carbon の `RegisterEventHotKey` を第一候補とする。
- **ウィンドウ表示:** `NSPanel` を使い、`nonactivatingPanel` と `canJoinAllSpaces` を設定して、フルスクリーン中のアプリから Space を切り替えずに重ねて表示できるようにする。
- **IME 自動オフ:** Text Input Source Services（`TISCopyCurrentASCIICapableKeyboardInputSource` / `TISSelectInputSource`）で ASCII 入力ソースへ切り替える。
- **アプリ起動:** `NSWorkspace` の `openApplicationAtURL:configuration:completionHandler:` を使う。
- **IPC:** Named Pipe の代わりに Unix Domain Socket（`$TMPDIR/kasumi.sock`）を使う。
