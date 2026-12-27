//! Settings in %APPDATA%\PeerDesk (the name before 0.4, kept so every PC keeps its address), and the small log file next to them.
use anyhow::{Result, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use iroh::SecretKey;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub secret: String,
    pub address: u64,
    pub name: String,
    pub allow_incoming: bool,
    pub password: Option<PasswordHash>,
    pub auto_update: bool,
    /// Someone who came in with the password may use mouse and keyboard, too.
    pub password_control: bool,
    /// Computers that may connect without someone accepting here.
    pub trusted: Vec<Trusted>,
}

/// Recognised by its key, which can't be faked, not by its name or address.
#[derive(Clone, Serialize, Deserialize)]
pub struct Trusted {
    pub identity: String,
    pub address: u64,
    pub name: String,
    pub perms: crate::net::Perms,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PasswordHash {
    salt: String,
    hash: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            secret: String::new(),
            address: 0,
            name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into()),
            allow_incoming: true,
            password: None,
            auto_update: true,
            password_control: false,
            trusted: vec![],
        }
    }
}

pub fn dir() -> PathBuf {
    if let Ok(p) = std::env::var("VANTIXDESK_PROFILE") {
        return p.into();
    }
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("PeerDesk")
}

pub fn downloads() -> PathBuf {
    if let Ok(p) = std::env::var("VANTIXDESK_PROFILE") {
        return PathBuf::from(p).join("downloads");
    }
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())).join("Downloads").join("VantixDesk")
}

/// Replaces a file in one step, so a crash can't leave half of it.
fn write_file(name: &str, data: &[u8]) -> Result<()> {
    let path = dir().join(name);
    std::fs::create_dir_all(dir())?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

impl Config {
    /// The key in here is this PC's address, so a new one is only made when there
    /// really is none: not when the file is busy, and not when only it is damaged.
    pub fn load() -> Self {
        let (path, backup) = (dir().join("config.json"), dir().join("config.bak"));
        for attempt in 0..20 {
            for p in [&path, &backup] {
                if let Some(c) = std::fs::read(p).ok().and_then(|r| serde_json::from_slice::<Config>(&r).ok()).filter(|c| c.key().is_some()) {
                    if p == &backup || !backup.exists() {
                        let _ = c.save();
                    }
                    return c;
                }
            }
            if !path.exists() && !backup.exists() {
                let key = SecretKey::generate();
                let c = Config { secret: hex(&key.to_bytes()), address: crate::net::address_of(&key.public()), ..Default::default() };
                if let Err(e) = c.save() {
                    log(&format!("settings can't be saved: {e:#}"));
                }
                return c;
            }
            log(&format!("settings can't be read, attempt {attempt}"));
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let _ = std::fs::rename(&path, dir().join("config.damaged"));
        let _ = std::fs::rename(&backup, dir().join("config.bak.damaged"));
        Self::load()
    }
    pub fn save(&self) -> Result<()> {
        let raw = serde_json::to_vec_pretty(self)?;
        write_file("config.json", &raw)?;
        write_file("config.bak", &raw)
    }
    pub fn key(&self) -> Option<SecretKey> {
        Some(SecretKey::from_bytes(&unhex(&self.secret)?.try_into().ok()?))
    }
    pub fn set_password(&mut self, pw: &str) -> Result<()> {
        if pw.chars().count() < 10 {
            bail!("Use at least 10 characters.");
        }
        let salt: [u8; 16] = rand::random();
        self.password = Some(PasswordHash { salt: hex(&salt), hash: hex(&slow_hash(pw.as_bytes(), &salt, 2)) });
        self.save()
    }
    pub fn check_password(&self, pw: &str) -> bool {
        let Some(p) = &self.password else { return false };
        let (Some(salt), Some(hash)) = (unhex(&p.salt), unhex(&p.hash)) else { return false };
        let got = slow_hash(pw.as_bytes(), &salt, 2);
        got.len() == hash.len() && got.iter().zip(&hash).fold(0, |a, (x, y)| a | (x ^ y)) == 0
    }
}

/// Argon2id with 64 MB of memory: slow to guess, also on graphics cards.
pub fn slow_hash(data: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let mut out = [0; 32];
    let params = Params::new(64 * 1024, rounds, 1, Some(32)).expect("fixed parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(data, salt, &mut out).expect("fixed sizes");
    out
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

// Kept in its own file, because every session window writes it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Recent {
    pub address: u64,
    pub name: String,
}
pub fn recents() -> Vec<Recent> {
    std::fs::read(dir().join("recent.json")).ok().and_then(|r| serde_json::from_slice(&r).ok()).unwrap_or_default()
}
pub fn set_recents(list: &[Recent]) {
    if let Ok(raw) = serde_json::to_vec(list) {
        let _ = write_file("recent.json", &raw);
    }
}
pub fn add_recent(address: u64, name: &str) {
    let mut list = recents();
    list.retain(|r| r.address != address);
    list.insert(0, Recent { address, name: name.into() });
    list.truncate(12);
    set_recents(&list);
}

static LOG: Mutex<()> = Mutex::new(());
pub fn log(s: &str) {
    let _guard = LOG.lock();
    #[cfg(feature = "testing")]
    eprintln!("{s}");
    let path = dir().join("log.txt");
    let _ = std::fs::create_dir_all(dir());
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = std::fs::rename(&path, dir().join("log.old.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{t} [{}] {s}", std::process::id());
    }
}
