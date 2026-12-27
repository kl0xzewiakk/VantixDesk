//! "Start with Windows".
//!
//! For administrators this is a scheduled task that starts PeerDesk with administrator
//! rights and without a question. Opening PeerDesk by hand goes through the same task.
//! The program it starts is a copy in Program Files: the usual one lies in a folder where
//! any program of this user could replace it, and so would get administrator rights, too.
//!
//! For everybody else it is the current user's Run key.
use crate::admin;
use anyhow::{Context, Result, ensure};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, PCWSTR, w};

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("PeerDesk");

pub fn enabled() -> bool {
    run_key() || task_exists()
}

/// Asks Windows for administrator rights if they are needed and missing.
pub fn set(on: bool) -> Result<()> {
    if admin::is_admin() {
        return apply(on);
    }
    if admin::available() && (on || task_exists()) {
        return admin::elevated(if on { "--startup on" } else { "--startup off" });
    }
    set_run_key(on)
}

/// The part that needs administrator rights.
pub fn apply(on: bool) -> Result<()> {
    if on {
        install()?;
    } else if task_exists() {
        ensure!(schtasks(&["/delete", "/f", "/tn", &task_name()?]), "Windows did not remove the task.");
    }
    if run_key() { set_run_key(false)?; }
    Ok(())
}

/// Earlier versions, and starts without administrator rights, used the Run key.
pub fn upgrade() {
    if admin::is_admin() && run_key() && let Err(e) = apply(true) {
        crate::log(&format!("starting as administrator could not be set up: {e:#}"));
    }
}

/// Starts PeerDesk with administrator rights, if that was set up before.
pub fn run_task() -> bool {
    task_name().is_ok_and(|n| schtasks(&["/run", "/tn", &n]))
}

fn run_key() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}
fn set_run_key(on: bool) -> Result<()> {
    unsafe {
        if on {
            let v = HSTRING::from(format!("\"{}\" --hidden", std::env::current_exe()?.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, NAME, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() as u32 + 1) * 2).ok()?;
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME).ok()?;
        }
    }
    Ok(())
}

fn task_name() -> Result<String> {
    Ok(format!("PeerDesk {}", admin::user_sid()?))
}
fn task_exists() -> bool {
    task_name().is_ok_and(|n| schtasks(&["/query", "/tn", &n]))
}
fn schtasks(args: &[&str]) -> bool {
    // The full path: with administrator rights, never whatever happens to come first in PATH.
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let exe = PathBuf::from(String::from_utf16_lossy(&buf[..n])).join("schtasks.exe");
    Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().is_ok_and(|s| s.success())
}

fn program_files() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(PathBuf::from(s?).join("PeerDesk"))
    }
}

fn install() -> Result<()> {
    let dir = program_files()?;
    std::fs::create_dir_all(&dir)?;
    let (from, to) = (std::env::current_exe()?, dir.join("peerdesk.exe"));
    if !to.exists() || from.canonicalize()? != to.canonicalize()? {
        // A copy that is running can be renamed, but not overwritten.
        let old = dir.join("peerdesk.old.exe");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&to, &old);
        std::fs::copy(&from, &to).context("PeerDesk could not be copied to Program Files")?;
    }
    std::fs::write(dir.join("uninstall-admin.ps1"), include_str!("../uninstall-admin.ps1"))?;
    // Installers before 0.3.4 wrote an uninstaller that knows nothing about this.
    if let Some(p) = from.parent().map(|p| p.join("uninstall.ps1")) && let Ok(s) = std::fs::read_to_string(&p) && !s.contains("uninstall-admin") {
        let line = "$a = Join-Path $env:ProgramFiles 'PeerDesk\\uninstall-admin.ps1'\r\nif (Test-Path $a) { Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList \"-NoProfile -ExecutionPolicy Bypass -File `\"$a`\"\" }\r\n";
        let _ = std::fs::write(&p, format!("\u{feff}{line}{}", s.trim_start_matches('\u{feff}')));
    }
    register(&task_name()?, &to, &dir)
}

/// `dir` must be a place only administrators can write to.
fn register(name: &str, exe: &Path, dir: &Path) -> Result<()> {
    let file = dir.join("task.xml");
    let raw: Vec<u8> = std::iter::once(0xfeff).chain(xml(exe, &admin::user_sid()?).encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&file, raw)?;
    let ok = schtasks(&["/create", "/f", "/tn", name, "/xml", &file.to_string_lossy()]);
    let _ = std::fs::remove_file(&file);
    ensure!(ok, "Windows did not accept the task.");
    Ok(())
}

/// Without these settings Windows would stop PeerDesk after three days or on battery,
/// and give it little processor time.
fn xml(exe: &Path, sid: &str) -> String {
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts PeerDesk with administrator rights. Turn it off in the settings of PeerDesk.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--hidden</Arguments></Exec></Actions>
</Task>"#)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Runs in the release workflow, which has administrator rights.
    #[test]
    fn windows_accepts_the_task() {
        if !admin::is_admin() { return }
        let name = format!("PeerDesk test {}", std::process::id());
        register(&name, Path::new("C:\\Program Files\\A & B\\peerdesk.exe"), &std::env::temp_dir()).unwrap();
        assert!(schtasks(&["/query", "/tn", &name]));
        assert!(schtasks(&["/delete", "/f", "/tn", &name]));
        assert!(!schtasks(&["/query", "/tn", &name]));
    }
}
