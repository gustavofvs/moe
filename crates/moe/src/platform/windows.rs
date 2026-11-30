use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn configure_background_command(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Opens a file, folder, or URL with the default Windows handler via `ShellExecuteW`.
#[allow(unsafe_code)]
fn shell_execute_open(target: &OsStr) -> io::Result<()> {
    let verb = to_wide_null(OsStr::new("open"));
    let file = to_wide_null(target);
    // SAFETY: `verb` and `file` are NUL-terminated UTF-16 strings kept alive across the call.
    let rc = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    if (rc as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!("ShellExecuteW failed with code {}", rc as isize)))
    }
}

pub fn open_path(target: &OsStr) -> io::Result<()> {
    shell_execute_open(target)
}

pub fn open_in_app(dir: &Path, app: Option<&str>) -> io::Result<()> {
    match app {
        None => open_path(dir.as_os_str()),
        Some("Terminal") => {
            if let Some(wt) = moe_acp::which("wt") {
                return Command::new(wt).args(["-d"]).arg(dir).spawn().map(|_| ());
            }
            let escaped = dir.display().to_string().replace('\'', "''");
            Command::new("powershell.exe")
                .args(["-NoExit", "-Command", &format!("Set-Location -LiteralPath '{escaped}'")])
                .spawn()
                .map(|_| ())
        }
        Some(name) => {
            let bin = match name {
                "Visual Studio Code" => "code",
                "Cursor" => "cursor",
                "Zed" => "zed",
                other => other,
            };
            let Some(exe) = moe_acp::which(bin) else {
                return Err(io::Error::new(io::ErrorKind::NotFound, format!("{bin} not found on PATH")));
            };
            let mut cmd = Command::new(exe);
            cmd.arg(dir);
            configure_background_command(&mut cmd);
            cmd.spawn().map(|_| ())
        }
    }
}

pub fn installed_editors() -> Vec<&'static str> {
    [("Zed", "zed"), ("Visual Studio Code", "code"), ("Cursor", "cursor")]
        .into_iter()
        .filter(|(_, bin)| moe_acp::which(bin).is_some())
        .map(|(label, _)| label)
        .collect()
}

pub fn relaunch(exe: &Path) -> io::Result<()> {
    tracing::info!(exe = %exe.display(), "restarting Moe");
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-Command",
            "Start-Sleep -Seconds 1; Start-Process -FilePath $env:MOE_RELAUNCH_EXE",
        ])
        .env("MOE_RELAUNCH_EXE", exe)
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

pub fn shutdown_tray() {
    super::windows_tray::shutdown();
}

#[allow(unsafe_code)]
fn set_execution_state(flags: u32) -> u32 {
    // SAFETY: plain Win32 API call taking a bitmask of `EXECUTION_STATE` flags.
    unsafe { SetThreadExecutionState(flags) }
}

pub struct KeepAwake;

impl KeepAwake {
    pub fn start() -> Result<Self, String> {
        if set_execution_state(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) == 0 {
            return Err("SetThreadExecutionState failed".into());
        }
        Ok(Self)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        let _ = set_execution_state(ES_CONTINUOUS);
    }
}

pub fn link_dir(src: &Path, dst: &Path) -> io::Result<()> {
    let src: std::path::PathBuf = src.components().collect();
    let dst: std::path::PathBuf = dst.components().collect();
    if std::os::windows::fs::symlink_dir(&src, &dst).is_ok() {
        return Ok(());
    }
    let status = Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&dst)
        .arg(&src)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("mklink /J failed"))
    }
}

pub fn shell_command(script: &str, _login: bool) -> Command {
    let mut c = Command::new("cmd.exe");
    c.args(["/D", "/S", "/C"]);
    c.raw_arg(format!("\"{script}\""));
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

struct JobHandle(usize);

impl Drop for JobHandle {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}

#[allow(unsafe_code)]
fn create_kill_on_close_job() -> Option<usize> {
    // SAFETY: null security attributes and name create an unnamed kernel job object.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return None;
    }
    // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain C struct where zero-init is valid.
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

pub fn run_in_process_group(mut command: Command, label: &str, timeout: Duration) -> Result<(ExitStatus, String, String), String> {
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{label} did not start: {e}"))?;
    let job = create_kill_on_close_job().and_then(|j| {
        if assign_process_to_job(j, child.as_raw_handle()) {
            Some(JobHandle(j))
        } else {
            close_handle(j);
            None
        }
    });
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            r.map(|mut r| {
                let mut b = String::new();
                let _ = r.read_to_string(&mut b);
                b
            })
            .unwrap_or_default()
        })
    };
    let (out, err) = (drain(child.stdout.take().map(|r| Box::new(r) as _)), drain(child.stderr.take().map(|r| Box::new(r) as _)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if Instant::now() >= deadline => {
                if let Some(j) = &job {
                    terminate_job(j.0);
                }
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{label} timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(format!("{label}: {e}")),
        }
    };
    // Close the job before joining: background descendants may still own the output pipes.
    drop(job);
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    status.map(|s| (s, out, err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exited_shell_cannot_leave_pipe_readers_waiting_on_a_grandchild() {
        let started = Instant::now();
        let (status, _, _) = run_in_process_group(
            shell_command("start /B ping.exe -n 30 127.0.0.1 & exit /b 0", false),
            "background child",
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(status.success());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
