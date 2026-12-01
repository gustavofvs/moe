use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub use uds_windows::{UnixListener, UnixStream};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

use super::home_dir;

/// Unique NTFS file identity `(volume_serial, index_high, index_low)`.
pub type SocketId = (u32, u32, u32);

pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(home_dir).join("Moe")
}

pub fn run_dir() -> PathBuf {
    data_dir().join("run")
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn configure_background_command(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

pub fn configure_child(cmd: &mut Command, own_group: bool) {
    let flags = if own_group { CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP } else { CREATE_NO_WINDOW };
    cmd.creation_flags(flags);
}

pub fn configure_detached(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

/// Win32 Job Object handle stored as `usize` so it stays `Send + Sync` without `unsafe impl`.
struct JobHandle(usize);

impl Drop for JobHandle {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}

/// Owns a Win32 Job Object assigned to an agent process so the agent and all of its
/// descendants (`claude`, `codex`, MCP servers) can be terminated atomically.
pub struct ProcessGroup(Option<JobHandle>);

impl ProcessGroup {
    pub fn attach(child: &Child) -> Self {
        let Some(job) = create_kill_on_close_job() else {
            tracing::warn!("could not create Win32 job object for agent process");
            return Self(None);
        };
        if !assign_process_to_job(job, child.as_raw_handle()) {
            tracing::warn!("could not assign agent process to Win32 job object");
            close_handle(job);
            return Self(None);
        }
        Self(Some(JobHandle(job)))
    }

    pub fn kill_tree(&self, child: &mut Child) {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        if let Some(job) = &self.0 {
            terminate_job(job.0);
        }
        let _ = child.kill();
    }

    pub fn kill_descendants_after_exit(&self, _pid: u32) {
        if let Some(job) = &self.0 {
            terminate_job(job.0);
        }
    }
}

/// Creates an anonymous Job Object configured to kill assigned processes when closed.
#[allow(unsafe_code)]
fn create_kill_on_close_job() -> Option<usize> {
    // SAFETY: null security attributes and name create an unnamed kernel job object.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return None;
    }
    // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain C struct where all-zero bits is valid.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `info` is properly initialized and sized for `JobObjectExtendedLimitInformation`.
    let ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
        )
    };
    if ok == 0 {
        close_handle(job as usize);
        return None;
    }
    Some(job as usize)
}

#[allow(unsafe_code)]
fn assign_process_to_job(job: usize, process: std::os::windows::io::RawHandle) -> bool {
    // SAFETY: `job` is an open Job Object handle and `process` is a valid `Child` process handle.
    unsafe { AssignProcessToJobObject(job as HANDLE, process as HANDLE) != 0 }
}

#[allow(unsafe_code)]
fn terminate_job(job: usize) {
    // SAFETY: `job` is an open Job Object handle owned by `JobHandle`.
    unsafe {
        let _ = TerminateJobObject(job as HANDLE, 1);
    }
}

#[allow(unsafe_code)]
fn close_handle(handle: usize) {
    // SAFETY: `handle` is an open kernel handle owned solely by the caller.
    unsafe {
        let _ = CloseHandle(handle as HANDLE);
    }
}

#[allow(clippy::unnecessary_wraps)] // Matches the Unix signature where chmod can fail.
pub fn restrict_dir_permissions(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn socket_id(path: &Path) -> Option<SocketId> {
    query_file_id(path)
}

pub fn remove_if_same_id(path: &Path, id: SocketId) {
    if socket_id(path) == Some(id) {
        let _ = std::fs::remove_file(path);
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Reads the NTFS volume + file index of a path (including `AF_UNIX` reparse points).
#[allow(unsafe_code)]
fn query_file_id(path: &Path) -> Option<SocketId> {
    let wide = to_wide_null(path.as_os_str());
    // SAFETY: `wide` is NUL-terminated; opening with access `0` queries metadata only and closes immediately.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain C struct where all-zero bits is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is valid and `info` points to writable stack memory.
    let ok = unsafe { GetFileInformationByHandle(handle, &raw mut info) };
    close_handle(handle as usize);
    (ok != 0).then_some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

/// On Windows, processes already inherit the user and system `PATH`.
#[cfg(test)]
pub fn login_path() -> &'static str {
    ""
}

/// Adds standard Windows developer tool locations to `PATH` so `cargo`, `npx`, `node`,
/// `agy`, `codex`, and `claude` resolve even when launched from Explorer or Start Menu.
pub fn search_path() -> String {
    let home = home_dir();
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend([
        home.join(".local").join("bin"),
        home.join(".bun").join("bin"),
        home.join(".cargo").join("bin"),
        home.join(".volta").join("bin"),
    ]);
    if let Some(appdata) = dirs::data_dir() {
        dirs.push(appdata.join("npm"));
    }
    if let Some(local) = dirs::data_local_dir() {
        dirs.push(local.join("mise").join("shims"));
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    std::env::join_paths(dirs).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn pathext() -> Vec<String> {
    let list: Vec<String> = std::env::var("PATHEXT")
        .ok()
        .map(|s| {
            s.split(';')
                .filter_map(|e| {
                    let lower = e.trim().to_ascii_lowercase();
                    matches!(lower.as_str(), ".com" | ".exe" | ".bat" | ".cmd").then_some(lower)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if list.is_empty() {
        [".com", ".exe", ".bat", ".cmd"].into_iter().map(str::to_string).collect()
    } else {
        list
    }
}

fn resolve_file_with_pathext(candidate: &Path) -> Option<PathBuf> {
    if candidate.is_file() {
        return Some(candidate.to_path_buf());
    }
    if candidate.extension().is_some() {
        return None;
    }
    let name = candidate.file_name()?.to_string_lossy();
    let parent = candidate.parent()?;
    // NTFS is case-insensitive, so a single normalized probe per extension suffices.
    for ext in pathext() {
        let with_ext = parent.join(format!("{name}{ext}"));
        if with_ext.is_file() {
            return Some(with_ext);
        }
    }
    None
}

/// Full path of `bin` on [`search_path`], resolving Windows `PATHEXT` extensions (`.exe`, `.cmd`, `.bat`).
pub fn which(bin: &str) -> Option<PathBuf> {
    if bin.contains(['/', '\\']) || Path::new(bin).is_absolute() {
        return resolve_file_with_pathext(Path::new(bin));
    }
    std::env::split_paths(&search_path()).find_map(|d| resolve_file_with_pathext(&d.join(bin)))
}
