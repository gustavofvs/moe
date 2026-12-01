use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub fn configure_command(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

struct JobHandle(usize);

impl Drop for JobHandle {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}

pub struct ProcessGroup(Option<JobHandle>);

impl ProcessGroup {
    pub fn attach(child: &Child) -> Self {
        let Some(job) = create_kill_on_close_job() else {
            return Self(None);
        };
        if !assign_process_to_job(job, child.as_raw_handle()) {
            close_handle(job);
            return Self(None);
        }
        Self(Some(JobHandle(job)))
    }

    pub fn kill_tree(&self, child: &mut Child) {
        if let Some(job) = &self.0 {
            terminate_job(job.0);
        }
        let _ = child.kill();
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

#[cfg(test)]
pub fn link_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    if std::os::windows::fs::symlink_dir(src, dst).is_ok() {
        return Ok(());
    }
    let status = Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(dst)
        .arg(src)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mklink /J failed"))
    }
}
