//! The controlling side, without its window: connecting, staying connected, decoding.
use crate::capture::{CursorShape, Display};
use crate::codec::{self, Picture};
use crate::config::{self, Config, hex, unhex};
use crate::files::Transfers;
use crate::net::*;
use crate::{audio, clip};
use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{Connection, ConnectionError, RecvStream, VarInt};
use iroh::{Endpoint, EndpointId, SecretKey};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

#[derive(Clone, PartialEq, Debug)]
pub enum Phase {
    Connecting,
    /// They have to accept, or a password is needed.
    Waiting { password: bool },
    Live,
    Reconnecting,
    Ended(String),
}

pub struct State {
    pub phase: Phase,
    pub name: String,
    pub perms: Perms,
    pub displays: Vec<Display>,
    pub display: String,
    pub password_error: Option<bool>, // Some(locked)
    pub blocked: bool,
    pub admin_window: bool,
    /// The other PC answers, but has sent no picture for a while.
    pub busy: bool,
    pub cursor: Option<CursorShape>,
    pub cursor_visible: bool,
    pub cursor_changed: bool,
    pub chat: Vec<(bool, String)>,
    pub copying: bool,
    pub quality: Quality,
    pub audio: bool,
    pub stats: String,
}

#[derive(Default)]
pub struct Counters {
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    pub sound: AtomicU64,
    pub reconnects: AtomicU64,
}

pub enum Command {
    Say(ToHost),
    Key(u16, bool),
    File(std::path::PathBuf),
    /// Test only: cut the connection the hard way.
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    Cut,
    Quit,
}

pub struct Client {
    pub address: u64,
    pub state: Mutex<State>,
    pub picture: Mutex<Option<Picture>>,
    pub transfers: Transfers,
    pub counters: Counters,
    pub commands: mpsc::UnboundedSender<Command>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    done: AtomicBool,
}

enum End {
    Finished(String),
    Lost,
}

/// Lets a paste wait until the other PC has what was just copied here.
struct ClipSync {
    lock: AsyncMutex<mpsc::UnboundedReceiver<u64>>,
    /// Copied before the session began. Only sent when it is actually pasted.
    earlier: AtomicBool,
}

impl Client {
    pub fn start(address: u64, wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (commands, rx) = mpsc::unbounded_channel();
        let w = wake.clone();
        let c = Arc::new(Self {
            address,
            state: Mutex::new(State {
                phase: Phase::Connecting, name: format_address(address), perms: Perms::default(), displays: vec![], display: String::new(),
                password_error: None, blocked: false, admin_window: false, busy: false, cursor: None, cursor_visible: true, cursor_changed: false, chat: vec![], copying: false,
                quality: Quality::Balanced, audio: false, stats: String::new(),
            }),
            picture: Mutex::new(None),
            transfers: Transfers::new(move || w()),
            counters: Counters::default(),
            commands, wake, done: AtomicBool::new(false),
        });
        let me = c.clone();
        std::thread::spawn(move || {
            crate::net::quick_thread();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).on_thread_start(crate::net::quick_thread).enable_all().build().expect("runtime");
            let end = rt.block_on(me.clone().run(rx));
            let text = match end { Ok(t) => t, Err(e) => { crate::log(&format!("session: {e:#}")); format!("{e:#}") } };
            me.state.lock().unwrap().phase = Phase::Ended(text);
            me.done.store(true, Relaxed);
            (me.wake)();
            rt.shutdown_timeout(Duration::from_secs(1));
        });
        c
    }
    pub fn say(&self, m: ToHost) {
        let _ = self.commands.send(Command::Say(m));
    }
    pub fn done(&self) -> bool {
        self.done.load(Relaxed)
    }
    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
        (self.wake)();
    }

    async fn run(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<Command>) -> Result<String> {
        let config = Config::load();
        clip::mark_synced();
        let earlier = AtomicBool::new(true);
        let ep = endpoint(SecretKey::generate()).await?;
        let mut target = None;
        for _ in 0..3 {
            match tokio::time::timeout(Duration::from_secs(10), find(&ep, self.address)).await {
                Ok(Ok(id)) => { target = Some(id); break }
                Ok(Err(e)) => crate::log(&format!("looking up the address: {e:#}")),
                Err(_) => crate::log("looking up the address: timed out"),
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        let Some(target) = target else {
            return Ok("No computer with that address is online. Check the number, and that VantixDesk is running there.".into());
        };
        let mut resume: Option<String> = None;
        let mut lost_at: Option<Instant> = None;
        let result = loop {
            let attempt = tokio::time::timeout(Duration::from_secs(if lost_at.is_some() { 12 } else { 25 }), ep.connect(target, ALPN)).await;
            let end = match attempt {
                Ok(Ok(conn)) => {
                    self.session(&config, &ep, conn, &mut rx, &mut resume, &mut lost_at, &earlier).await
                }
                other => {
                    if let Ok(Err(e)) = other { crate::log(&format!("connecting: {e:#}")); }
                    End::Lost
                }
            };
            match end {
                End::Finished(why) => break why,
                End::Lost if resume.is_none() && lost_at.is_none() => break "That computer can’t be reached right now.".into(),
                End::Lost => {
                    let since = *lost_at.get_or_insert_with(Instant::now);
                    if since.elapsed() > crate::host::RESUME_FOR {
                        break "The connection was lost and did not come back.".into();
                    }
                    self.set(|s| s.phase = Phase::Reconnecting);
                    // Drop what was typed into nowhere, but do react to closing the window.
                    while let Ok(c) = rx.try_recv() {
                        if matches!(c, Command::Quit) { return Ok("Session ended.".into()); }
                    }
                    tokio::time::sleep(Duration::from_millis(if since.elapsed().as_secs() < 5 { 300 } else { 2000 })).await;
                    ep.network_change().await;
                }
            }
        };
        self.set(|s| s.phase = Phase::Ended(result.clone()));
        let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn session(self: &Arc<Self>, config: &Config, ep: &Endpoint, conn: Connection, rx: &mut mpsc::UnboundedReceiver<Command>, resume: &mut Option<String>, lost_at: &mut Option<Instant>, earlier: &AtomicBool) -> End {
        let stop = Arc::new(AtomicBool::new(false));
        let r = self.talk(config, ep, &conn, rx, resume, lost_at, earlier, stop.clone()).await;
        stop.store(true, Relaxed);
        let closed = conn.close_reason();
        match r {
            Ok(why) => {
                conn.close(VarInt::from_u32(0), b"bye");
                End::Finished(why)
            }
            Err(e) => {
                crate::log(&format!("connection interrupted: {e:#} ({closed:?})"));
                conn.close(VarInt::from_u32(3), b"interrupted");
                match closed {
                    Some(ConnectionError::ApplicationClosed(c)) if c.error_code == VarInt::from_u32(0) => End::Finished("The other side ended the session.".into()),
                    _ => End::Lost,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn talk(self: &Arc<Self>, config: &Config, ep: &Endpoint, conn: &Connection, rx: &mut mpsc::UnboundedReceiver<Command>, resume: &mut Option<String>, lost_at: &mut Option<Instant>, earlier: &AtomicBool, stop: Arc<AtomicBool>) -> Result<String> {
        let me = config.key().ok_or_else(|| anyhow!("no key"))?;
        let host: EndpointId = conn.remote_id();
        let (mut tx, mut ctrl) = conn.open_bi().await?;
        let _ = tx.set_priority(10);
        let signature = hex(&me.sign(&caller_statement(&ep.id(), &host)).to_bytes());
        send_msg(&mut tx, &ToHost::Hello { name: config.name.clone(), identity: hex(me.public().as_bytes()), signature, resume: resume.clone(), level: 2 }).await?;

        // All reading happens in one task, so no message is ever cut in half.
        let (msgs, mut inbox) = mpsc::unbounded_channel::<ToViewer>();
        tokio::spawn(async move {
            while let Ok(m) = recv_msg::<ToViewer>(&mut ctrl).await {
                if msgs.send(m).is_err() { break }
            }
        });
        let (out, mut outbox) = mpsc::unbounded_channel::<ToHost>();
        tokio::spawn(async move {
            while let Some(m) = outbox.recv().await {
                if send_msg(&mut tx, &m).await.is_err() { break }
            }
        });
        let (clip_done, clip_rx) = mpsc::unbounded_channel();
        let sync = Arc::new(ClipSync { lock: AsyncMutex::new(clip_rx), earlier: AtomicBool::new(earlier.load(Relaxed)) });
        // Keys go through their own task: a paste may have to wait, the rest must not.
        let (keys, key_rx) = mpsc::unbounded_channel::<(u16, bool)>();
        let last_data = Arc::new(Mutex::new(Instant::now()));
        let mut live = false;
        let mut heard = Instant::now();
        let mut started = Some((key_rx, last_data.clone()));
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut stat = (Instant::now(), 0u64, 0u64);
        loop {
            tokio::select! {
                m = inbox.recv() => {
                    let Some(m) = m else { conn.closed().await; bail!("connection closed") };
                    heard = Instant::now();
                    match m {
                        ToViewer::Waiting { password } => self.set(|s| s.phase = Phase::Waiting { password }),
                        ToViewer::WrongPassword { locked } => self.set(|s| s.password_error = Some(locked)),
                        ToViewer::Accepted { name, resume: token, perms, displays, display } => {
                            if resume.replace(token).is_some() { self.counters.reconnects.fetch_add(1, Relaxed); }
                            *lost_at = None;
                            live = true;
                            let name: String = name.chars().take(60).collect();
                            config::add_recent(self.address, &name);
                            let (quality, audio) = {
                                let mut s = self.state.lock().unwrap();
                                (s.phase, s.name, s.perms, s.displays, s.display) = (Phase::Live, name, perms, displays, display);
                                s.password_error = None;
                                s.admin_window = false;
                                s.busy = false;
                                (s.quality, s.audio)
                            };
                            let _ = out.send(ToHost::Quality(quality));
                            if audio { let _ = out.send(ToHost::Audio(true)); }
                            (self.wake)();
                            *last_data.lock().unwrap() = Instant::now();
                            if let Some((key_rx, last)) = started.take() {
                                self.start_streams(conn.clone(), out.clone(), stop.clone(), last);
                                tokio::spawn(self.clone().key_task(conn.clone(), key_rx, out.clone(), sync.clone()));
                                tokio::spawn(self.clone().clip_task(conn.clone(), sync.clone(), stop.clone()));
                            }
                        }
                        ToViewer::Displays { displays, display } => self.set(|s| (s.displays, s.display) = (displays, display)),
                        ToViewer::Perms(p) => self.set(|s| s.perms = p),
                        ToViewer::AdminWindow(b) => self.set(|s| s.admin_window = b),
                        ToViewer::Blocked(b) => self.set(|s| s.blocked = b),
                        ToViewer::Cursor { shape, rgba, visible } => self.set(|s| {
                            s.cursor_visible = visible;
                            if let Some(mut c) = shape && let Some(px) = unhex(&rgba)
                                && c.width <= 512 && c.height <= 512 && px.len() == (c.width * c.height * 4) as usize {
                                c.rgba = px;
                                s.cursor = Some(c);
                                s.cursor_changed = true;
                            }
                        }),
                        ToViewer::Chat(t) => self.set(|s| s.chat.push((false, t.chars().take(4000).collect()))),
                        ToViewer::ClipDone(id) => { let _ = clip_done.send(id); }
                        ToViewer::Alive => {}
                        ToViewer::Restarted => {
                            // Lets us straight in if we are on its list, and asks the person there otherwise.
                            *resume = None;
                            lost_at.get_or_insert_with(Instant::now);
                            bail!("VantixDesk was restarted there");
                        }
                        ToViewer::Bye(why) => return Ok(why),
                    }
                }
                c = rx.recv() => match c {
                    None | Some(Command::Quit) => {
                        let _ = out.send(ToHost::Bye);
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        return Ok("Session ended.".into());
                    }
                    Some(Command::Cut) => { conn.close(VarInt::from_u32(9), b"cut"); }
                    Some(Command::Key(scan, down)) => if live { let _ = keys.send((scan, down)); },
                    Some(Command::File(p)) => if live { let (t, c) = (self.transfers.clone(), conn.clone()); tokio::spawn(async move { t.send(c, p).await }); },
                    Some(Command::Say(m)) => {
                        match &m {
                            ToHost::Quality(q) => self.state.lock().unwrap().quality = *q,
                            ToHost::Audio(a) => self.state.lock().unwrap().audio = *a,
                            ToHost::Chat(t) => self.set(|s| s.chat.push((true, t.clone()))),
                            _ => {}
                        }
                        if live || matches!(m, ToHost::Password(_)) { let _ = out.send(m); }
                    }
                },
                _ = tick.tick() => {
                    earlier.store(sync.earlier.load(Relaxed), Relaxed);
                    if live {
                        let picture = last_data.lock().unwrap().elapsed();
                        if picture.min(heard.elapsed()) > Duration::from_secs(15) { bail!("no data for 15 seconds"); }
                        // It answers, so it is only busy. Still, start the picture afresh at some point.
                        if picture > Duration::from_secs(90) { bail!("no picture for 90 seconds"); }
                        let busy = picture > Duration::from_secs(4);
                        if busy != self.state.lock().unwrap().busy { self.set(|s| s.busy = busy); }
                    }
                    let dt = stat.0.elapsed().as_secs_f64();
                    if live && dt >= 1.0 {
                        let (f, b) = (self.counters.frames.load(Relaxed), self.counters.bytes.load(Relaxed));
                        let (relay, rtt) = path_info(conn);
                        let text = format!("{} · {rtt} ms · {:.0} fps · {:.1} Mbit/s", if relay { "Relayed" } else { "Direct" },
                            (f - stat.1) as f64 / dt, (b - stat.2) as f64 * 8.0 / dt / 1e6);
                        stat = (Instant::now(), f, b);
                        self.set(|s| s.stats = text);
                    }
                }
            }
        }
    }

    fn start_streams(self: &Arc<Self>, conn: Connection, out: mpsc::UnboundedSender<ToHost>, stop: Arc<AtomicBool>, last: Arc<Mutex<Instant>>) {
        let (frames, frame_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let (me, o, st) = (self.clone(), out.clone(), stop.clone());
        std::thread::spawn(move || me.decode_thread(frame_rx, o, st));
        let me = self.clone();
        tokio::spawn(async move {
            while let Ok(mut r) = conn.accept_uni().await {
                let (me, out, stop, last, frames) = (me.clone(), out.clone(), stop.clone(), last.clone(), frames.clone());
                tokio::spawn(async move {
                    let mut kind = [0];
                    if r.read_exact(&mut kind).await.is_err() { return }
                    let perms = me.state.lock().unwrap().perms;
                    let res = match kind[0] {
                        VIDEO => me.video_stream(r, frames, last).await,
                        AUDIO => me.audio_stream(r, stop).await,
                        CLIP if perms.clipboard => {
                            let r = clip::receive(&mut r, perms.files).await;
                            if r.is_ok() { out.send(ToHost::ClipDone(0)).ok(); }
                            r.map(drop)
                        }
                        FILE => me.transfers.receive(r, true).await,
                        _ => { let _ = r.stop(VarInt::from_u32(1)); Ok(()) }
                    };
                    if let Err(e) = res { crate::log(&format!("incoming stream {}: {e:#}", kind[0])); }
                });
            }
        });
    }

    async fn video_stream(&self, mut r: RecvStream, frames: std::sync::mpsc::Sender<Vec<u8>>, last: Arc<Mutex<Instant>>) -> Result<()> {
        loop {
            // Every piece counts as a sign of life: on a slow line one picture can take a while.
            let mut len = [0; 4];
            r.read_exact(&mut len).await?;
            let len = u32::from_be_bytes(len) as usize;
            if len > 64 << 20 { bail!("picture too large") }
            let (mut f, mut at) = (vec![0; len], 0);
            while at < len {
                at += r.read(&mut f[at..]).await?.ok_or_else(|| anyhow!("stream ended"))?;
                *last.lock().unwrap() = Instant::now();
            }
            self.counters.bytes.fetch_add(f.len() as u64, Relaxed);
            if f.len() < 9 { bail!("bad frame") }
            if f[0] & 2 == 0 && frames.send(f).is_err() { return Ok(()) }
        }
    }

    async fn audio_stream(&self, mut r: RecvStream, stop: Arc<AtomicBool>) -> Result<()> {
        let player = Arc::new(audio::Player::default());
        let ended = Arc::new(AtomicBool::new(false));
        let (p, e) = (player.clone(), ended.clone());
        std::thread::spawn(move || p.run(e));
        while let Ok(d) = recv_block(&mut r, 1 << 20).await {
            if stop.load(Relaxed) { break }
            self.counters.sound.fetch_add(d.len() as u64, Relaxed);
            if self.state.lock().unwrap().audio { player.push(&d); }
        }
        ended.store(true, Relaxed);
        Ok(())
    }

    fn decode_thread(&self, rx: std::sync::mpsc::Receiver<Vec<u8>>, out: mpsc::UnboundedSender<ToHost>, stop: Arc<AtomicBool>) {
        codec::init_thread();
        // Watching doesn't touch mouse or keyboard, so stop this PC from dozing off too.
        unsafe {
            use windows::Win32::System::Power::*;
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        let mut dec: Option<(u32, u32, codec::Decoder)> = None;
        let mut asked = Instant::now() - Duration::from_secs(9);
        while !stop.load(Relaxed) {
            let f = match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(f) => f,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            let key = f[0] & 1 != 0;
            let seq = u32::from_be_bytes([f[1], f[2], f[3], f[4]]);
            let (w, h) = (u16::from_be_bytes([f[5], f[6]]) as u32, u16::from_be_bytes([f[7], f[8]]) as u32);
            let r = (|| -> Result<()> {
                if dec.as_ref().is_none_or(|d| (d.0, d.1) != (w, h)) {
                    if !key { bail!("waiting for a full picture") }
                    dec = Some((w, h, codec::Decoder::new(w, h)?));
                }
                for p in dec.as_mut().unwrap().2.decode(&f[9..])? {
                    self.counters.frames.fetch_add(1, Relaxed);
                    *self.picture.lock().unwrap() = Some(p);
                    (self.wake)();
                }
                Ok(())
            })();
            let _ = out.send(ToHost::Ack(seq));
            if let Err(e) = r {
                dec = None;
                if asked.elapsed() > Duration::from_secs(1) {
                    asked = Instant::now();
                    crate::log(&format!("decoding: {e:#}"));
                    let _ = out.send(ToHost::KeyFrame);
                }
            }
        }
    }

    async fn sync_clipboard(&self, conn: &Connection, sync: &ClipSync, pasting: bool) {
        let mut done = sync.lock.lock().await; // waits for a transfer that is under way
        let perms = self.state.lock().unwrap().perms;
        if !perms.clipboard { return }
        let mut new = tokio::task::spawn_blocking(clip::take_new).await.ok().flatten();
        if new.is_some() {
            sync.earlier.store(false, Relaxed);
        } else if pasting && sync.earlier.swap(false, Relaxed) {
            new = tokio::task::spawn_blocking(|| clip::read().ok().flatten()).await.ok().flatten();
        }
        let Some(c) = new else { return };
        while done.try_recv().is_ok() {}
        self.set(|s| s.copying = true);
        let work = async {
            match clip::send(conn, c, perms.files).await {
                Ok(Some(_)) => { done.recv().await; }
                Ok(None) => {}
                Err(e) => crate::log(&format!("sending the clipboard: {e:#}")),
            }
        };
        tokio::select! { _ = work => {}, _ = conn.closed() => {}, _ = tokio::time::sleep(Duration::from_secs(300)) => {} }
        self.set(|s| s.copying = false);
    }

    async fn clip_task(self: Arc<Self>, conn: Connection, sync: Arc<ClipSync>, stop: Arc<AtomicBool>) {
        while !stop.load(Relaxed) && conn.close_reason().is_none() {
            tokio::time::sleep(Duration::from_millis(120)).await;
            self.sync_clipboard(&conn, &sync, false).await;
        }
    }

    async fn key_task(self: Arc<Self>, conn: Connection, mut rx: mpsc::UnboundedReceiver<(u16, bool)>, out: mpsc::UnboundedSender<ToHost>, sync: Arc<ClipSync>) {
        let (mut ctrl, mut shift) = (false, false);
        while let Some((scan, down)) = rx.recv().await {
            match scan {
                0x1d | 0xe01d => ctrl = down,
                0x2a | 0x36 => shift = down,
                // Ctrl+V or Shift+Insert: make sure they paste what was just copied here.
                0x2f if down && ctrl => self.sync_clipboard(&conn, &sync, true).await,
                0xe052 if down && shift => self.sync_clipboard(&conn, &sync, true).await,
                _ => {}
            }
            if out.send(ToHost::Input(Input::Key { scan, down })).is_err() { break }
        }
    }
}
