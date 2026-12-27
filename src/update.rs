//! Automatic updates from this project's GitHub releases.
use anyhow::{Context, Result, bail};
use iroh::Endpoint;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// "owner/name", set by the release workflow. Copies built by hand don't update.
const REPO: Option<&str> = option_env!("VANTIXDESK_REPO");

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Unavailable,
    Idle,
    Checking,
    Current,
    Ready(String),
    Failed,
}

#[derive(Deserialize, Clone)]
pub struct Release {
    pub version: String,
    pub sha256: String,
}

fn base() -> Option<String> {
    #[cfg(feature = "testing")]
    if let Ok(u) = std::env::var("VANTIXDESK_UPDATE_URL") {
        return Some(u);
    }
    REPO.filter(|r| !r.is_empty()).map(|r| format!("https://github.com/{r}/releases/latest/download"))
}
pub fn available() -> bool {
    base().is_some()
}

fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Option<Vec<u32>> { v.split('.').map(|p| p.parse().ok()).collect() };
    matches!((parts(a), parts(b)), (Some(a), Some(b)) if a.len() == 3 && b.len() == 3 && a > b)
}

/// Downloads a newer version next to the running one, if there is one.
pub async fn fetch(ep: &Endpoint) -> Result<Option<Release>> {
    let base = base().context("updates are not set up")?;
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(ep.tls_config().clone())
        .user_agent("VantixDesk")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()?;
    let raw = http.get(format!("{base}/latest.json")).send().await?.error_for_status()?.bytes().await?;
    let r: Release = serde_json::from_slice(&raw)?;
    if !newer(&r.version, VERSION) {
        return Ok(None);
    }
    let new = std::env::current_exe()?.with_file_name("vantixdesk.new.exe");
    let file = http.get(format!("{base}/vantixdesk.exe")).send().await?.error_for_status()?.bytes().await?;
    if crate::config::hex(&Sha256::digest(&file)) != r.sha256.to_lowercase() {
        bail!("the download is damaged");
    }
    tokio::fs::write(&new, &file).await?;
    // It must at least start here and be what it says it is.
    let v = r.version.clone();
    let ok = tokio::task::spawn_blocking(move || std::process::Command::new(&new).args(["is-version", &v]).status().is_ok_and(|s| s.success())).await?;
    if !ok {
        bail!("the new version does not start on this PC");
    }
    Ok(Some(r))
}

/// Swaps the files and starts the new version. The caller then exits.
pub fn install(hidden: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    let (new, old) = (exe.with_file_name("vantixdesk.new.exe"), exe.with_file_name("vantixdesk.old.exe"));
    let _ = std::fs::remove_file(&old);
    swap(&exe, &new, &old)?;
    let mut c = std::process::Command::new(&exe);
    c.arg("--updated");
    if hidden { c.arg("--hidden"); }
    if let Err(e) = c.spawn() {
        let _ = std::fs::rename(&exe, &new);
        let _ = std::fs::rename(&old, &exe);
        return Err(e.into());
    }
    Ok(())
}
/// Windows lets a running program be renamed, just not overwritten.
fn swap(exe: &Path, new: &Path, old: &Path) -> Result<()> {
    std::fs::rename(exe, old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        std::fs::rename(old, exe)?;
        return Err(e.into());
    }
    Ok(())
}
pub fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        for f in ["vantixdesk.old.exe", "vantixdesk.new.exe", "peerdesk.old.exe", "peerdesk.new.exe"] {
            let _ = std::fs::remove_file(exe.with_file_name(f));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::newer;
    #[test]
    fn versions() {
        assert!(newer("0.3.1", "0.3.0") && newer("0.10.0", "0.9.9") && newer("1.0.0", "0.99.99"));
        assert!(!newer("0.3.0", "0.3.0") && !newer("0.2.9", "0.3.0") && !newer("x", "0.3.0") && !newer("1.0", "0.3.0"));
    }
}
