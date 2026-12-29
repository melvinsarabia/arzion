//! A terminal attached only to a locally enabled agent. There is no shell endpoint.
use crate::{
    model::*,
    security::{clip, redact},
    worker::Journal,
    workspace::{Config, Space},
};
#[cfg(windows)]
use anyhow::Context;
use anyhow::{Result, ensure};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

struct Session {
    process: Box<dyn portable_pty::Child + Send + Sync>,
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}
impl Drop for Session {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            // Closing the last job handle also closes descendant processes.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
        }
        #[cfg(unix)]
        if self.process.try_wait().ok().flatten().is_none()
            && let Some(id) = self.process.process_id()
            && id > 1
        {
            // The PTY library gives its child a separate session and process group.
            unsafe {
                libc::kill(-(id as i32), libc::SIGKILL);
            }
        }
        if self.process.try_wait().ok().flatten().is_none() {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
    }
}
fn input(line: &str) -> Result<Vec<u8>> {
    let bytes = match line {
        ":up" => b"\x1b[A".to_vec(),
        ":down" => b"\x1b[B".to_vec(),
        ":left" => b"\x1b[D".to_vec(),
        ":right" => b"\x1b[C".to_vec(),
        ":enter" => vec![13],
        ":escape" => vec![27],
        ":tab" => vec![9],
        ":interrupt" => vec![3],
        ":backspace" => vec![127],
        text => {
            ensure!(
                !text.chars().any(char::is_control),
                "Enter one line of text"
            );
            format!("{text}\r").into_bytes()
        }
    };
    Ok(bytes)
}
// ConPTY waits for a cursor position report before it paints the first frame.
// The request can straddle two reads. Only answer this specific VT query.
#[derive(Default)]
struct CursorReport(usize);
impl CursorReport {
    fn advance(
        &mut self,
        parser: &mut vt100::Parser,
        writer: &mut dyn Write,
        bytes: &[u8],
    ) -> Result<()> {
        const QUERY: &[u8] = b"\x1b[6n";
        let mut from = 0;
        for (i, &b) in bytes.iter().enumerate() {
            self.0 = if b == QUERY[self.0] {
                self.0 + 1
            } else {
                usize::from(b == QUERY[0])
            };
            if self.0 == QUERY.len() {
                self.0 = 0;
                parser.process(&bytes[from..=i]);
                from = i + 1;
                let (row, col) = parser.screen().cursor_position();
                // Pass the full CSI sequence to ConPTY in one write. It reads input by packet.
                let report = format!("\x1b[{};{}R", row + 1, col + 1);
                writer.write_all(report.as_bytes())?;
                writer.flush()?;
            }
        }
        parser.process(&bytes[from..]);
        Ok(())
    }
}

fn ready(j: &mut Journal, ttl: u64) -> Result<()> {
    j.status.question = Some(Question {
        id: Id::new_v4(),
        text: "Send a line or special key to the agent".into(),
        approval: false,
        expires: now() + ttl,
    });
    j.phase(Phase::Waiting)
}
pub fn execute(c: &Config, offer: &Offer, space: &Space, j: &mut Journal) -> Result<Phase> {
    let r = &offer.request;
    ensure!(
        space.checkout.terminal && r.access == Access::Full,
        "Terminal not enabled"
    );
    let pair = native_pty_system().openpty(PtySize {
        rows: 26,
        cols: 96,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(c.program(r.provider));
    cmd.cwd(&space.record.folder);
    for (k, _) in std::env::vars_os() {
        if crate::security::private_setting(&k.to_string_lossy()) {
            cmd.env_remove(k);
        }
    }
    for (key, value) in &space.checkout.environment {
        cmd.env(key, value);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("PORT", space.port.to_string());
    match r.provider {
        Provider::Codex => cmd.args([
            "--no-alt-screen",
            "--sandbox",
            "workspace-write",
            "--ask-for-approval",
            "on-request",
        ]),
        Provider::Claude => cmd.args(["--permission-mode", "manual"]),
        Provider::OpenCode => anyhow::bail!("Unsupported terminal provider"),
    }
    if !r.model.is_empty() {
        cmd.arg("--model");
        cmd.arg(&r.model);
    }
    let mut session = Session {
        process: pair.slave.spawn_command(cmd)?,
        #[cfg(windows)]
        job: std::ptr::null_mut(),
    };
    #[cfg(windows)]
    {
        session.job = crate::process::contain(
            session
                .process
                .as_raw_handle()
                .context("Missing terminal handle")?,
        )?;
    }
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (tx, rx) = mpsc::sync_channel(32);
    thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(count) = reader.read(&mut buf) {
            if count == 0 || tx.send(buf[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut parser = vt100::Parser::new(26.try_into().unwrap(), 96.try_into().unwrap(), 0);
    let mut report = CursorReport::default();
    let start = Instant::now();
    let mut updated = Instant::now();
    let mut changed = false;
    j.log("Interactive agent connected. Terminal title is not sent as a prompt.");
    ready(j, c.timeout_sec)?;
    let result = (|| -> Result<Phase> {
        loop {
            let control = j.control()?;
            if control.cancel {
                return Ok(Phase::Cancelled);
            }
            ensure!(
                start.elapsed().as_secs() < c.timeout_sec,
                "Terminal session expired"
            );
            if let Some(exit) = session.process.try_wait()? {
                ensure!(exit.success(), "Terminal exited with an error");
                return Ok(Phase::Completed);
            }
            if let Some(value) = j.answer(&control)? {
                writer.write_all(&input(&value)?)?;
                writer.flush()?;
                ready(j, c.timeout_sec)?;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(bytes) => {
                    report.advance(&mut parser, &mut writer, &bytes)?;
                    changed = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    thread::sleep(Duration::from_millis(100))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            if changed && updated.elapsed() >= Duration::from_millis(250) {
                j.status.output = clip(&redact(&parser.screen().contents()), MAX_TEXT);
                j.save()?;
                updated = Instant::now();
                changed = false;
            }
        }
    })();
    j.status.output.clear();
    j.log("Terminal closed");
    result
}
