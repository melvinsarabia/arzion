use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::*;

pub struct Process {
    pub child: Child,
    pub input: Option<ChildStdin>,
    pub messages: Receiver<Value>,
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}
#[cfg(windows)]
pub(crate) fn contain(
    handle: std::os::windows::io::RawHandle,
) -> Result<windows_sys::Win32::Foundation::HANDLE> {
    use std::mem;
    use windows_sys::Win32::Foundation::CloseHandle;
    // Arzion owns the job until Drop. Closing it terminates the assigned provider tree.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job, handle) == 0
        {
            let err = std::io::Error::last_os_error();
            CloseHandle(job);
            return Err(err.into());
        }
        Ok(job)
    }
}
impl Process {
    pub fn spawn(mut cmd: Command) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not start provider")?;
        #[cfg(windows)]
        let job = match contain(std::os::windows::io::AsRawHandle::as_raw_handle(&child)) {
            Ok(handle) => handle,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err.context("Failed to create process group"));
            }
        };
        let input = child.stdin.take();
        let out = child.stdout.take().unwrap();
        let (send, messages) = mpsc::sync_channel(128);
        thread::spawn(move || {
            let mut reader = BufReader::new(out);
            let mut record = vec![];
            loop {
                use std::io::Read;
                record.clear();
                let Ok(n) = reader
                    .by_ref()
                    .take(4_194_305)
                    .read_until(b'\n', &mut record)
                else {
                    break;
                };
                if n == 0 {
                    break;
                }
                if n > 4_194_304 {
                    let _ = send.send(serde_json::json!({"type":"arzion_limit"}));
                    break;
                }
                if let Ok(value) = serde_json::from_slice(&record)
                    && send.send(value).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            messages,
            #[cfg(windows)]
            job,
        })
    }
    pub fn write(&mut self, value: &Value) -> Result<()> {
        let input = self.input.as_mut().context("Input closed")?;
        serde_json::to_writer(&mut *input, value)?;
        input.write_all(b"\n")?;
        input.flush()?;
        Ok(())
    }
    #[cfg(unix)]
    fn signal(&self, sig: i32) -> Result<()> {
        let group = i32::try_from(self.child.id())?;
        ensure!(group > 1, "Invalid provider process group");
        // A new process group was created by CommandExt::process_group(0).
        if unsafe { libc::kill(-group, sig) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e.into());
            }
        }
        Ok(())
    }
    pub fn pause(&self, paused: bool) -> Result<()> {
        #[cfg(unix)]
        {
            self.signal(if paused { libc::SIGSTOP } else { libc::SIGCONT })?;
        }
        #[cfg(windows)]
        ensure!(!paused, "Pause unsupported");
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        self.input.take();
        #[cfg(unix)]
        self.signal(libc::SIGKILL)?;
        #[cfg(windows)]
        {
            // The job contains only the process tree spawned for this attempt.
            if unsafe { TerminateJobObject(self.job, 1) } == 0 && self.child.try_wait()?.is_none() {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        self.child.wait()?;
        Ok(())
    }
    pub fn finish(&mut self) -> Result<bool> {
        self.input.take();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status.success());
            }
            if Instant::now() >= until {
                self.stop()?;
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job);
        }
    }
}
