use std::path::PathBuf;

pub use uds_windows::{UnixListener, UnixStream};

use super::home_dir;

pub fn default_socket_path() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(home_dir).join("Moe").join("moe.sock")
}
