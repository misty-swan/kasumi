pub mod autostart;
pub mod dialog;
pub mod hotkey;
pub mod icon;
pub mod launcher;
pub mod process;
pub mod scanner;
pub mod tray;
pub mod updater;
pub mod window;

pub use autostart::WindowsAutostartManager;
pub use dialog::WindowsDialogHelper;
pub use hotkey::WindowsHotkeyListener;
pub use icon::WindowsIconExtractor;
pub use launcher::WindowsAppLauncher;
pub use process::{
    attach_parent_console, create_restricted_named_pipe_raw, harden_process_security,
    replace_file_atomic, trim_working_set, try_acquire_single_instance, wait_for_process_exit,
    SingleInstanceGuard,
};
pub use scanner::WindowsAppScanner;
pub use tray::WindowsTrayIcon;
pub use updater::WindowsUpdater;
pub use window::WindowsWindowHelper;
