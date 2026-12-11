pub mod cancellation;
pub(crate) mod connector_process;
#[cfg(windows)]
pub mod conpty;
pub mod desktop;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod desktop_restart;
pub mod exec_resolver;
pub mod exec_runner;
pub mod file_lock;
#[cfg(target_os = "macos")]
mod finder;
pub mod launcher;
pub mod paths;
#[cfg(target_os = "macos")]
pub(crate) mod trusted_desktop;
#[cfg(target_os = "macos")]
pub mod webview;
#[cfg(windows)]
pub(crate) mod windows_desktop;

use serde::Serialize;

/// Operating systems we explicitly support: Windows/macOS
/// differences stay behind this layer so Domain code never branches on OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

impl Platform {
    pub fn current() -> Platform {
        #[cfg(target_os = "macos")]
        return Platform::Macos;
        #[cfg(target_os = "windows")]
        return Platform::Windows;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        return Platform::Linux;
    }
}

pub mod runtime_file;
