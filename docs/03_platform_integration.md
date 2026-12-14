# 03. OS 連携仕様書（Windows 優先・macOS 将来設計）

## 1. OS 抽象化の境界（`kasumi-platform`）

OS 固有の API 呼び出しはすべて `kasumi-platform` クレートに閉じ込め、`kasumi-daemon` や `kasumi-ui` からはトレイトと共通データ型経由でのみ利用する。

```rust
pub trait AppScanner: Send + Sync {
    fn scan_apps(&self, extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError>;
    fn watch_dirs(&self, extra_dirs: &[PathBuf]) -> Vec<PathBuf>;
}

pub trait IconExtractor: Send + Sync {
    fn extract_png(&self, entry: &AppEntry, size: u32) -> Result<Option<Vec<u8>>, PlatformError>;
}

pub trait AppLauncher: Send + Sync {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError>;
    fn open_install_dir(&self, entry: &AppEntry) -> Result<(), PlatformError>;
    fn open_url_or_path(&self, target: &str) -> Result<(), PlatformError>;
    fn open_text_file(&self, path: &Path) -> Result<(), PlatformError>;
    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError>;
    fn lock_workstation(&self) -> Result<(), PlatformError>;
    fn sleep_system(&self) -> Result<(), PlatformError>;
}

pub trait WindowHelper: Send + Sync {
    fn turn_off_ime(&self, window_handle: RawWindowHandle);
    fn force_foreground(&self, window_handle: RawWindowHandle);
    fn allow_set_foreground(&self, pid: u32);
    fn configure_tool_window(&self, window_handle: RawWindowHandle);
    fn position_on_monitor(
        &self,
        window_handle: RawWindowHandle,
        logical_width: f32,
        logical_height: f32,
        policy: MonitorPolicy,
    );
    fn is_window_foreground(&self, window_handle: RawWindowHandle) -> bool;
    fn is_pid_foreground(&self, pid: u32) -> bool;
    fn is_system_light_theme(&self) -> Option<bool>;
    fn sync_window_theme(&self, is_light: bool);
}

pub trait HotkeyListener: Send + Sync {
    fn listen(
        &self,
        hotkey: HotkeySpec,
        on_trigger: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn HotkeyHandle>, PlatformError>;
}

pub trait AutostartManager: Send + Sync {
    fn enable(&self, exe_path: &Path) -> Result<(), PlatformError>;
    fn disable(&self) -> Result<(), PlatformError>;
    fn is_enabled(&self) -> Result<bool, PlatformError>;
}

pub enum TrayAction {
    OpenLauncher,
    OpenSettings,
    RebuildIndex,
    OpenConfig,
    ReloadConfig,
    ToggleAutostart,
    CheckOrApplyUpdate,
    Exit,
}

pub struct TrayMenuState {
    pub hotkey_label: String,
    pub hotkey_conflict: bool,
    pub autostart_enabled: bool,
    pub is_scanning: bool,
    pub version: String,
    pub available_update: Option<String>,
}

pub trait TrayHandle: Send {
    fn stop(&self);
    fn update_state(&self, state: TrayMenuState);
    fn notify(&self, title: &str, body: &str, is_warning: bool);
}

pub trait TrayIcon: Send + Sync {
    fn start(
        &self,
        tooltip: &str,
        on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError>;
}

pub trait Updater: Send + Sync {
    fn fetch_latest_release(&self, current_version: &str) -> Result<ReleaseInfo, PlatformError>;
    fn download_and_spawn_update(
        &self,
        release: &ReleaseInfo,
        current_exe: &Path,
    ) -> Result<(), PlatformError>;
}

pub trait DialogHelper: Send + Sync {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, PlatformError>;
}
```

- トレイト群に加えて、クロスプラットフォーム補助関数として `trim_working_set()`（未使用物理メモリの OS 返却）と `atomic_write_file()`（一時ファイル＋`sync_all`＋原子的置換）をクレートルートに提供する。

- `HotkeySpec` は `"Alt+Space"` や `"Ctrl+Shift+K"` に加え、JIS キーボードの `"Muhenkan"`（`NonConvert`）・`"Henkan"`（`Convert`）・`"Kana"` 単体および修飾キー組み合わせ、さらに `"Ctrl++"` のような末尾 `+` キーを正規化してパースする。ホットキー競合は `PlatformError::HotkeyConflict` として区別する。
- `crates/kasumi-platform/src/windows/` に Windows 本実装を置き、`macos/` および `unix_stub/` には他 OS 上でのビルド・単体テスト・クロス検証を通すためのスタブ実装を置く。

## 2. Windows 実装詳細（Tier 1 / v0.1）

Windows API の呼び出しには Microsoft 公式の `windows` クレート（`windows-rs`）を使用する。

### 2.1 アプリ一覧の取得・名寄せ・差分監視
1. **スタートメニューの走査（`AppSource::StartMenu`）**
   - `%ProgramData%\Microsoft\Windows\Start Menu\Programs` と `%APPDATA%\Microsoft\Windows\Start Menu\Programs` を再帰走査する（最大深さ 16）。
   - `.lnk` は `IShellLinkW` でリンク先パス・引数・作業ディレクトリを解決しつつ `.lnk` 自体のパスを `shortcut_path` に保持し、親サブフォルダ名を `alt_names` へ追加する。
   - `.url` は原則除外するが、`steam://` や `epicgames://` のような専用アプリ URI スキーム（`http` / `https` / `file` / `mailto` 等の汎用スキーム以外）を指すショートカットのみ取り込む。
2. **WinGet Links とユーザー追加ディレクトリ（`AppSource::CustomDir`）**
   - `%LOCALAPPDATA%\Microsoft\WinGet\Links`（存在時）と `extra_scan_dirs` を走査し、`.lnk` に加えて直接配置された `.exe`（深さ 3 まで）およびファイル symlink を収集する。
3. **Microsoft Store / パッケージアプリの列挙（`AppSource::StoreApp`）**
   - `SHGetKnownFolderItem` で `FOLDERID_AppsFolder` を開き、`IShellItem` から表示名と `AppUserModelId`（AUMID）を取得する。
4. **ノイズ除外と安全な名寄せ**
   - `Uninstall` / `アンインストール` や `unins*.exe` の部分一致、`help` / `readme` / `manual` / `documentation` の単語境界トークン一致（`Helper` 等は温存）、ワイルドカード対応の `excluded_apps` で不要項目を除外する。
   - 名寄せ（`AppDeduplicator`）では、同名でも実行ファイルパスが異なるアプリや、`cmd.exe` / `powershell.exe` / `javaw.exe` 等の汎用ホスト実行ファイルで起動引数が異なるエントリを別アプリとして保持する。
5. **ファイル監視（`FileWatcher`）**
   - ポーリングは行わず、`notify`（Windows では `ReadDirectoryChangesW`）で `watch_dirs`（スタートメニュー・WinGet Links・`extra_scan_dirs`）の変更イベントを検知したときだけデバウンス付きで再スキャンする。

### 2.2 高解像度アイコン抽出（64x64 PNG）
- `shortcut_path`（`.lnk` 等）→ `shell:AppsFolder\<aumid>` → `exec_path` の優先順で `SHCreateItemFromParsingName` と `IShellItemImageFactory::GetImage(SIZE(64, 64), SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK)` を呼び出す。これにより `.lnk` に個別設定されたカスタムアイコンや Store アプリのタイル画像を高 DPI 環境でも鮮明な `64x64` で取得できる。
- シェルイメージ取得に失敗した場合は `SHGetFileInfoW` + `GetIconInfo` + `GetDIBits` による Win32 アイコン抽出へフォールバックし、24bpp ビットマップのアルファ値補正やモノクロマスク合成を経て PNG 化する。
- COM STA 初期化および `HBITMAP` / `HICON` / メモリ `HDC` はすべて専用の RAII ガードで管理し、GDI / COM リークを防止する。

### 2.3 グローバルホットキーとシステムトレイ
- **ホットキー待機:** 非表示のメッセージ専用ウィンドウ（`HWND_MESSAGE`）で `RegisterHotKey` と `GetMessageW` ループを回し、待機時 CPU 0.0% を維持する。低レベルキーボードフック（`WH_KEYBOARD_LL`）は使わない。JIS キーの `VK_NONCONVERT`（無変換）・`VK_CONVERT`（変換）・`VK_KANA` にも対応する。
- **競合検知と通知:** 他アプリが同じキーを占有している場合は `PlatformError::HotkeyConflict` を返し、デーモンは終了せず常駐を継続する。システムトレイ（`Shell_NotifyIconW`）の `NIF_INFO` 警告バルーン通知で競合を知らせ、メニューとツールチップにも競合警告を表示する。警告バルーンがクリックされた際（`NIN_BALLOONUSERCLICK`）は `TrayAction::OpenSettings` を発火して設定 GUI へ直接遷移する。
- **動的トレイメニューと設定 GUI 連携:** `TrayHandle::update_state` により、現在のホットキー表記、スキャン実行中ステータス、自動起動のチェック状態、バージョン番号をコンテキストメニューへ動的に反映する。メニューには `TrayAction::OpenSettings` に対応する「設定...」項目を備え、オンデマンド設定 GUI（`kasumi.exe --settings`）を即座に開ける。

### 2.4 ウィンドウ配置・DWM 外観・フォーカス・IME 制御
- **ツールウィンドウ化と Win11 角丸:** 拡張スタイルに `WS_EX_TOOLWINDOW` を付与（`WS_EX_APPWINDOW` を除去）してタスクバーから隠し、`DwmSetWindowAttribute(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND)` を適用して Windows 11 ネイティブの角丸とシステムシャドウを有効にする。
- **Per-Monitor DPI 追従配置:** `MonitorPolicy` に従い `MonitorFromPoint`（カーソル位置）または `MonitorFromWindow`（アクティブウィンドウ）で対象モニターを特定し、`GetMonitorInfoW` の作業領域（`rcWork`）と `GetDpiForMonitor(MDT_EFFECTIVE_DPI)` の実効スケールから物理座標を算出して、横中央・上から 24% の位置へ `SetWindowPos` で配置する。
- **安全なフォアグラウンド移行:** デーモン側の `AllowSetForegroundWindow` に加え、応答なしアプリに巻き込まれてデッドロックする恐れがある `AttachThreadInput` は使わず、直接の `SetForegroundWindow` が拒否された場合のみ未割当仮想キー（`0xFF`）の `KEYEVENTF_KEYUP` を `SendInput` で 1 回送ってフォアグラウンドロックを解除する。また `is_window_foreground` / `is_pid_foreground` で OS 上の実フォーカス状態を判定し、ホットキー押下時の確実なトグル動作と 400ms 猶予後のフォーカス喪失クローズを支える。
- **IME 自動オフ:** ウィンドウのフォーカス確立後に `ImmGetContext` → `ImmSetOpenStatus(himc, FALSE)` → `ImmReleaseContext` を呼び、日本語入力がオンだった環境でも即座に半角英数で検索を開始できるようにする。

### 2.5 アプリ起動・エディタ起動・クリップボード・電源操作
- **アプリ / URL 起動:** Win32 アプリ・`.lnk`・専用スキーム `.url`・Web URL は `ShellExecuteExW`（作業ディレクトリと引数を継承、管理者実行時は verb `"runas"`）で起動する。Store アプリは `IApplicationActivationManager::ActivateApplication` に AUMID を渡し、失敗時は `shell:AppsFolder\<aumid>` 経由へフォールバックする。
- **テキスト設定ファイル起動:** `open_text_file` で `config.toml` を開く際、`.toml` に既定エディタが関連付けられていない環境で `ShellExecuteExW("open")` が失敗した場合は、自動的に `notepad.exe "<path>"` で開く。
- **Win32 Unicode クリップボード:** `set_clipboard_text` は外部クレートを追加せず、`OpenClipboard` / `EmptyClipboard` / `GlobalAlloc(GMEM_MOVEABLE)` / `SetClipboardData(CF_UNICODETEXT)` で UTF-16 テキストを直接コピーする。
- **画面ロックとスリープ:** 画面ロックは `LockWorkStation`、システムスリープは `SetSuspendState(false, false, false)` を呼び出す。

### 2.6 自動起動と配布パッケージ
- **自動起動:** レジストリ `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` の `Kasumi` 値に `"<kasumi.exe>" --daemon` を登録・削除する（管理者権限不要）。
- **配布形態:**
  - **Inno Setup インストーラー（`packaging/windows/kasumi.iss`）:** `PrivilegesRequired=lowest` により UAC 昇格不要で `%LOCALAPPDATA%\Programs\Kasumi` へ導入する（日英 UI、スタートメニュー登録、ログイン時自動起動タスク、更新・アンインストール時の実行中プロセス自動終了に対応）。
  - **ポータブル ZIP（`kasumi-windows-x86_64.zip`）:** 単一の `kasumi.exe` を任意のフォルダへ展開してそのまま利用できる。
  - **Scoop マニフェスト（`packaging/scoop/kasumi.json`）:** GitHub Release アセットとしても自動生成・添付し、`scoop install` / `scoop update` に対応する。

### 2.7 内蔵アップデータ（WinHTTP + SHA-256 検証 + 自己更新）
- **外部 HTTP クレート不要の HTTPS 通信:** OS 標準の WinHTTP API（`WinHttpOpen` + `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` + `WINHTTP_FLAG_SECURE`）で GitHub Releases API および公式アセット（`https://github.com/misty-swan/kasumi/releases/` 限定）を取得し、バイナリ肥大化を防ぐ。
- **厳密な整合性検証:** `SHA256SUMS.txt` を取得し、ダウンロードしたインストーラーまたはポータブル ZIP の SHA-256 ダイジェストを検証してから更新処理を続行する。
- **導入形態に応じた自動更新:**
  - **インストーラー環境（同ディレクトリに `unins000.exe` が存在）:** 非表示バッチ経由で `kasumi-setup-x86_64.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART` を起動し、現在のデーモンをクリーンシャットダウンした上で上書き更新後に `--daemon` で再起動する。
  - **ポータブル環境:** `tar.exe -xf` で新バイナリを展開し、非表示バッチと現行 `kasumi.exe` の `.exe.old` リネーム退避によって実行中ロックを回避して差し替え、`--daemon` で再起動する（残った `kasumi.exe.old` は次回起動冒頭の `cleanup_old_executable()` で自動削除する）。

### 2.8 Working Set 解放と原子的ファイル書き込み
- **Working Set 解放（`trim_working_set()`）:** `crates/kasumi-platform/src/windows/process.rs` で Win32 `EmptyWorkingSet(GetCurrentProcess())` を呼び出し、失敗時は `SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)` へフォールバックする。UI プロセスのアイドル Stage 1（`ui_trim_after_secs` 到達時）などで未使用の物理メモリを OS へ返却するために使用する（非 Windows では no-op）。
- **原子的ファイル書き込み（`atomic_write_file()`）:** 対象ファイルと同一ディレクトリに一時ファイル（`<filename>.tmp.<pid>.<seq>`）を作成してデータを書き込み、`File::sync_all()` でディスクへフラッシュした上で、Windows では `replace_file_atomic()`（Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`、一時的な共有ロック等を想定し最大 3 回リトライ）によって原子的に置換する。リトライ失敗時は一時ファイルを削除してクリーンアップする。

### 2.9 ネイティブフォルダ選択ダイアログ（`DialogHelper::pick_folder()`）
- `crates/kasumi-platform/src/windows/dialog.rs`（`WindowsDialogHelper`）で、外部クレートを追加せず Win32 COM の `IFileOpenDialog` を直接利用してネイティブのフォルダ選択ダイアログを表示する。
- ダイアログオプションに `FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM` を設定し、`IShellItem::GetDisplayName(SIGDN_FILESYSPATH)` から選択パスを取得する。ユーザーによるキャンセル（`ERROR_CANCELLED`）時はエラーとせず `Ok(None)` を返す。
- COM STA 初期化（`CoInitializeEx(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)`）および返却文字列（`PWSTR` の `CoTaskMemFree`）はそれぞれ専用 RAII ガードで管理し、リソースリークを防止する。

## 3. macOS 実装メモ（Tier 2 / v0.2 以降）

macOS 版は v0.1 では本実装しないが、抽象化トレイトが Windows 専用に偏らないよう想定 API を整理しておく。

- **後回しにする理由:** 配布時に Developer ID 証明書によるコード署名と Apple 公証（Notarization）が必要であり、未署名バイナリでは Gatekeeper 警告により利用ハードルが高くなるため。
- **アプリ一覧取得:** `/Applications`、`/System/Applications`、`~/Applications` 配下の `.app` バンドルを走査し、`Info.plist` から `CFBundleDisplayName`、`CFBundleName`、`CFBundleIdentifier` を読む。
- **アイコン抽出:** `NSWorkspace` の `iconForFile:` から画像を取得し、`64x64` PNG に変換してキャッシュする。
- **グローバルホットキー:** アクセシビリティ権限が不要な Carbon `RegisterEventHotKey` を第一候補とする。
- **ウィンドウ・IME 制御:** `NSPanel`（`nonactivatingPanel` + `canJoinAllSpaces`）でフルスクリーン Space 上にも重ねて表示し、Text Input Source Services（`TISSelectInputSource`）で ASCII 入力へ切り替える。
- **アプリ起動・IPC:** `NSWorkspace` の `openApplicationAtURL:configuration:completionHandler:` で起動し、IPC には Unix Domain Socket（`<temp_dir>/kasumi-<token>.sock`）を使う。
