//! The clipboard: text, formatted text, pictures and files.
use crate::net::{CLIP, recv_block, send_block};
use anyhow::{Context, Result, bail};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use iroh::endpoint::{Connection, RecvStream};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::w;

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;
const MAX_DATA: usize = 160 << 20; // an uncompressed 8K picture
pub const MAX_FILES: u64 = 500 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Text { text: String, html: Vec<u8> },
    /// A device-independent bitmap, as Windows stores it.
    Image(Vec<u8>),
    Files(Vec<PathBuf>),
}

/// The change number of the clipboard contents that both sides already have.
static SYNCED: AtomicU32 = AtomicU32::new(0);

pub fn sequence() -> u32 {
    #[cfg(feature = "testing")]
    if fake::on() {
        return fake::sequence();
    }
    unsafe { GetClipboardSequenceNumber() }
}
pub fn mark_synced() {
    SYNCED.store(sequence(), Ordering::SeqCst);
}
/// What was copied since the last call, if anything.
pub fn take_new() -> Option<Clip> {
    let now = sequence();
    if SYNCED.load(Ordering::SeqCst) == now {
        return None;
    }
    // If another program holds the clipboard open, the next call tries again.
    let clip = read().ok()?;
    SYNCED.store(now, Ordering::SeqCst);
    clip
}

struct Open;
impl Open {
    fn new() -> Result<Self> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        bail!("another program is using the clipboard")
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe { let _ = CloseClipboard(); }
    }
}

unsafe fn get(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(format).ok()?;
        let g = HGLOBAL(h.0);
        let size = GlobalSize(g);
        let p = GlobalLock(g);
        if p.is_null() || size == 0 || size > MAX_DATA {
            return None;
        }
        let v = std::slice::from_raw_parts(p as *const u8, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}
unsafe fn put(format: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
        let p = GlobalLock(g);
        if p.is_null() {
            bail!("out of memory");
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
        let _ = GlobalUnlock(g);
        SetClipboardData(format, Some(HANDLE(g.0)))?; // Windows owns the memory now
        Ok(())
    }
}

pub fn read() -> Result<Option<Clip>> {
    #[cfg(feature = "testing")]
    if fake::on() {
        return Ok(fake::read());
    }
    unsafe {
        let _open = Open::new()?;
        if let Ok(h) = GetClipboardData(CF_HDROP) {
            let drop = HDROP(h.0);
            let n = DragQueryFileW(drop, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..n {
                let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let len = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                files.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            return Ok(Some(Clip::Files(files)));
        }
        if let Some(raw) = get(CF_UNICODETEXT) {
            let wide: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            if !wide.is_empty() {
                let html = get(RegisterClipboardFormatW(w!("HTML Format"))).unwrap_or_default();
                return Ok(Some(Clip::Text { text: String::from_utf16_lossy(&wide), html }));
            }
        }
        Ok(get(CF_DIB).map(Clip::Image))
    }
}

pub fn write(c: &Clip) -> Result<()> {
    write_unmarked(c)?;
    mark_synced();
    Ok(())
}
pub fn write_unmarked(c: &Clip) -> Result<()> {
    #[cfg(feature = "testing")]
    if fake::on() {
        fake::write(c.clone());
        return Ok(());
    }
    unsafe {
        let _open = Open::new()?;
        EmptyClipboard()?;
        match c {
            Clip::Text { text, html } => {
                let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                put(CF_UNICODETEXT, &wide)?;
                if !html.is_empty() {
                    put(RegisterClipboardFormatW(w!("HTML Format")), html)?;
                }
            }
            Clip::Image(dib) => put(CF_DIB, dib)?,
            Clip::Files(files) => {
                let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
                let mut raw = std::slice::from_raw_parts(&head as *const _ as *const u8, size_of::<DROPFILES>()).to_vec();
                for f in files {
                    raw.extend(f.to_string_lossy().encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
                }
                raw.extend([0, 0]);
                put(CF_HDROP, &raw)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- over the network
#[derive(Serialize, Deserialize)]
struct Header {
    id: u64,
    kind: Kind,
}
#[derive(Serialize, Deserialize)]
enum Kind {
    Text { text: u64, html: u64 },
    Image { size: u64 },
    Files(Vec<(String, u64)>),
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Sends the contents. Returns a number that the other side confirms with ClipDone.
pub async fn send(conn: &Connection, clip: Clip, files_allowed: bool) -> Result<Option<u64>> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (kind, body, files) = match clip {
        Clip::Text { text, html } => {
            let kind = Kind::Text { text: text.len() as u64, html: html.len() as u64 };
            (kind, [text.into_bytes(), html].concat(), vec![])
        }
        Clip::Image(d) => (Kind::Image { size: d.len() as u64 }, d, vec![]),
        Clip::Files(f) => {
            // Folders and very large files are left out: use "Send file" for those.
            let list: Vec<(PathBuf, u64)> = f.into_iter().filter_map(|p| {
                let m = std::fs::metadata(&p).ok()?;
                m.is_file().then(|| (p, m.len()))
            }).collect();
            if !files_allowed || list.is_empty() || list.iter().map(|f| f.1).sum::<u64>() > MAX_FILES {
                return Ok(None);
            }
            let names = list.iter().map(|(p, n)| (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), *n)).collect();
            (Kind::Files(names), vec![], list)
        }
    };
    if body.len() > MAX_DATA {
        return Ok(None);
    }
    let mut s = conn.open_uni().await?;
    let _ = s.set_priority(-1); // never in the way of picture and input
    s.write_all(&[CLIP]).await?;
    send_block(&mut s, &serde_json::to_vec(&Header { id, kind })?).await?;
    if files.is_empty() {
        let packed = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
            z.write_all(&body)?;
            Ok(z.finish()?)
        }).await??;
        s.write_all(&packed).await?;
    }
    for (path, size) in files {
        let mut f = tokio::fs::File::open(&path).await?.take(size);
        let mut buf = vec![0; 256 * 1024];
        let mut left = size;
        while left > 0 {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                bail!("a copied file changed while it was sent");
            }
            s.write_all(&buf[..n]).await?;
            left -= n as u64;
        }
    }
    s.finish()?;
    Ok(Some(id))
}

/// Receives contents and puts them on the clipboard. Returns the number to confirm.
pub async fn receive(r: &mut RecvStream, files_allowed: bool) -> Result<u64> {
    let h: Header = serde_json::from_slice(&recv_block(r, 1 << 20).await?)?;
    let clip = match h.kind {
        Kind::Text { text, html } => {
            let size = usize::try_from(text + html).ok().filter(|n| *n <= MAX_DATA).context("too large")?;
            let mut d = unpack(r, size).await?;
            let html = d.split_off(text as usize);
            Clip::Text { text: String::from_utf8(d)?, html }
        }
        Kind::Image { size } => {
            let size = usize::try_from(size).ok().filter(|n| *n <= MAX_DATA).context("too large")?;
            let d = unpack(r, size).await?;
            if d.len() < 40 || u32::from_le_bytes(d[..4].try_into()?) < 40 {
                bail!("not a picture");
            }
            Clip::Image(d)
        }
        Kind::Files(list) => {
            let total = list.iter().try_fold(0u64, |a, f| a.checked_add(f.1));
            if !files_allowed || list.is_empty() || list.len() > 5000 || total.is_none_or(|t| t > MAX_FILES) {
                bail!("files not accepted");
            }
            let dir = std::env::temp_dir().join("VantixDesk").join(format!("copied-{:016x}", rand::random::<u64>()));
            tokio::fs::create_dir_all(&dir).await?;
            let mut paths = Vec::new();
            for (name, size) in list {
                let (path, mut f) = crate::files::create(&dir, &name).await?;
                let mut left = size;
                while left > 0 {
                    let want = left.min(256 * 1024) as usize;
                    let mut buf = vec![0; want];
                    r.read_exact(&mut buf).await?;
                    f.write_all(&buf).await?;
                    left -= want as u64;
                }
                f.flush().await?;
                paths.push(path);
            }
            Clip::Files(paths)
        }
    };
    tokio::task::spawn_blocking(move || write(&clip)).await??;
    Ok(h.id)
}

async fn unpack(r: &mut RecvStream, size: usize) -> Result<Vec<u8>> {
    let packed = r.read_to_end(size + size / 100 + 1024).await?;
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(size);
        ZlibDecoder::new(&packed[..]).take(size as u64 + 1).read_to_end(&mut out)?;
        if out.len() != size {
            bail!("damaged clipboard data");
        }
        Ok(out)
    }).await?
}

/// Two copies of the app on one PC share a clipboard, which would make tests
/// meaningless. In test builds one side can have a separate one.
#[cfg(feature = "testing")]
pub mod fake {
    use super::Clip;
    use std::sync::Mutex;
    static STATE: Mutex<(u32, Option<Clip>)> = Mutex::new((1, None));
    pub fn on() -> bool {
        std::env::var_os("VANTIXDESK_FAKE_CLIPBOARD").is_some()
    }
    pub fn sequence() -> u32 {
        STATE.lock().unwrap().0
    }
    pub fn read() -> Option<Clip> {
        STATE.lock().unwrap().1.clone()
    }
    pub fn write(c: Clip) {
        let mut s = STATE.lock().unwrap();
        s.0 += 1;
        s.1 = Some(c);
    }
}
