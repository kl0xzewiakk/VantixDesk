//! Finding the other computer and talking to it.
//!
//! Every VantixDesk has a key pair, and its 10-digit address is a slow hash of the
//! public key. So an address can't be claimed by someone else: whatever a directory
//! answers, the key must hash back to the address that was typed.
//!
//! iroh connects the two directly where the networks allow it, and through a relay
//! that sees only encrypted data where they don't.
use crate::config::{hex, slow_hash, unhex};
use anyhow::{Context, Result, anyhow, bail};
use iroh::address_lookup::{N0_DNS_PKARR_RELAY_PROD, PkarrRelayClient};
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt, presets};
use iroh::{Endpoint, EndpointId, SecretKey};
use iroh_dns::endpoint_info::{EndpointInfo, UserData};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::time::Duration;

// "peerdesk" was the name before 0.4. Changing it here would change every address.
pub const ALPN: &[u8] = b"peerdesk/3";

pub fn address_of(id: &EndpointId) -> u64 {
    let h = slow_hash(id.as_bytes(), b"peerdesk-address-v1", 2);
    1_000_000_000 + u64::from_be_bytes(h[..8].try_into().unwrap()) % 9_000_000_000
}
pub fn format_address(a: u64) -> String {
    let s = a.to_string();
    if s.len() != 10 {
        return s;
    }
    format!("{} {} {}", &s[..3], &s[3..6], &s[6..])
}
pub fn parse_address(s: &str) -> Option<u64> {
    let d: String = s.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (d.len() == 10 && d.bytes().all(|b| b.is_ascii_digit()) && !d.starts_with('0')).then(|| d.parse().ok()).flatten()
}

pub async fn endpoint(key: SecretKey) -> Result<Endpoint> {
    let transport = QuicTransportConfig::builder()
        .keep_alive_interval(Duration::from_secs(3))
        .max_idle_timeout(Some(Duration::from_secs(30).try_into()?))
        .stream_receive_window(VarInt::from_u32(16 << 20))
        .receive_window(VarInt::from_u32(48 << 20))
        .send_window(48 << 20)
        .build();
    Endpoint::builder(presets::N0)
        .secret_key(key)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(transport)
        .bind()
        .await
        .map_err(|e| anyhow!("network start failed: {e:#}"))
}

fn directory(ep: &Endpoint) -> Result<PkarrRelayClient> {
    let dns = ep.dns_resolver().map_err(|e| anyhow!("{e:#}"))?.clone();
    Ok(PkarrRelayClient::new(N0_DNS_PKARR_RELAY_PROD.parse()?, ep.tls_config().clone(), dns))
}
/// Where the record for an address lives. Anyone can compute this, which is why
/// `find` checks what it gets.
fn slot(address: u64) -> SecretKey {
    SecretKey::from_bytes(&Sha256::digest(format!("peerdesk-slot-v1|{address}")).into())
}

/// Announces "this address is that key".
pub async fn announce(ep: &Endpoint, address: u64) -> Result<()> {
    let key = slot(address);
    let data: UserData = hex(ep.id().as_bytes()).parse().map_err(|e| anyhow!("{e:?}"))?;
    let packet = EndpointInfo::new(key.public())
        .with_user_data(Some(data))
        .to_pkarr_signed_packet(&key, 30)
        .map_err(|e| anyhow!("{e:#}"))?;
    directory(ep)?.publish(&packet).await.map_err(|e| anyhow!("{e:#}"))
}

pub async fn find(ep: &Endpoint, address: u64) -> Result<EndpointId> {
    let packet = directory(ep)?.resolve(slot(address).public()).await.map_err(|e| anyhow!("{e:#}"))?;
    let info = EndpointInfo::from_pkarr_signed_packet(&packet).map_err(|e| anyhow!("{e:#}"))?;
    let raw = info.user_data().and_then(|d| unhex(d.as_ref())).context("empty record")?;
    let id = EndpointId::from_bytes(&raw.try_into().map_err(|_| anyhow!("bad record"))?).map_err(|e| anyhow!("{e:#}"))?;
    let real = tokio::task::spawn_blocking(move || address_of(&id)).await?;
    if real != address {
        bail!("the directory returned a computer that does not own this address");
    }
    Ok(id)
}

/// The session window has its own network key, so it can run beside the main app.
/// This statement, signed with the computer's real key, ties the two together.
pub fn caller_statement(session: &EndpointId, host: &EndpointId) -> Vec<u8> {
    [b"peerdesk-caller-v1|".as_slice(), session.as_bytes(), host.as_bytes()].concat()
}

// ---------------------------------------------------------------- messages
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Perms {
    pub control: bool,
    pub clipboard: bool,
    pub files: bool,
    pub audio: bool,
}
impl Perms {
    /// What a visitor gets unless the person at this PC allows more: watching only.
    pub const WATCH: Perms = Perms { control: false, clipboard: true, files: true, audio: true };
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Quality {
    Sharp,
    Balanced,
    Slow,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Input {
    Move { x: f32, y: f32 },
    Button { b: u8, down: bool, x: f32, y: f32 },
    Wheel { dx: i32, dy: i32 },
    /// PC scan code; 0xE000 is added for extended keys.
    Key { scan: u16, down: bool },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToHost {
    Hello { name: String, identity: String, signature: String, resume: Option<String>, #[serde(default)] level: u32 },
    Password(String),
    Ack(u32),
    KeyFrame,
    Display(String),
    Quality(Quality),
    Audio(bool),
    Input(Input),
    Release,
    Chat(String),
    ClipDone(u64),
    Bye,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToViewer {
    Waiting { password: bool },
    WrongPassword { locked: bool },
    Accepted { name: String, resume: String, perms: Perms, displays: Vec<crate::capture::Display>, display: String },
    Displays { displays: Vec<crate::capture::Display>, display: String },
    Perms(Perms),
    Cursor { shape: Option<crate::capture::CursorShape>, rgba: String, visible: bool },
    /// The screen can't be shown at the moment, for example during a UAC prompt.
    Blocked(bool),
    /// An administrator window is in front, which ignores remote input. Only for level 1 and up.
    AdminWindow(bool),
    /// Once a second, independent of the picture. Only for level 2 and up.
    Alive,
    /// VantixDesk was restarted here and doesn't know the session any more: ask anew. Only for level 2 and up.
    Restarted,
    Chat(String),
    ClipDone(u64),
    Bye(String),
}

/// The network has to be answered even while a game or benchmark takes the whole processor.
pub fn quick_thread() {
    use windows::Win32::System::Threading::*;
    unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST); }
}

// First byte of every one-way stream.
pub const VIDEO: u8 = 1;
pub const AUDIO: u8 = 2;
pub const CLIP: u8 = 4;
pub const FILE: u8 = 5;

const MAX_MESSAGE: usize = 4 << 20;

pub async fn send_msg<T: Serialize>(s: &mut SendStream, m: &T) -> Result<()> {
    let raw = serde_json::to_vec(m)?;
    send_block(s, &raw).await
}
pub async fn send_block(s: &mut SendStream, raw: &[u8]) -> Result<()> {
    s.write_all(&(raw.len() as u32).to_be_bytes()).await?;
    s.write_all(raw).await?;
    Ok(())
}
pub async fn recv_block(r: &mut RecvStream, max: usize) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        bail!("message too long");
    }
    let mut raw = vec![0; len];
    r.read_exact(&mut raw).await?;
    Ok(raw)
}
pub async fn recv_msg<T: DeserializeOwned>(r: &mut RecvStream) -> Result<T> {
    Ok(serde_json::from_slice(&recv_block(r, MAX_MESSAGE).await?)?)
}

/// (goes through a relay, round trip in ms)
pub fn path_info(c: &Connection) -> (bool, u32) {
    let paths = c.paths();
    paths.iter().find(|p| p.is_selected()).map(|p| (p.is_relay(), p.rtt().as_millis() as u32)).unwrap_or((false, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        assert_eq!(parse_address("123 456 7890"), Some(1234567890));
        assert_eq!(parse_address("123-456-7890"), Some(1234567890));
        for bad in ["", "123", "0123456789", "12345678901", "12345678x0"] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
        assert_eq!(format_address(1234567890), "123 456 7890");
        let id = SecretKey::from_bytes(&[7; 32]).public();
        assert_eq!(address_of(&id), address_of(&id));
        assert_eq!(address_of(&id).to_string().len(), 10);
        assert_ne!(address_of(&id), address_of(&SecretKey::from_bytes(&[8; 32]).public()));
    }
    #[test]
    fn caller_signature_is_bound_to_both_ends() {
        let (me, a, b) = (SecretKey::from_bytes(&[1; 32]), SecretKey::from_bytes(&[2; 32]).public(), SecretKey::from_bytes(&[3; 32]).public());
        let sig = me.sign(&caller_statement(&a, &b));
        assert!(me.public().verify(&caller_statement(&a, &b), &sig).is_ok());
        assert!(me.public().verify(&caller_statement(&b, &a), &sig).is_err());
    }
}
