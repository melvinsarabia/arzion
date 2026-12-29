//! Exchange a local credential for a single-use browser sign-in.
use anyhow::{Result, ensure};

pub fn dashboard(agent: &ureq::Agent, origin: &str, authorization: &str) -> Result<()> {
    let ticket: String = agent
        .post(format!("{origin}/v1/ticket"))
        .header("Authorization", authorization)
        .send_empty()?
        .body_mut()
        .read_json()?;
    ensure!(
        ticket.len() == 64 && ticket.bytes().all(|v| v.is_ascii_hexdigit()),
        "Invalid sign-in response"
    );
    let address = format!("{origin}/#connect={ticket}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let target = address.encode_utf16().chain([0]).collect::<Vec<_>>();
        // Only pass validated browser URLs to the user's default handler.
        let status = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        ensure!(status as isize > 32, "Could not open browser");
    }
    #[cfg(not(windows))]
    {
        use std::process::Stdio;
        let status = arzion::workspace::command("xdg-open")
            .arg(address)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "Could not open browser");
    }
    Ok(())
}
