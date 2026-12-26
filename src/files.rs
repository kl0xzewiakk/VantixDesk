//! Sending files in either direction, one stream per file.
use crate::net::{FILE, recv_block, send_block};
use anyhow::{Context, Result, bail};
use iroh::endpoint::{Connection, RecvStream, VarInt};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// File names come from the other PC and are not trusted.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut n: String = last.chars().map(|c| match c {
        '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
        // Invisible direction marks can make "exe.txt" out of "txt.exe".
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '_',
        c if c.is_control() => '_',
        c => c,
    }).collect();
    n.truncate(n.trim_end_matches(['.', ' ']).len());
    if n.is_empty() {
        return "file".into();
    }
    let stem = n.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit());
    if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
        n.insert(0, '_');
    }
    if n.chars().count() > 180 {
        let ext: String = Path::new(&n).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default().chars().take(20).collect();
        n = n.chars().take(180 - ext.chars().count()).collect::<String>() + &ext;
    }
    n
}

/// Creates a new file, never overwriting an existing one.
pub async fn create(dir: &Path, name: &str) -> Result<(PathBuf, tokio::fs::File)> {
    let name = safe_name(name);
    let p = Path::new(&name);
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for i in 0..1000 {
        let path = dir.join(if i == 0 { name.clone() } else { format!("{stem} ({i}){ext}") });
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path).await {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("too many files with this name")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// Incoming, needs a yes on this PC.
    Asking,
    Waiting,
    Running,
    Done,
    Failed,
}

pub struct Transfer {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub done: u64,
    pub incoming: bool,
    pub state: State,
    pub note: String,
    answer: Option<tokio::sync::oneshot::Sender<bool>>,
    cancel: Arc<tokio::sync::Notify>,
}

/// The list shown in the window. `wake` redraws it.
#[derive(Clone)]
pub struct Transfers {
    pub list: Arc<Mutex<Vec<Transfer>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    name: String,
    size: u64,
}

impl Transfers {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { list: Arc::default(), wake: Arc::new(wake) }
    }
    fn update(&self, id: u64, f: impl FnOnce(&mut Transfer)) {
        if let Some(t) = self.list.lock().unwrap().iter_mut().find(|t| t.id == id) {
            f(t);
        }
        (self.wake)();
    }
    pub fn answer(&self, id: u64, yes: bool) {
        self.update(id, |t| if let Some(a) = t.answer.take() { let _ = a.send(yes); });
    }
    pub fn cancel(&self, id: u64) {
        self.update(id, |t| t.cancel.notify_one());
    }
    fn add(&self, name: String, size: u64, incoming: bool, state: State) -> (u64, Arc<tokio::sync::Notify>) {
        let id = rand::random();
        let cancel = Arc::new(tokio::sync::Notify::new());
        let mut l = self.list.lock().unwrap();
        l.insert(0, Transfer { id, name, size, done: 0, incoming, state, note: String::new(), answer: None, cancel: cancel.clone() });
        l.truncate(100);
        drop(l);
        (self.wake)();
        (id, cancel)
    }
    fn finish(&self, id: u64, r: Result<String>) {
        self.update(id, |t| match r {
            Ok(note) => (t.state, t.done, t.note) = (State::Done, t.size, note),
            Err(e) => (t.state, t.note) = (State::Failed, format!("{e:#}")),
        });
    }

    pub async fn send(&self, conn: Connection, path: PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let (id, cancel) = self.add(name.clone(), size, false, State::Waiting);
        let work = async {
            if !path.is_file() {
                bail!("only files can be sent; zip a folder first");
            }
            let mut f = tokio::fs::File::open(&path).await?;
            let mut s = conn.open_uni().await?;
            let _ = s.set_priority(-2);
            s.write_all(&[FILE]).await?;
            send_block(&mut s, &serde_json::to_vec(&Header { name, size })?).await?;
            let mut buf = vec![0; 256 * 1024];
            let mut sent = 0;
            while sent < size {
                let n = f.read(&mut buf).await?;
                if n == 0 {
                    bail!("the file changed while it was sent");
                }
                let n = n.min((size - sent) as usize);
                if s.write_all(&buf[..n]).await.is_err() {
                    bail!("not accepted by the other PC");
                }
                sent += n as u64;
                self.update(id, |t| (t.state, t.done) = (State::Running, sent));
            }
            s.finish()?;
            match s.stopped().await {
                Ok(None) => Ok(String::new()),
                Ok(Some(_)) => bail!("not accepted by the other PC"),
                Err(e) => bail!("connection lost ({e})"),
            }
        };
        let r = tokio::select! { r = work => r, _ = cancel.notified() => Err(anyhow::anyhow!("cancelled")) };
        self.finish(id, r);
    }

    /// `ask`: wait for a yes in the window before anything is written.
    pub async fn receive(&self, mut r: RecvStream, ask: bool) -> Result<()> {
        let h: Header = serde_json::from_slice(&recv_block(&mut r, 64 * 1024).await?)?;
        let name = safe_name(&h.name);
        let (id, cancel) = self.add(name.clone(), h.size, true, if ask { State::Asking } else { State::Running });
        if ask {
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.update(id, |t| t.answer = Some(tx));
            let yes = tokio::select! { a = rx => a.unwrap_or(false), _ = r.received_reset() => false };
            if !yes {
                let _ = r.stop(VarInt::from_u32(1));
                self.finish(id, Err(anyhow::anyhow!("declined")));
                return Ok(());
            }
            self.update(id, |t| t.state = State::Running);
        }
        let dir = crate::config::downloads();
        tokio::fs::create_dir_all(&dir).await?;
        let (path, mut f) = create(&dir, &name).await?;
        let work = async {
            let mut got = 0u64;
            while let Some(chunk) = r.read_chunk(256 * 1024).await? {
                got += chunk.len() as u64;
                if got > h.size {
                    bail!("more data than announced");
                }
                f.write_all(&chunk).await.context("writing to disk")?;
                self.update(id, |t| t.done = got);
            }
            if got != h.size {
                bail!("the file is incomplete");
            }
            f.flush().await?;
            Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
        };
        let res = tokio::select! { r = work => r, _ = cancel.notified() => Err(anyhow::anyhow!("cancelled")) };
        if res.is_err() {
            drop(f);
            let _ = r.stop(VarInt::from_u32(1));
            let _ = tokio::fs::remove_file(&path).await;
        }
        self.finish(id, res);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_cannot_escape() {
        for (bad, good) in [("..\\..\\Windows\\evil.exe", "evil.exe"), ("../..", "file"), ("a:b?.txt", "a_b_.txt"), ("CON.txt", "_CON.txt"), ("com1", "_com1"), ("x.txt. .", "x.txt"), ("", "file"), ("a\u{202e}txt.exe", "a_txt.exe"), ("zażółć.txt", "zażółć.txt")] {
            assert_eq!(safe_name(bad), good);
        }
        assert!(safe_name(&("ż".repeat(400) + ".pdf")).chars().count() <= 180);
    }
    #[tokio::test]
    async fn never_overwrites() {
        let dir = std::env::temp_dir().join(format!("pd-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(create(&dir, "a.txt").await.unwrap().0.ends_with("a.txt"));
        assert!(create(&dir, "a.txt").await.unwrap().0.ends_with("a (1).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
