//! Small Windows entry point for the sign-in and Start menu shortcuts.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn run() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use arzion::{security::https_origin, workspace::command};
    use std::{
        env, fs,
        os::windows::process::CommandExt,
        path::Path,
        process::{Command, Stdio},
    };
    let current = env::current_exe()?;
    let bin = current.parent().context("Missing Arzion binary folder")?;
    let root = bin.parent().context("Missing Arzion data folder")?;
    let coordinator = root.join("coordinator");
    let worker = root.join("worker");
    let program = bin.join("arzion.exe");
    let cmd = |path: &Path| -> Command {
        let mut process = command(&program);
        process
            .current_dir(path)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        process
    };
    match env::args().nth(1).as_deref() {
        Some("--startup") => {
            let mut server = cmd(&coordinator);
            let file = coordinator.join("origin.txt");
            if file.try_exists()? {
                let origin = fs::read_to_string(file)?;
                ensure!(https_origin(origin.trim()), "Invalid HTTPS origin");
                server.env("ARZION_ORIGIN", origin.trim());
            }
            ensure!(
                coordinator.join("devices.json").is_file() && worker.join("worker.key").is_file(),
                "Missing device files"
            );
            // Database and worker locks also cover overlapping sign-ins.
            let _server = server.arg("serve").spawn()?;
            let _worker = cmd(&worker).args(["worker", "desktop"]).spawn()?;
        }
        None => {
            let status = cmd(&coordinator).arg("open").status()?;
            ensure!(status.success(), "Unable to open the local dashboard");
        }
        _ => anyhow::bail!("Invalid launcher argument"),
    }
    Ok(())
}

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let message =
            format!("{error}. Check that Arzion is running and the device is connected.\0")
                .encode_utf16()
                .collect::<Vec<_>>();
        let title = "Arzion\0".encode_utf16().collect::<Vec<_>>();
        // Both strings live through the call and have a trailing NUL.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_ICONERROR | MB_OK,
            );
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Use arzion open on this platform.");
}
