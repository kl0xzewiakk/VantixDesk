//! "Start with Windows", through the current user's Run key.
use anyhow::Result;
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR, w};

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("PeerDesk");

pub fn enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}
pub fn set(on: bool) -> Result<()> {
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
