use std::path::PathBuf;

pub use std::os::unix::net::{UnixListener, UnixStream};

use super::home_dir;

pub fn default_socket_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home_dir().join("Library/Application Support/Moe/moe.sock")
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirs::data_dir().unwrap_or_else(|| home_dir().join(".local/share")).join("moe/moe.sock")
    }
}
