//! Remote control of the app itself for tests/session.rs. Only in builds made with
//! `--features testing`; never part of a release.
//! Commands arrive on stdin, one per line; answers are single JSON lines on stdout.
use crate::client::{Client, Command};
use crate::clip::{Clip, fake};
use crate::host::Host;
use crate::net::{Perms, ToHost};
use serde_json::json;
use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

/// Stands for a graphics card that is completely taken: no pictures, no signs of life from there.
pub static STALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opens the settings page.
pub static SETTINGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn lines(mut f: impl FnMut(&str, &str) + Send + 'static) {
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            let l = l.trim_start_matches('\u{feff}');
            let (cmd, rest) = l.split_once(' ').unwrap_or((l, ""));
            f(cmd, rest);
        }
        crate::log("end of test input");
        std::process::exit(0); // the test is gone
    });
}

pub fn viewer(c: Arc<Client>, ctx: eframe::egui::Context) {
    lines(move |cmd, rest| match cmd {
        "say" => c.say(serde_json::from_str::<ToHost>(rest).expect("message")),
        "key" => { let (s, d) = rest.split_once(' ').expect("key"); let _ = c.commands.send(Command::Key(s.parse().expect("scan"), d == "1")); }
        "file" => { let _ = c.commands.send(Command::File(rest.into())); }
        "cut" => { let _ = c.commands.send(Command::Cut); }
        "quit" => { let _ = c.commands.send(Command::Quit); }
        "approve" => { let ids: Vec<u64> = c.transfers.list.lock().unwrap().iter().map(|t| t.id).collect(); for i in ids { c.transfers.answer(i, true); } }
        "copy" | "copyfile" | "copyimage" => copy(cmd, rest),
        "shot" => shot(&ctx, rest),
        "light" => ctx.set_theme(eframe::egui::Theme::Light),
        "close" => ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close),
        "full" => { crate::input::TOGGLE_FULLSCREEN.store(true, Relaxed); ctx.request_repaint(); }
        "minimize" => ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Minimized(true)),
        "front" => ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus),
        "state" => {
            let s = c.state.lock().unwrap();
            let transfers: Vec<_> = c.transfers.list.lock().unwrap().iter().map(|t| json!([t.name, format!("{:?}", t.state), t.incoming])).collect();
            println!("{}", json!({
                "phase": format!("{:?}", s.phase), "name": s.name, "stats": s.stats, "displays": s.displays, "display": s.display,
                "control": s.perms.control, "chat": s.chat, "clip": clip_state(), "transfers": transfers, "wrong": s.password_error, "blocked": s.blocked, "admin": s.admin_window, "busy": s.busy, "cursor": s.cursor.is_some(),
                "frames": c.counters.frames.load(Relaxed), "sound": c.counters.sound.load(Relaxed), "reconnects": c.counters.reconnects.load(Relaxed),
                "memory": memory(), "catching": crate::input::CATCH_KEYS.load(Relaxed), "focused": ctx.input(|i| i.viewport().focused), "box": ctx.memory(|m| m.focused().is_some()),
            }));
        }
        _ => panic!("unknown command {cmd}"),
    });
}

pub fn host(h: Arc<Host>, ctx: eframe::egui::Context) {
    lines(move |cmd, rest| {
        let sessions = h.sessions.lock().unwrap().clone();
        match cmd {
            "accept" => for s in sessions { s.decide(Some(Perms { control: rest != "default", ..Perms::WATCH })); },
            "decline" => for s in sessions { s.decide(None); },
            "control" => for s in sessions { let mut p = s.inner.lock().unwrap().perms; p.control = rest == "1"; s.set_perms(p); },
            "clipboard" => for s in sessions { let mut p = s.inner.lock().unwrap().perms; p.clipboard = rest == "1"; s.set_perms(p); },
            "chat" => for s in sessions { s.chat(rest.into()); },
            "trust" => for s in sessions { let p = s.inner.lock().unwrap().perms; h.trust(&s, (rest == "1").then_some(p)); },
            "settings" => { SETTINGS.store(true, Relaxed); ctx.request_repaint(); }
            "light" => ctx.set_theme(eframe::egui::Theme::Light),
            "stall" => STALL.store(rest == "1", Relaxed),
            "end" => h.end_all(),
            "copy" | "copyfile" | "copyimage" => copy(cmd, rest),
            "shot" => shot(&ctx, rest),
            "passwordcontrol" => h.config.lock().unwrap().password_control = true,
            "password" => h.config.lock().unwrap().set_password(rest).expect("password"),
            "file" => for s in sessions {
                let conn = s.inner.lock().unwrap().conn.clone().expect("connected");
                let (t, p) = (s.transfers.clone(), rest.into());
                std::thread::spawn(move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(t.send(conn, p)));
            },
            "state" => {
                let list: Vec<_> = sessions.iter().map(|s| {
                    let i = s.inner.lock().unwrap();
                    let t: Vec<_> = s.transfers.list.lock().unwrap().iter().map(|t| json!([t.name, format!("{:?}", t.state), t.incoming])).collect();
                    json!({ "name": s.name, "address": s.address, "phase": format!("{:?}", i.phase), "chat": i.chat, "transfers": t })
                }).collect();
                println!("{}", json!({ "address": h.config.lock().unwrap().address, "recent": crate::config::recents(), "online": *h.status.lock().unwrap() == crate::host::Status::Online, "bar": crate::overlay::visible(), "clip": clip_state(), "input": std::mem::take(&mut *crate::input::DRY.lock().unwrap()), "sessions": list, "memory": memory() }));
            }
            _ => panic!("unknown command {cmd}"),
        }
    });
}

fn copy(cmd: &str, rest: &str) {
    let c = match cmd {
        "copy" => Clip::Text { text: serde_json::from_str(rest).expect("text"), html: vec![] },
        "copyfile" => Clip::Files(vec![rest.into()]),
        _ => Clip::Image(dib(rest.parse().expect("size"))),
    };
    if fake::on() { fake::write(c) } else { let old = crate::clip::sequence(); crate::clip::write_unmarked(&c).expect("clipboard"); assert_ne!(old, crate::clip::sequence()); }
}
fn clip_state() -> serde_json::Value {
    match crate::clip::read().ok().flatten() {
        Some(Clip::Text { text, .. }) => json!({ "text": text }),
        Some(Clip::Image(d)) => json!({ "image": d.len(), "sum": sum(&d) }),
        Some(Clip::Files(f)) => json!({ "files": f }),
        None => json!(null),
    }
}
fn sum(d: &[u8]) -> u64 {
    d.iter().fold(7u64, |a, b| a.wrapping_mul(31).wrapping_add(*b as u64))
}
/// A picture with noisy contents, `n` pixels wide and high.
fn dib(n: u32) -> Vec<u8> {
    let mut v = Vec::new();
    for x in [40, n, n] { v.extend(x.to_le_bytes()); }
    v.extend([1, 0, 32, 0]);
    v.extend([0; 24]);
    let mut x = 1u32;
    for _ in 0..n * n { x = x.wrapping_mul(48271); v.extend(x.to_le_bytes()); }
    v
}
/// Megabytes in use, to notice leaks.
fn memory() -> u64 {
    use windows::Win32::System::ProcessStatus::*;
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe { let _ = GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut m as *mut _ as *mut _, size_of_val(&m) as u32); }
    m.PrivateUsage as u64 / 1_000_000
}

/// Saves what the window shows as a BMP file.
fn shot(ctx: &eframe::egui::Context, path: &str) {
    let path = path.to_string();
    ctx.request_screenshot(move |i| {
        let (w, h) = (i.resolution()[0] as u32, i.resolution()[1] as u32);
        let mut v = b"BM".to_vec();
        for x in [54 + w * h * 4, 0, 54, 40, w, h.wrapping_neg(), 0x20_0001, 0, 0, 0, 0, 0, 0] { v.extend(x.to_le_bytes()); }
        for p in i.pixels() { v.extend([p.b(), p.g(), p.r(), 255]); }
        std::fs::write(path, v).expect("screenshot");
    });
    ctx.request_repaint();
}