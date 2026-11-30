use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use windows::Win32::Foundation::{
    DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetCurrentProcess, GetProcessId, OpenProcessToken,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

pub(super) const READY_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const READY: u8 = b'R';
pub(super) const START: u8 = b'S';

pub(super) fn ensure_unelevated() -> Result<()> {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: Windows returns an owned token handle and writes to the supplied elevation buffer.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )?;
    }
    ensure!(
        elevation.TokenIsElevated == 0,
        "Run the app without elevation to install updates"
    );
    Ok(())
}

pub(super) fn command(exe: &Path, dir: &Path, isolated: bool) -> Command {
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir)
        .creation_flags((DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP).0);
    if isolated {
        cmd.arg("--no-os-integration");
    }
    cmd
}

pub(super) fn duplicate_parent(child: &Child) -> Result<usize> {
    let mut handle = HANDLE::default();
    // SAFETY: the child handle is live, and Windows writes a process handle into the child handle table.
    unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            current,
            HANDLE(child.as_raw_handle()),
            &mut handle,
            (PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION).0,
            false,
            DUPLICATE_HANDLE_OPTIONS(0),
        )?;
    }
    Ok(handle.0 as usize)
}

pub(super) struct Parent(OwnedHandle);

impl Parent {
    pub(super) fn from_request(raw: usize, exe: &Path) -> Result<Self> {
        ensure!(
            raw > 0 && raw <= u32::MAX as usize,
            "Invalid update parent handle"
        );
        let handle = HANDLE(raw as _);
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        // SAFETY: these calls validate the handle and write only into the provided UTF-16 buffer.
        unsafe {
            let pid = GetProcessId(handle);
            ensure!(
                pid != 0 && pid != std::process::id(),
                "Invalid update parent process"
            );
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )?;
        }
        // SAFETY: the parent duplicated this non-pseudo handle into this process and transferred ownership.
        let parent = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        let image = PathBuf::from(OsString::from_wide(&path[..len as usize]));
        ensure!(
            std::fs::canonicalize(image)? == std::fs::canonicalize(exe)?,
            "The update parent is not the installed app"
        );
        Ok(parent)
    }

    pub(super) fn wait(self) -> Result<()> {
        // SAFETY: the live process handle has SYNCHRONIZE access.
        match unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 30_000) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => bail!("The running app did not exit in time"),
            _ => Err(std::io::Error::last_os_error()).context("Could not wait for the running app"),
        }
    }
}

pub(super) fn send_ready() -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(&[READY])?;
    out.flush()
}

fn receive_byte(mut input: impl Read, byte: u8) -> Result<()> {
    let mut actual = [0];
    input.read_exact(&mut actual)?;
    ensure!(actual == [byte], "Unexpected updater response");
    Ok(())
}

pub(super) fn receive_start() -> Result<()> {
    receive_byte(std::io::stdin().lock(), START)
}

pub(super) fn wait_ready(child: &mut Child, timeout: Duration) -> Result<()> {
    let out = child
        .stdout
        .take()
        .context("Missing updater readiness pipe")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let _ = tx.send(receive_byte(out, READY));
    })?;
    rx.recv_timeout(timeout)
        .context("The process did not signal readiness in time")?
        .context("The process closed its readiness pipe before it was ready")?;
    ensure!(
        child.try_wait()?.is_none(),
        "The process exited before it was ready"
    );
    Ok(())
}

pub(super) fn stop(child: &mut Child) -> Result<()> {
    if child.try_wait()?.is_none()
        && let Err(err) = child.kill()
    {
        if child.try_wait()?.is_none() {
            return Err(err).context("Could not stop the starting process");
        }
    }
    child
        .wait()
        .context("Could not confirm the starting process exited")?;
    Ok(())
}

pub(super) struct StartupJob(OwnedHandle);

impl StartupJob {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: default security and null name create a private, non-inheritable job handle.
        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }?;
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        job.set_kill_on_close(true)?;
        Ok(job)
    }

    fn set_kill_on_close(&self, enabled: bool) -> Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if enabled {
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        // SAFETY: the handle and the correctly sized limits structure live for this call.
        unsafe {
            SetInformationJobObject(
                HANDLE(self.0.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
        }
        Ok(())
    }

    pub(super) fn spawn(&self, cmd: &mut Command) -> Result<Child> {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let start = (|| -> Result<()> {
            // SAFETY: the live job and child handles are valid for this call. The child waits on stdin.
            unsafe {
                AssignProcessToJobObject(
                    HANDLE(self.0.as_raw_handle()),
                    HANDLE(child.as_raw_handle()),
                )
            }?;
            child
                .stdin
                .take()
                .context("Missing startup pipe")?
                .write_all(&[START])?;
            Ok(())
        })();
        if let Err(err) = start {
            stop(&mut child)
                .with_context(|| format!("Could not stop the updated app after {err:#}"))?;
            return Err(err);
        }
        Ok(child)
    }

    pub(super) fn release(self) -> Result<()> {
        self.set_kill_on_close(false)
    }
}
