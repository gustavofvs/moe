//! OS-specific helpers for opening files/apps, process groups, symlinks/junctions,
//! keep-awake, and relaunching Moe.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub mod windows_tray;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;
