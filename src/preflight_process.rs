use anyhow::{Result, bail};
use std::{
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn run_check(command: &mut Command, timeout: Duration) -> Result<ExitStatus> {
    #[cfg(windows)]
    if let Some(status) = direct::check(command, timeout)? {
        return Ok(status);
    }
    let (mut child, group) = start(command)?;
    let result = wait(&mut child, timeout);
    // A checker owns its child processes only for the duration of the check.
    drop(group);
    if let Some(status) = result? {
        return Ok(status);
    }
    let _ = wait(&mut child, Duration::from_secs(1));
    bail!("check timed out after {} seconds", timeout.as_secs())
}

fn wait(child: &mut Child, timeout: Duration) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn start(command: &mut Command) -> Result<(Child, Group)> {
    use std::os::unix::process::CommandExt;
    let child = command.process_group(0).stdin(Stdio::null()).spawn()?;
    let group = Group(i32::try_from(child.id())?);
    Ok((child, group))
}

#[cfg(unix)]
struct Group(i32);

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // The child was created as the leader of its own process group.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[cfg(windows)]
fn start(command: &mut Command) -> Result<(Child, windows::Job)> {
    use anyhow::Context;
    use std::{env, io::Write, os::windows::io::AsRawHandle};
    let job = windows::Job::new()?;
    // The worker does not start any configured program until it is inside the job.
    let mut worker = Command::new(env::current_exe()?);
    worker
        .args(["dependencies", "check-worker", "--"])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::piped());
    if let Some(path) = command.get_current_dir() {
        worker.current_dir(path);
    }
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => {
                worker.env(key, value);
            }
            None => {
                worker.env_remove(key);
            }
        }
    }
    let mut child = worker.spawn()?;
    if let Err(error) = job.assign(child.as_raw_handle()) {
        let _ = child.kill();
        let _ = wait(&mut child, Duration::from_secs(1));
        return Err(error).context("attach the compatibility process tree before starting it");
    }
    child
        .stdin
        .take()
        .context("missing compatibility worker pipe")?
        .write_all(b"G")?;
    Ok((child, job))
}

#[cfg(windows)]
pub fn worker(command: &[std::ffi::OsString]) -> Result<()> {
    use anyhow::{Context, ensure};
    use std::io::{self, Read};
    let (program, args) = command
        .split_first()
        .context("missing compatibility executable")?;
    let mut ready = [0];
    io::stdin().read_exact(&mut ready)?;
    ensure!(ready == *b"G", "invalid compatibility worker handshake");
    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .status()?;
    ensure!(
        status.success(),
        "compatibility executable exited with {status}"
    );
    Ok(())
}

#[cfg(windows)]
mod direct;

#[cfg(windows)]
mod windows {
    use std::{io, os::windows::io::RawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
    };

    pub(super) struct Job(HANDLE);

    impl Job {
        pub(super) fn new() -> io::Result<Self> {
            // Null arguments create an unnamed, non-inheritable job handle.
            let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let result = Self(job);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(result)
        }

        pub(super) fn assign(&self, process: RawHandle) -> io::Result<()> {
            if unsafe { AssignProcessToJobObject(self.0, process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn handle(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
}
