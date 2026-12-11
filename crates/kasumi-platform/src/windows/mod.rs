pub mod autostart;
pub mod hotkey;
pub mod icon;
pub mod launcher;
pub mod process;
pub mod scanner;
pub mod tray;
pub mod updater;
pub mod window;

pub use autostart::WindowsAutostartManager;
pub use hotkey::WindowsHotkeyListener;
pub use icon::WindowsIconExtractor;
pub use launcher::WindowsAppLauncher;
pub use process::{attach_parent_console, try_acquire_single_instance, SingleInstanceGuard};
pub use scanner::WindowsAppScanner;
pub use tray::WindowsTrayIcon;
pub use updater::WindowsUpdater;
pub use window::WindowsWindowHelper;
