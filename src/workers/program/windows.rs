//! What Windows has instead of a process tree and of `SIGTERM`: a job, which
//! holds a program and all it starts, and Ctrl+C in the console it runs in.

use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, MAXIMUM_REPARSE_DATA_BUFFER_SIZE};
use windows_sys::Win32::System::Console::{AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler, CTRL_C_EVENT};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};

/// The argument this program is started with to interrupt another. See
/// [`interrupt`].
pub const INTERRUPT: &str = "--interrupt-console-of";

/// A console program started by one with no console is given one, on screen.
pub fn without_window(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

/// Whether this is the `python.exe` a new Windows comes with, which is no
/// Python and only opens the Store. What the Store installs is an empty file
/// too, that says where the program is.
pub fn only_opens_the_store(path: &Path) -> bool {
    let is_empty = path.symlink_metadata().is_ok_and(|file| file.len() == 0);
    is_empty && leads_to(path).is_ok_and(|said| said.contains("AppInstallerPythonRedirector"))
}

/// All that a file standing in for another says, its zeros included.
fn leads_to(path: &Path) -> io::Result<String> {
    let file = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let mut said = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut long = 0;
    // SAFETY: the handle is open, and the size is the buffer's.
    let done = unsafe {
        DeviceIoControl(file.as_raw_handle(), FSCTL_GET_REPARSE_POINT, std::ptr::null(), 0, said.as_mut_ptr().cast(), said.len() as u32, &mut long, std::ptr::null_mut())
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    let letters: Vec<u16> = said[..long as usize].as_chunks().0.iter().map(|two| u16::from_le_bytes(*two)).collect();
    Ok(String::from_utf16_lossy(&letters))
}

/// Everything a program starts, and what that starts, for as long as it runs.
pub struct Job(OwnedHandle);

impl Job {
    /// Put a program that has just been started in one. What it managed to
    /// start before this is not: it has barely been loaded by then.
    pub fn holding(child: &Child, is_owned: bool) -> io::Result<Job> {
        // SAFETY: no attributes and no name; what comes back is checked, and ours.
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            Job(OwnedHandle::from_raw_handle(job))
        };
        if is_owned {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the structure this class is documented to take, and its size.
            let set = unsafe {
                SetInformationJobObject(
                    job.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: both handles are open for as long as they are borrowed here.
        match unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(job),
        }
    }

    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: the handle is open for as long as `self` is.
        match unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

/// Press Ctrl+C in the console `pid` runs in. Done from a process of its own:
/// it takes being in that console, and whoever is in it is interrupted too.
pub fn interrupt(pid: u32) -> io::Result<()> {
    let mut helper = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    helper.arg(INTERRUPT).arg(pid.to_string());
    #[cfg(test)]
    helper.args(["--ignored", "--exact", "workers::program::tests::windows::the_helper_that_interrupts"]).env(INTERRUPT, pid.to_string());
    let status = helper.creation_flags(DETACHED_PROCESS).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    match status.success() {
        true => Ok(()),
        false => Err(io::Error::other("nothing was interrupted")),
    }
}

/// What that process does. Whether it could.
pub fn interrupt_console_of(pid: u32) -> bool {
    // SAFETY: plain calls on this process's own console, which is the helper's.
    unsafe {
        FreeConsole();
        AttachConsole(pid) != 0 && SetConsoleCtrlHandler(None, 1) != 0 && GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0
    }
}
