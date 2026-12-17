//! The platform layer. Each file exposes the same functions.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("Unsupported platform: there is only Windows and Linux.");
