//! Windows keeps normal programs from clicking or typing into windows that run as
//! administrator, Task Manager for example. This notices when that happens, and can
//! restart VantixDesk as administrator, which the person at this PC has to confirm.
use anyhow::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

unsafe fn level(process: HANDLE) -> windows::core::Result<u32> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 16]; // aligned for the structure inside
        let mut len = 0;
        let r = GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut len);
        let _ = CloseHandle(token);
        r?;
        let sid = (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        let last = *GetSidSubAuthorityCount(sid) as u32 - 1;
        Ok(*GetSidSubAuthority(sid, last))
    }
}

/// Is that program out of reach for this one?
fn above_us(pid: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let theirs = level(p);
        let _ = CloseHandle(p);
        match (theirs, level(GetCurrentProcess())) {
            (Ok(t), Ok(o)) => t > o,
            (Err(e), Ok(_)) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
            _ => false,
        }
    }
}

/// Does the window in front refuse our mouse and keyboard?
pub fn blocks_input() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)); }
    pid != 0 && above_us(pid)
}

pub fn is_admin() -> bool {
    unsafe { level(GetCurrentProcess()).is_ok_and(|l| l >= 0x3000) }
}

/// Only for people who are administrators themselves. For others Windows would switch to
/// another account, where VantixDesk has other settings and another address.
pub fn available() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() { return false }
        let mut kind = TOKEN_ELEVATION_TYPE::default();
        let mut len = 0;
        let r = GetTokenInformation(token, TokenElevationType, Some((&mut kind as *mut TOKEN_ELEVATION_TYPE).cast()), size_of_val(&kind) as u32, &mut len);
        let _ = CloseHandle(token);
        r.is_ok() && kind == TokenElevationTypeLimited
    }
}

/// Lets a normal copy see the locks of one that runs as administrator, to bring it to the front.
pub fn shared<R>(f: impl FnOnce(Option<*const SECURITY_ATTRIBUTES>) -> R) -> R {
    use windows::Win32::Security::Authorization::*;
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:(A;;GA;;;IU)(A;;GA;;;SY)S:(ML;;NW;;;ME)"), SDDL_REVISION_1, &mut sd, None) }.is_ok();
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    f(ok.then_some(&sa as *const _)) // the few bytes of `sd` stay for the life of the program
}

/// Identifies the Windows user.
pub fn user_sid() -> Result<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut buf = [0u64; 32]; // aligned for the structure inside
        let mut len = 0;
        let r = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut len);
        let _ = CloseHandle(token);
        r?;
        let mut text = windows::core::PWSTR::null();
        ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text)?;
        let s = text.to_string();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(s?)
    }
}

/// Windows asks for confirmation. On a yes, the new copy takes over once this one has ended.
pub fn restart() -> Result<()> {
    elevated("--updated")
}
/// Starts another copy as administrator. Windows asks for confirmation.
pub fn elevated(args: &str) -> Result<()> {
    let exe = HSTRING::from(std::env::current_exe()?.as_os_str());
    let r = unsafe { ShellExecuteW(None, w!("runas"), &exe, &HSTRING::from(args), None, SW_SHOWNORMAL) };
    anyhow::ensure!(r.0 as isize > 32, "Windows did not allow it.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn knows_who_is_out_of_reach() {
        assert!(!above_us(std::process::id()));
        // To check a real one: set VANTIXDESK_ADMIN_PID to a program running as administrator.
        if let Some(pid) = std::env::var("VANTIXDESK_ADMIN_PID").ok().and_then(|p| p.parse().ok()) {
            assert!(above_us(pid));
        }
    }
}