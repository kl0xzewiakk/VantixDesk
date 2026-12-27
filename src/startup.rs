//! Two settings that don't depend on each other: running as administrator without a
//! question each time, and starting with Windows.
//!
//! The first is a scheduled task, which VantixDesk goes through when it is opened. The
//! program it starts is a copy in Program Files: the usual one lies in a folder where any
//! program of this user could replace it, and so would get administrator rights, too.
//! To start with Windows, that task runs at sign-in as well, or without it the current
//! user's Run key is used.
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
const NAME: PCWSTR = w!("VantixDesk");
/// The name before 0.4.
const OLD_NAME: PCWSTR = w!("PeerDesk");

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct State {
    /// Runs as administrator without a question.
    pub admin: bool,
    /// Starts with Windows.
    pub start: bool,
}

pub fn state() -> State {
    let task = task_name("VantixDesk").ok().and_then(|n| task_xml(&n));
    State { admin: task.is_some(), start: run_key(NAME) || run_key(OLD_NAME) || task.is_some_and(|t| t.contains("<LogonTrigger>")) }
}

/// Asks Windows for administrator rights if they are needed and missing.
pub fn set(new: State) -> Result<()> {
    if admin::is_admin() {
        return apply(new);
    }
    if new.admin || state().admin {
        ensure!(admin::available(), "This needs a Windows account with administrator rights.");
        return admin::elevated(&format!("--startup {}{}", new.admin as u8, new.start as u8));
    }
    set_run_key(new.start)
}

/// The part that needs administrator rights.
pub fn apply(new: State) -> Result<()> {
    if new.admin {
        install(new.start)?;
        return set_run_key(false);
    }
    let name = task_name("VantixDesk")?;
    if task_xml(&name).is_some() {
        ensure!(schtasks(&["/delete", "/f", "/tn", &name]).is_some(), "Windows did not remove the task.");
    }
    set_run_key(new.start)
}

/// Brings what versions before 0.4 set up under the new name.
pub fn upgrade() {
    if let Err(e) = rename_install() {
        crate::log(&format!("the new name could not be set everywhere: {e:#}"));
    }
    if !admin::is_admin() { return }
    let Ok(old) = task_name("PeerDesk") else { return };
    if task_xml(&old).is_some() {
        // That one also started with Windows, without a way to have only the other half.
        match apply(State { admin: true, start: false }) {
            Ok(()) => { schtasks(&["/delete", "/f", "/tn", &old]); }
            Err(e) => { crate::log(&format!("the task could not be renamed: {e:#}")); return }
        }
    }
    // Whatever is still running stays until next time.
    if let Ok(dir) = program_files().map(|d| d.with_file_name("PeerDesk")) && dir.exists() {
        for f in ["peerdesk.exe", "peerdesk.old.exe", "peerdesk.new.exe", "vantixdesk.old.exe", "uninstall-admin.ps1"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        let _ = std::fs::remove_dir(&dir); // only if empty
    }
}

/// Copies installed before 0.4 stay in their folder, but show the new name.
fn rename_install() -> Result<()> {
    let Some(dir) = programs().map(|p| p.join("PeerDesk")).filter(|d| d.join("peerdesk.exe").exists()) else { return Ok(()) };
    if let Ok(p) = std::env::var("APPDATA").map(|p| PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs\\PeerDesk.lnk")) && p.exists() {
        std::fs::rename(&p, p.with_file_name("VantixDesk.lnk"))?;
    }
    let script = dir.join("uninstall.ps1");
    if let Ok(s) = std::fs::read_to_string(&script) {
        let new = s.replace("PeerDesk.lnk", "VantixDesk.lnk").replace("PeerDesk\\uninstall-admin.ps1", "VantixDesk\\uninstall-admin.ps1");
        if new != s { std::fs::write(&script, new)?; }
        let v = HSTRING::from("VantixDesk");
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\PeerDesk"), w!("DisplayName"), REG_SZ.0, Some(v.as_ptr().cast()), (v.len() as u32 + 1) * 2).ok()?; }
    }
    // The Start menu opens this one, and an old version would not find the new task.
    let (me, there) = (std::env::current_exe()?, dir.join("peerdesk.exe"));
    if me.canonicalize()? != there.canonicalize()? && std::fs::read(&me)? != std::fs::read(&there)? {
        let old = dir.join("peerdesk.old.exe");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&there, &old)?;
        if let Err(e) = std::fs::copy(&me, &there) {
            let _ = std::fs::rename(&old, &there);
            return Err(e.into());
        }
    }
    Ok(())
}

/// Starts VantixDesk with administrator rights, if that was set up before.
pub fn run_task() -> bool {
    task_name("VantixDesk").is_ok_and(|n| schtasks(&["/run", "/tn", &n]).is_some())
}

fn run_key(name: PCWSTR) -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_SZ, None, None, None).is_ok() }
}
fn set_run_key(on: bool) -> Result<()> {
    unsafe {
        for name in [NAME, OLD_NAME] {
            if run_key(name) { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, name).ok()?; }
        }
        if on {
            let v = HSTRING::from(format!("\"{}\" --hidden", user_copy()?.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, NAME, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() as u32 + 1) * 2).ok()?;
        }
    }
    Ok(())
}
fn programs() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA").ok().map(|p| PathBuf::from(p).join("Programs"))
}
/// Without administrator rights, the copy in Program Files could not update itself.
fn user_copy() -> Result<PathBuf> {
    let found = programs().into_iter().flat_map(|p| [p.join("VantixDesk\\vantixdesk.exe"), p.join("PeerDesk\\peerdesk.exe")]).find(|p| p.exists());
    Ok(match found { Some(p) => p, None => std::env::current_exe()? })
}

fn task_name(app: &str) -> Result<String> {
    Ok(format!("{app} {}", admin::user_sid()?))
}
fn task_xml(name: &str) -> Option<String> {
    // Windows writes it with one or two bytes per character, depending on where it goes.
    schtasks(&["/query", "/xml", "/tn", name]).map(|raw| raw.into_iter().filter(|b| *b != 0).map(char::from).collect())
}
/// What it printed, if it worked.
fn schtasks(args: &[&str]) -> Option<Vec<u8>> {
    // The full path: with administrator rights, never whatever happens to come first in PATH.
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let exe = PathBuf::from(String::from_utf16_lossy(&buf[..n])).join("schtasks.exe");
    let o = Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then_some(o.stdout)
}

fn program_files() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(PathBuf::from(s?).join("VantixDesk"))
    }
}

fn install(start: bool) -> Result<()> {
    let dir = program_files()?;
    std::fs::create_dir_all(&dir)?;
    let (from, to) = (std::env::current_exe()?, dir.join("vantixdesk.exe"));
    if !to.exists() || from.canonicalize()? != to.canonicalize()? {
        // A copy that is running can be renamed, but not overwritten.
        let old = dir.join("vantixdesk.old.exe");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&to, &old);
        std::fs::copy(&from, &to).context("VantixDesk could not be copied to Program Files")?;
    }
    std::fs::write(dir.join("uninstall-admin.ps1"), include_str!("../uninstall-admin.ps1"))?;
    // Installers before 0.3.4 wrote an uninstaller that knows nothing about this.
    if let Some(p) = programs().map(|p| p.join("PeerDesk\\uninstall.ps1")) && let Ok(s) = std::fs::read_to_string(&p) && !s.contains("uninstall-admin") {
        let line = "$a = Join-Path $env:ProgramFiles 'VantixDesk\\uninstall-admin.ps1'\r\nif (Test-Path $a) { Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList \"-NoProfile -ExecutionPolicy Bypass -File `\"$a`\"\" }\r\n";
        let _ = std::fs::write(&p, format!("\u{feff}{line}{}", s.trim_start_matches('\u{feff}')));
    }
    register(&task_name("VantixDesk")?, &to, &dir, start)
}

/// `dir` must be a place only administrators can write to.
fn register(name: &str, exe: &Path, dir: &Path, start: bool) -> Result<()> {
    let file = dir.join("task.xml");
    let raw: Vec<u8> = std::iter::once(0xfeff).chain(xml(exe, &admin::user_sid()?, start).encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&file, raw)?;
    let ok = schtasks(&["/create", "/f", "/tn", name, "/xml", &file.to_string_lossy()]).is_some();
    let _ = std::fs::remove_file(&file);
    ensure!(ok, "Windows did not accept the task.");
    Ok(())
}

/// Without these settings Windows would stop VantixDesk after three days or on battery,
/// and give it little processor time.
fn xml(exe: &Path, sid: &str, start: bool) -> String {
    let trigger = if start { format!("<LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger>") } else { String::new() };
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts VantixDesk with administrator rights. Turn it off in the settings of VantixDesk.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers>{trigger}</Triggers>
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
        let name = format!("VantixDesk test {}", std::process::id());
        for start in [true, false] {
            register(&name, Path::new("C:\\Program Files\\A & B\\vantixdesk.exe"), &std::env::temp_dir(), start).unwrap();
            assert_eq!(task_xml(&name).unwrap().contains("<LogonTrigger>"), start);
        }
        assert!(schtasks(&["/delete", "/f", "/tn", &name]).is_some());
        assert!(task_xml(&name).is_none());
        println!("checked with administrator rights");
    }
}
