//! The controlled side: who may connect, and what they get.
use crate::capture::{Capture, Display, Grab, displays};
use crate::config::{Config, Trusted, hex, unhex};
use crate::files::Transfers;
use crate::input::{Injector, Rect};
use crate::net::*;
use crate::{audio, clip, codec, overlay};
use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointId, Signature};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// How long an interrupted session can come back without being accepted again.
pub const RESUME_FOR: Duration = Duration::from_secs(3600);
const MAX_ASKING: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Asking,
    Active,
    Lost,
}
#[derive(Clone, PartialEq)]
pub enum Status {
    Starting,
    Online,
    Offline,
}

pub struct Session {
    pub id: u64,
    pub name: String,
    pub address: u64,
    identity: EndpointId,
    resume: String,
    pub transfers: Transfers,
    pub inner: Mutex<Inner>,
    /// Counts connections, so an old one can't end its successor.
    generation: AtomicU64,
}
pub struct Inner {
    pub phase: Phase,
    pub perms: Perms,
    pub chat: Vec<(bool, String)>,
    pub conn: Option<Connection>,
    out: Option<mpsc::UnboundedSender<ToViewer>>,
    decision: Option<oneshot::Sender<Option<Perms>>>,
    display: Option<String>,
    quality: Quality,
    audio: bool,
}

pub struct Host {
    pub config: Mutex<Config>,
    pub sessions: Mutex<Vec<Arc<Session>>>,
    pub status: Mutex<Status>,
    pub endpoint: OnceLock<Endpoint>,
    failures: Mutex<Vec<(u64, Instant)>>,
    /// Sessions somebody ended here, which must not come back by themselves.
    ended: Mutex<VecDeque<String>>,
    pub wake: Box<dyn Fn() + Send + Sync>,
    pub show: Box<dyn Fn() + Send + Sync>,
    pub attention: AtomicBool,
}

impl Session {
    pub fn send(&self, m: ToViewer) {
        if let Some(o) = &self.inner.lock().unwrap().out {
            let _ = o.send(m);
        }
    }
    pub fn decide(&self, perms: Option<Perms>) {
        if let Some(d) = self.inner.lock().unwrap().decision.take() {
            let _ = d.send(perms);
        }
    }
    pub fn set_perms(&self, p: Perms) {
        self.inner.lock().unwrap().perms = p;
        self.send(ToViewer::Perms(p));
    }
    pub fn chat(&self, text: String) {
        self.inner.lock().unwrap().chat.push((true, text.clone()));
        self.send(ToViewer::Chat(text));
    }
    fn perms(&self) -> Perms {
        self.inner.lock().unwrap().perms
    }
}

impl Host {
    pub fn new(config: Config, wake: impl Fn() + Send + Sync + 'static, show: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            config: Mutex::new(config),
            sessions: Mutex::default(),
            status: Mutex::new(Status::Starting),
            endpoint: OnceLock::new(),
            failures: Mutex::default(),
            ended: Mutex::default(),
            wake: Box::new(wake),
            show: Box::new(show),
            attention: AtomicBool::new(false),
        })
    }

    pub fn active(&self) -> bool {
        self.sessions.lock().unwrap().iter().any(|s| s.inner.lock().unwrap().phase != Phase::Asking)
    }

    /// Redraws the window and the bar that tells the person at this PC who is connected.
    fn changed(&self) {
        let names: Vec<String> = self.sessions.lock().unwrap().iter()
            .filter(|s| s.inner.lock().unwrap().phase == Phase::Active).map(|s| s.name.clone()).collect();
        // Keep up while something else takes the whole processor.
        unsafe {
            use windows::Win32::System::Threading::*;
            let _ = SetPriorityClass(GetCurrentProcess(), if names.is_empty() { NORMAL_PRIORITY_CLASS } else { ABOVE_NORMAL_PRIORITY_CLASS });
        }
        overlay::set(match names.as_slice() {
            [] => None,
            [one] => Some(format!("{one} is connected to this PC")),
            many => Some(format!("{} people are connected to this PC", many.len())),
        });
        (self.wake)();
    }

    fn trusted(&self, identity: &EndpointId) -> Option<Perms> {
        let id = hex(identity.as_bytes());
        self.config.lock().unwrap().trusted.iter().find(|t| t.identity == id).map(|t| t.perms)
    }
    pub fn trusts(&self, s: &Session) -> bool {
        self.trusted(&s.identity).is_some()
    }
    /// Lets this computer in without asking from now on, with these permissions, or not any more.
    pub fn trust(&self, s: &Session, perms: Option<Perms>) {
        let identity = hex(s.identity.as_bytes());
        let mut c = self.config.lock().unwrap();
        c.trusted.retain(|t| t.identity != identity);
        if let Some(perms) = perms {
            c.trusted.push(Trusted { identity, address: s.address, name: s.name.clone(), perms });
        }
        if let Err(e) = c.save() {
            crate::log(&format!("settings can't be saved: {e:#}"));
        }
    }

    pub fn end(&self, id: u64, reason: &str) {
        let found = {
            let mut l = self.sessions.lock().unwrap();
            l.iter().position(|s| s.id == id).map(|i| l.remove(i))
        };
        if let Some(s) = found {
            crate::log(&format!("session ended here: {reason}"));
            {
                let mut e = self.ended.lock().unwrap();
                e.push_back(s.resume.clone());
                if e.len() > 200 { e.pop_front(); }
            }
            s.decide(None);
            s.send(ToViewer::Bye(reason.into()));
            let conn = s.inner.lock().unwrap().conn.take();
            s.inner.lock().unwrap().out = None;
            if let Some(c) = conn {
                // Give the message a moment to leave.
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    c.close(VarInt::from_u32(0), b"ended");
                });
            }
        }
        self.changed();
    }
    pub fn end_all(&self) {
        let ids: Vec<u64> = self.sessions.lock().unwrap().iter().map(|s| s.id).collect();
        for id in ids {
            self.end(id, "The other side ended the session.");
        }
    }

    fn locked_out(&self, caller: u64) -> bool {
        let mut f = self.failures.lock().unwrap();
        f.retain(|x| x.1.elapsed() < Duration::from_secs(600));
        f.len() >= 30 || f.iter().filter(|x| x.0 == caller).count() >= 5
    }

    /// Runs for as long as the app does.
    pub async fn run(self: Arc<Self>) {
        let (key, address) = {
            let c = self.config.lock().unwrap();
            (c.key().expect("loaded settings have a key"), c.address)
        };
        let ep = loop {
            match endpoint(key.clone()).await {
                Ok(ep) => break ep,
                Err(e) => {
                    crate::log(&format!("{e:#}"));
                    *self.status.lock().unwrap() = Status::Offline;
                    (self.wake)();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        };
        let _ = self.endpoint.set(ep.clone());

        let (me, e) = (self.clone(), ep.clone());
        tokio::spawn(async move {
            loop {
                let _ = tokio::time::timeout(Duration::from_secs(10), e.online()).await;
                let r = tokio::time::timeout(Duration::from_secs(15), announce(&e, address)).await.unwrap_or_else(|_| Err(anyhow!("timed out")));
                let ok = r.is_ok();
                if let Err(e) = r {
                    crate::log(&format!("announcing the address failed: {e:#}"));
                }
                *me.status.lock().unwrap() = if ok { Status::Online } else { Status::Offline };
                (me.wake)();
                tokio::time::sleep(Duration::from_secs(if ok { 240 } else { 10 })).await;
            }
        });

        let me = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let to: Vec<(Connection, Perms)> = me.sessions.lock().unwrap().iter().filter_map(|s| {
                    let i = s.inner.lock().unwrap();
                    (i.phase == Phase::Active && i.perms.clipboard).then(|| Some((i.conn.clone()?, i.perms))).flatten()
                }).collect();
                if to.is_empty() {
                    continue;
                }
                if let Ok(Some(c)) = tokio::task::spawn_blocking(clip::take_new).await {
                    for (conn, p) in to {
                        let c = c.clone();
                        tokio::spawn(async move {
                            if let Err(e) = clip::send(&conn, c, p.files).await {
                                crate::log(&format!("sending the clipboard: {e:#}"));
                            }
                        });
                    }
                }
            }
        });

        while let Some(incoming) = ep.accept().await {
            let me = self.clone();
            tokio::spawn(async move {
                if let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(15), async { incoming.await }).await
                    && let Err(e) = me.serve(conn.clone()).await {
                    crate::log(&format!("connection: {e:#}"));
                    conn.close(VarInt::from_u32(1), b"error");
                }
            });
        }
    }

    async fn serve(self: Arc<Self>, conn: Connection) -> Result<()> {
        let (mut tx, mut rx) = tokio::time::timeout(Duration::from_secs(10), conn.accept_bi()).await??;
        let _ = tx.set_priority(10);
        let hello = tokio::time::timeout(Duration::from_secs(10), recv_msg::<ToHost>(&mut rx)).await??;
        let ToHost::Hello { name, identity, signature, resume, level } = hello else { bail!("no greeting") };

        let id_bytes: [u8; 32] = unhex(&identity).and_then(|b| b.try_into().ok()).ok_or_else(|| anyhow!("bad identity"))?;
        let identity = EndpointId::from_bytes(&id_bytes).map_err(|e| anyhow!("{e:#}"))?;
        let sig: [u8; 64] = unhex(&signature).and_then(|b| b.try_into().ok()).ok_or_else(|| anyhow!("bad signature"))?;
        let my_id = self.endpoint.get().ok_or_else(|| anyhow!("not ready"))?.id();
        identity.verify(&caller_statement(&conn.remote_id(), &my_id), &Signature::from_bytes(&sig)).map_err(|_| anyhow!("the caller's signature is wrong"))?;

        if let Some(token) = resume {
            let known = self.sessions.lock().unwrap().iter()
                .find(|s| s.identity == identity && s.resume == token && s.inner.lock().unwrap().phase != Phase::Asking).cloned();
            let inbox = reader(rx);
            return match known {
                Some(s) => self.session(s, conn, tx, inbox, level).await,
                None if level >= 2 && !self.ended.lock().unwrap().contains(&token) => {
                    let _ = send_msg(&mut tx, &ToViewer::Restarted).await;
                    let _ = tx.finish();
                    let _ = tokio::time::timeout(Duration::from_secs(3), tx.stopped()).await;
                    conn.close(VarInt::from_u32(3), b"ask anew");
                    Ok(())
                }
                None => refuse(conn, tx, "The session has ended.").await,
            };
        }
        if !self.config.lock().unwrap().allow_incoming {
            return refuse(conn, tx, "That computer is not accepting connections.").await;
        }
        let address = tokio::task::spawn_blocking(move || address_of(&identity)).await?;
        let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
        let (decide, mut decided) = oneshot::channel();
        let session = Arc::new(Session {
            id: rand::random(),
            name: if name.trim().is_empty() { format_address(address) } else { name },
            address,
            identity,
            resume: hex(&rand::random::<[u8; 32]>()),
            transfers: { let me = Arc::downgrade(&self); Transfers::new(move || if let Some(h) = me.upgrade() { (h.wake)() }) },
            inner: Mutex::new(Inner {
                phase: Phase::Asking, perms: Perms::WATCH, chat: vec![], conn: Some(conn.clone()), out: None,
                decision: Some(decide), display: None, quality: Quality::Balanced, audio: false,
            }),
            generation: AtomicU64::new(0),
        });
        let has_room = {
            let mut l = self.sessions.lock().unwrap();
            let asking = l.iter().filter(|s| s.inner.lock().unwrap().phase == Phase::Asking);
            let (total, same) = asking.fold((0, 0), |(t, s), x| (t + 1, s + (x.identity == identity) as usize));
            let ok = total < MAX_ASKING && same == 0;
            if ok {
                l.push(session.clone());
            }
            ok
        };
        if !has_room {
            return refuse(conn, tx, "That computer is busy with another request. Try again in a minute.").await;
        }
        let has_password = self.config.lock().unwrap().password.is_some();
        let trusted = self.trusted(&identity);
        let sent = if trusted.is_some() {
            crate::log("a computer on the list was accepted automatically");
            Ok(())
        } else {
            let r = send_msg(&mut tx, &ToViewer::Waiting { password: has_password }).await;
            (self.show)();
            self.changed();
            r
        };

        let mut rx = reader(rx);
        let answer = async {
            sent?;
            if trusted.is_some() { return Ok(trusted) }
            let deadline = tokio::time::sleep(Duration::from_secs(120));
            tokio::pin!(deadline);
            loop {
                let m = tokio::select! {
                    d = &mut decided => return Ok(d.unwrap_or(None)),
                    _ = &mut deadline => return Ok(None),
                    m = rx.recv() => m.ok_or_else(|| anyhow!("the caller is gone"))?,
                };
                match m {
                    ToHost::Password(pw) => {
                        let mut locked = self.locked_out(address);
                        if !locked {
                            let c = self.config.lock().unwrap().clone();
                            if tokio::task::spawn_blocking(move || c.check_password(&pw)).await? {
                                let control = self.config.lock().unwrap().password_control;
                                return Ok(Some(Perms { control, ..Perms::WATCH }));
                            }
                            self.failures.lock().unwrap().push((address, Instant::now()));
                            locked = self.locked_out(address);
                        }
                        send_msg(&mut tx, &ToViewer::WrongPassword { locked }).await?;
                    }
                    ToHost::Bye => bail!("the caller gave up"),
                    _ => {}
                }
            }
        };
        let answer: Result<Option<Perms>> = answer.await;
        match answer {
            Ok(Some(perms)) => {
                {
                    let mut i = session.inner.lock().unwrap();
                    i.perms = perms;
                    i.phase = Phase::Active;
                }
                if self.sessions.lock().unwrap().iter().filter(|s| s.inner.lock().unwrap().phase == Phase::Active).count() == 1 {
                    clip::mark_synced(); // what was copied here before they came stays here
                }
                self.session(session, conn, tx, rx, level).await
            }
            other => {
                self.sessions.lock().unwrap().retain(|s| s.id != session.id);
                self.changed();
                match other {
                    Ok(_) => refuse(conn, tx, "They declined the connection, or nobody answered.").await,
                    Err(e) => Err(e),
                }
            }
        }
    }

    async fn session(self: Arc<Self>, s: Arc<Session>, conn: Connection, mut tx: SendStream, mut rx: mpsc::Receiver<ToHost>, level: u32) -> Result<()> {
        let generation = s.generation.fetch_add(1, Relaxed) + 1;
        let (out, mut outbox) = mpsc::unbounded_channel::<ToViewer>();
        let list = tokio::task::spawn_blocking(displays).await?;
        let video = {
            let mut i = s.inner.lock().unwrap();
            if let Some(old) = i.conn.replace(conn.clone()) && old.stable_id() != conn.stable_id() {
                old.close(VarInt::from_u32(2), b"replaced");
            }
            i.out = Some(out.clone());
            i.phase = Phase::Active;
            let current = i.display.clone().filter(|d| list.iter().any(|x| x.id == *d)).or_else(|| list.first().map(|d| d.id.clone())).unwrap_or_default();
            // Input works from the first moment, not only once the picture runs.
            let rect = list.iter().find(|d| d.id == current).map(rect_of);
            let _ = out.send(ToViewer::Accepted {
                name: self.config.lock().unwrap().name.clone(), resume: s.resume.clone(), perms: i.perms, displays: list, display: current,
            });
            Arc::new(Video { stop: AtomicBool::new(false), key: AtomicBool::new(true), acked: AtomicU32::new(0), sent: Mutex::default(), display: Mutex::new(i.display.clone()), quality: Mutex::new(i.quality), rect: Mutex::new(rect) })
        };
        self.changed(); // the bar is up before the first picture leaves

        let writer = tokio::spawn(async move {
            while let Some(m) = outbox.recv().await {
                if send_msg(&mut tx, &m).await.is_err() {
                    break;
                }
            }
        });
        let (frames, mut frame_rx) = mpsc::channel::<Vec<u8>>(4);
        let (v, o) = (video.clone(), out.clone());
        std::thread::spawn(move || video_thread(v, frames, o));
        let c = conn.clone();
        tokio::spawn(async move {
            let Ok(mut st) = c.open_uni().await else { return };
            let _ = st.set_priority(5);
            if st.write_all(&[VIDEO]).await.is_err() { return }
            while let Some(f) = frame_rx.recv().await {
                if send_block(&mut st, &f).await.is_err() { return }
            }
        });
        let sound_stop: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
        let sound = |on: bool| {
            let mut cur = sound_stop.lock().unwrap();
            if on == cur.is_some() { return }
            if let Some(stop) = cur.take() { stop.store(true, Relaxed); return }
            let stop = Arc::new(AtomicBool::new(false));
            *cur = Some(stop.clone());
            let (pcm, mut pcm_rx) = mpsc::channel::<Vec<u8>>(20);
            let sess = s.clone();
            // Checked for every piece, so taking the permission away works at once.
            std::thread::spawn(move || audio::record(stop, move |d| if sess.perms().audio { let _ = pcm.try_send(d); }));
            let c = conn.clone();
            tokio::spawn(async move {
                let Ok(mut st) = c.open_uni().await else { return };
                let _ = st.set_priority(7);
                if st.write_all(&[AUDIO]).await.is_err() { return }
                while let Some(d) = pcm_rx.recv().await {
                    if send_block(&mut st, &d).await.is_err() { return }
                }
            });
        };
        { let i = s.inner.lock().unwrap(); let on = i.audio; drop(i); sound(on); }

        let (me, c, sess, o) = (self.clone(), conn.clone(), s.clone(), out.clone());
        let streams = tokio::spawn(async move {
            while let Ok(mut r) = c.accept_uni().await {
                let (me, sess, o) = (me.clone(), sess.clone(), o.clone());
                tokio::spawn(async move {
                    let mut kind = [0];
                    if r.read_exact(&mut kind).await.is_err() { return }
                    let p = sess.perms();
                    let res = match kind[0] {
                        CLIP => {
                            let r = if p.clipboard { clip::receive(&mut r, p.files).await } else { Err(anyhow!("clipboard sharing is off")) };
                            let _ = o.send(ToViewer::ClipDone(*r.as_ref().unwrap_or(&0)));
                            r.map(drop)
                        }
                        FILE if p.files => sess.transfers.receive(r, false).await,
                        _ => { let _ = r.stop(VarInt::from_u32(1)); Ok(()) }
                    };
                    if let Err(e) = res { crate::log(&format!("incoming data: {e:#}")); }
                    (me.wake)();
                });
            }
        });

        let mut injector = Injector::default();
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        let mut admin_window = false;
        let mut beat = Instant::now();
        let result: Result<()> = async {
            loop {
                let m = tokio::select! {
                    m = rx.recv() => m.ok_or_else(|| anyhow!("connection closed"))?,
                    _ = tick.tick() => {
                        if !s.perms().control { injector.release_all(); }
                        if level >= 2 && beat.elapsed() >= Duration::from_secs(1) {
                            beat = Instant::now();
                            let _ = out.send(ToViewer::Alive);
                        }
                        let now = s.perms().control && crate::admin::blocks_input();
                        if now != admin_window {
                            admin_window = now;
                            if !now { injector.unstick(); }
                            if level >= 1 { s.send(ToViewer::AdminWindow(now)); }
                        }
                        continue;
                    }
                };
                match m {
                    ToHost::Input(ev) => {
                        let rect = *video.rect.lock().unwrap();
                        // Never without the bar that shows somebody is in control.
                        if s.perms().control && overlay::visible() && let Some(r) = rect {
                            injector.handle(ev, r);
                        } else {
                            injector.release_all();
                        }
                    }
                    ToHost::Release => injector.release_all(),
                    ToHost::Ack(n) => video.ack(n),
                    ToHost::KeyFrame => video.key.store(true, Relaxed),
                    ToHost::Display(d) => {
                        injector.release_all();
                        s.inner.lock().unwrap().display = Some(d.clone());
                        *video.display.lock().unwrap() = Some(d);
                    }
                    ToHost::Quality(q) => {
                        s.inner.lock().unwrap().quality = q;
                        *video.quality.lock().unwrap() = q;
                    }
                    ToHost::Audio(on) => {
                        s.inner.lock().unwrap().audio = on;
                        sound(on);
                    }
                    ToHost::Chat(t) => {
                        s.inner.lock().unwrap().chat.push((false, t.chars().take(4000).collect()));
                        // Only blinks: taking the focus would interrupt whoever is typing.
                        self.attention.store(true, Relaxed);
                        (self.wake)();
                    }
                    ToHost::Bye => return Ok(()),
                    ToHost::Hello { .. } | ToHost::Password(_) | ToHost::ClipDone(_) => {}
                }
            }
        }.await;

        drop(injector);
        video.stop.store(true, Relaxed);
        sound(false);
        streams.abort();
        if s.generation.load(Relaxed) != generation {
            return Ok(()); // a newer connection has taken over
        }
        let on_purpose = result.is_ok() || matches!(conn.close_reason(), Some(ConnectionError::ApplicationClosed(ref c)) if c.error_code == VarInt::from_u32(0))
            || matches!(conn.close_reason(), Some(ConnectionError::LocallyClosed));
        writer.abort();
        if on_purpose {
            conn.close(VarInt::from_u32(0), b"bye");
            self.sessions.lock().unwrap().retain(|x| x.id != s.id);
            self.changed();
        } else {
            crate::log(&format!("session interrupted, waiting for it to come back: {:?}", conn.close_reason()));
            conn.close(VarInt::from_u32(3), b"interrupted");
            {
                let mut i = s.inner.lock().unwrap();
                i.phase = Phase::Lost;
                i.out = None;
            }
            self.changed();
            tokio::spawn(async move {
                tokio::time::sleep(RESUME_FOR).await;
                if s.generation.load(Relaxed) == generation {
                    self.sessions.lock().unwrap().retain(|x| x.id != s.id);
                    self.changed();
                }
            });
        }
        Ok(())
    }
}

/// All reading happens in one task, so no message is ever cut in half.
fn reader(mut r: RecvStream) -> mpsc::Receiver<ToHost> {
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        while let Ok(m) = recv_msg::<ToHost>(&mut r).await {
            if tx.send(m).await.is_err() { break }
        }
    });
    rx
}

async fn refuse(conn: Connection, mut tx: SendStream, why: &str) -> Result<()> {
    let _ = send_msg(&mut tx, &ToViewer::Bye(why.into())).await;
    let _ = tx.finish();
    let _ = tokio::time::timeout(Duration::from_secs(3), tx.stopped()).await;
    conn.close(VarInt::from_u32(0), b"refused");
    Ok(())
}

// ---------------------------------------------------------------- picture
struct Video {
    stop: AtomicBool,
    key: AtomicBool,
    acked: AtomicU32,
    /// When each picture left, to measure how far behind the viewer is.
    sent: Mutex<(VecDeque<(u32, Instant)>, Vec<Duration>)>,
    display: Mutex<Option<String>>,
    quality: Mutex<Quality>,
    rect: Mutex<Option<Rect>>,
}
impl Video {
    fn ack(&self, n: u32) {
        self.acked.fetch_max(n, Relaxed);
        let mut s = self.sent.lock().unwrap();
        while let Some((seq, at)) = s.0.front().copied() && seq <= n {
            s.0.pop_front();
            if seq == n {
                s.1.push(at.elapsed());
            }
        }
    }
}

fn rect_of(d: &Display) -> Rect {
    Rect { x: d.x, y: d.y, w: d.width as i32, h: d.height as i32 }
}

fn limits(q: Quality) -> (u32, u32) {
    match q {
        Quality::Sharp => (50_000_000, 60),
        Quality::Balanced => (20_000_000, 60),
        Quality::Slow => (2_500_000, 20),
    }
}

/// Captures and encodes until told to stop. Anything that goes wrong with the screen
/// (new resolution, lock screen, UAC, driver restart) only leads to starting over.
fn video_thread(v: Arc<Video>, frames: mpsc::Sender<Vec<u8>>, out: mpsc::UnboundedSender<ToViewer>) {
    use windows::Win32::System::Power::*;
    codec::init_thread();
    // Keep the PC awake while somebody is using it from afar.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED); }
    let mut seq = 0u32;
    let mut hardware = true;
    let mut blocked = false;
    let mut known = (displays(), String::new());
    let mut fails = 0;
    while !v.stop.load(Relaxed) && !frames.is_closed() {
        let r = picture_loop(&v, &frames, &out, &mut seq, hardware, &mut blocked, &mut known);
        let Err(e) = r else { continue };
        fails += 1;
        if fails % 10 == 1 {
            crate::log(&format!("picture restarts: {e:#}"));
        }
        if e.is::<EncoderFailed>() && hardware {
            crate::log("falling back to the software encoder");
            hardware = false;
        }
        if !blocked && !v.stop.load(Relaxed) {
            blocked = true;
            let _ = out.send(ToViewer::Blocked(true));
        }
        std::thread::sleep(Duration::from_millis(250));
        let _ = frames.try_send(heartbeat());
    }
    unsafe { SetThreadExecutionState(ES_CONTINUOUS); }
}

#[derive(Debug)]
struct EncoderFailed(anyhow::Error);
impl std::fmt::Display for EncoderFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "encoder: {:#}", self.0)
    }
}
impl std::error::Error for EncoderFailed {}

fn heartbeat() -> Vec<u8> {
    vec![2, 0, 0, 0, 0, 0, 0, 0, 0]
}

fn picture_loop(v: &Video, frames: &mpsc::Sender<Vec<u8>>, out: &mpsc::UnboundedSender<ToViewer>, seq: &mut u32, hardware: bool, blocked: &mut bool, known: &mut (Vec<Display>, String)) -> Result<()> {
    let want = v.display.lock().unwrap().clone();
    let mut cap = Capture::open(want.as_deref())?;
    let now = (displays(), cap.display.id.clone());
    if *known != now {
        *known = now.clone();
        let _ = out.send(ToViewer::Displays { displays: now.0, display: now.1 });
    }
    *v.rect.lock().unwrap() = Some(rect_of(&cap.display));
    let mut quality = *v.quality.lock().unwrap();
    let (mut top, mut fps) = limits(quality);
    let mut rate = (top / 2).max(2_000_000).min(top);
    let mut enc = codec::Encoder::new(&cap.device, &cap.context, cap.width, cap.height, rate, hardware).map_err(EncoderFailed)?;
    crate::log(&format!("sending {}x{} with {}", cap.width, cap.height, enc.name));
    v.key.store(true, Relaxed);
    if std::mem::take(blocked) {
        let _ = out.send(ToViewer::Blocked(false));
    }

    let mut have_picture = false;
    // Repeats after the last change, during which the encoder sharpens the picture.
    let mut settle = 0;
    let (mut last, mut last_sent, mut last_rate) = (Instant::now() - Duration::from_secs(1), Instant::now(), Instant::now());
    let mut best = Duration::from_millis(500);
    let (mut shape, mut visible) = (None, true);
    loop {
        if v.stop.load(Relaxed) || frames.is_closed() {
            return Ok(());
        }
        #[cfg(feature = "testing")]
        while crate::testing::STALL.load(Relaxed) && !v.stop.load(Relaxed) { std::thread::sleep(Duration::from_millis(50)); }
        if let Some(w) = &*v.display.lock().unwrap() && *w != cap.display.id && known.0.iter().any(|d| d.id == *w) {
            return Ok(()); // switch screens: open again
        }
        let q = *v.quality.lock().unwrap();
        if q != quality {
            quality = q;
            (top, fps) = limits(q);
            rate = rate.clamp(1_000_000, top).max(top / 2);
            enc.set_bitrate(rate);
            settle = 20;
        }

        // Follow the connection: slow down when pictures queue up, speed up when they don't.
        let delays = std::mem::take(&mut v.sent.lock().unwrap().1);
        if let Some(least) = delays.iter().min() {
            best = best.min(*least).max(Duration::from_micros(500));
            let queued = delays.iter().sum::<Duration>() / delays.len() as u32;
            let queued = queued.saturating_sub(best);
            if queued > Duration::from_millis(120) && last_rate.elapsed() > Duration::from_millis(400) {
                rate = (rate as f64 * 0.7) as u32;
                last_rate = Instant::now();
                enc.set_bitrate(rate.max(500_000));
            } else if queued < Duration::from_millis(40) && rate < top && last_rate.elapsed() > Duration::from_millis(800) {
                rate = (rate as f64 * 1.15) as u32;
                last_rate = Instant::now();
                enc.set_bitrate(rate.min(top));
            }
            rate = rate.clamp(500_000, top);
        }
        if last_rate.elapsed() > Duration::from_secs(30) {
            best = Duration::from_millis(500); // the route may have changed
        }

        // Never let more than a fraction of a second pile up on the way.
        let in_flight = seq.saturating_sub(v.acked.load(Relaxed));
        let allowed = (best.as_millis() as u32 / 16 + 4).min(24);
        let too_many = in_flight > allowed;

        let changed = matches!(cap.grab(if settle > 0 || too_many { 5 } else { 60 })?, Grab::Frame);
        if cap.cursor != shape || cap.cursor_visible != visible {
            let new = (cap.cursor != shape).then(|| cap.cursor.clone()).flatten();
            let rgba = new.as_ref().map(|c| hex(&c.rgba)).unwrap_or_default();
            shape = cap.cursor.clone();
            visible = cap.cursor_visible;
            let _ = out.send(ToViewer::Cursor { shape: new, rgba, visible });
        }
        if changed {
            have_picture = true;
            settle = 20;
        }
        let key = v.key.load(Relaxed);
        if last_sent.elapsed() > Duration::from_secs(1) {
            last_sent = Instant::now();
            if frames.try_send(heartbeat()).is_err() && frames.is_closed() {
                return Ok(());
            }
        }
        if too_many || !have_picture || (settle == 0 && !key) {
            continue;
        }
        let gap = Duration::from_micros(1_000_000 / fps as u64);
        if let Some(wait) = gap.checked_sub(last.elapsed()) {
            std::thread::sleep(wait);
        }
        last = Instant::now();
        settle = settle.max(1) - 1;
        let picture = cap.nv12()?;
        v.key.store(false, Relaxed);
        for p in enc.encode(&picture, key).map_err(EncoderFailed)? {
            *seq += 1;
            let mut f = Vec::with_capacity(p.data.len() + 9);
            f.push(p.key as u8);
            f.extend(seq.to_be_bytes());
            f.extend((cap.width as u16).to_be_bytes());
            f.extend((cap.height as u16).to_be_bytes());
            f.extend(&p.data);
            v.sent.lock().unwrap().0.push_back((*seq, Instant::now()));
            if frames.blocking_send(f).is_err() {
                return Ok(());
            }
            last_sent = Instant::now();
        }
    }
}
