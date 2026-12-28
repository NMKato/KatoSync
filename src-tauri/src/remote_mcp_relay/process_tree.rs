// Created by Nikolas Kato on 28.12.2026
//! A program together with everything it starts, so that it can be ended as a whole.
use std::{io, process::Command};
use tokio::process::Child;

#[cfg(unix)]
pub(super) struct Tree(rustix::process::Pid);
#[cfg(unix)]
impl Tree {
    pub(super) fn start(mut command: Command) -> io::Result<(Child, Self)> {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        let child = tokio::process::Command::from(command).spawn()?;
        let group = child.id().and_then(|id| i32::try_from(id).ok());
        let group = group.and_then(rustix::process::Pid::from_raw);
        let group = group.ok_or(io::ErrorKind::NotFound)?;
        Ok((child, Self(group)))
    }
    /// Asks it to end. Returns whether waiting for that makes sense.
    pub(super) fn ask(&self) -> bool {
        rustix::process::kill_process_group(self.0, rustix::process::Signal::TERM).is_ok()
    }
    pub(super) fn end(&self) {
        let _ = rustix::process::kill_process_group(self.0, rustix::process::Signal::KILL);
    }
}

/// A job object. Windows also ends everything in it when KatoSync itself ends.
#[cfg(windows)]
pub(super) struct Tree(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
#[allow(unsafe_code)]
impl Tree {
    pub(super) fn start(mut command: Command) -> io::Result<(Child, Self)> {
        use std::os::windows::{io::FromRawHandle, io::OwnedHandle, process::CommandExt};
        use windows::core::PCWSTR;
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        // CREATE_NO_WINDOW: no console window appears next to the app.
        command.creation_flags(0x0800_0000);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The new handle has no other owner, and `limits` outlives the call.
        let tree = unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            let tree = Self(OwnedHandle::from_raw_handle(job.0));
            let size = size_of_val(&limits) as u32;
            let limits = (&raw const limits).cast();
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, limits, size)?;
            tree
        };
        let mut child = tokio::process::Command::from(command).spawn()?;
        let process = child.raw_handle().ok_or(io::ErrorKind::NotFound)?;
        // A program needs longer to start than this takes, so nothing it starts is missed.
        // SAFETY: `tree` and `child` keep both handles open.
        if let Err(error) = unsafe { AssignProcessToJobObject(tree.job(), HANDLE(process)) } {
            let _ = child.start_kill();
            return Err(error.into());
        }
        Ok((child, tree))
    }
    fn job(&self) -> windows::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        windows::Win32::Foundation::HANDLE(self.0.as_raw_handle())
    }
    /// Windows has no request that every program understands.
    pub(super) fn ask(&self) -> bool {
        false
    }
    pub(super) fn end(&self) {
        // SAFETY: `self` keeps the handle open.
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.job(), 1) };
    }
}
