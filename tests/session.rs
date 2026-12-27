//! Runs two real copies of VantixDesk against each other, over the real network.
//! Needs a desktop and an internet connection:
//!
//!     cargo test --features testing
//!
//! Mouse, keyboard and clipboard of this PC are left alone: the copies under test
//! write input down instead of sending it, and each has a clipboard of its own.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(h: *mut std::ffi::c_void) -> i32;
    fn NtResumeProcess(h: *mut std::ffi::c_void) -> i32;
}

struct App {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    dir: PathBuf,
}
impl App {
    fn start(args: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("vantixdesk-test-{}-{:?}", std::process::id(), Instant::now()).replace([' ', '{', '}', ':'], ""));
        std::fs::create_dir_all(&dir).unwrap();
        Self::start_in(args, dir)
    }
    fn start_in(args: &[&str], dir: PathBuf) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_vantixdesk"))
            .args(args)
            .env("VANTIXDESK_PROFILE", &dir)
            .env("VANTIXDESK_FAKE_CLIPBOARD", "1")
            .env("VANTIXDESK_DRY_INPUT", "1")
            .env("VANTIXDESK_NO_HOOK", "1")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().unwrap();
        Self { input: child.stdin.take().unwrap(), output: BufReader::new(child.stdout.take().unwrap()), child, dir }
    }
    /// Closes the program and opens it again with the same settings.
    fn reopen(&mut self, args: &[&str]) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let new = Self::start_in(args, self.dir.clone());
        let old = std::mem::replace(self, new);
        // Not dropped: that would delete the settings.
        std::mem::forget(old);
    }
    fn tell(&mut self, s: impl AsRef<str>) {
        if let Err(e) = writeln!(self.input, "{}", s.as_ref()) {
            panic!("{e}: exit {:?}\n{}", self.child.wait(), self.log());
        }
    }
    fn state(&mut self) -> Value {
        self.tell("state");
        let mut l = String::new();
        self.output.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap_or_else(|_| panic!("no answer: {l:?}\n{}", self.log()))
    }
    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log.txt")).unwrap_or_default()
    }
    fn until(&mut self, what: &str, secs: u64, f: impl Fn(&Value) -> bool) -> Value {
        let t = Instant::now();
        loop {
            let s = self.state();
            if f(&s) {
                println!("ok   {what} ({:.1} s)", t.elapsed().as_secs_f32());
                return s;
            }
            assert!(t.elapsed() < Duration::from_secs(secs), "{what}: not within {secs} s\n{s}\n{}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// Stops the program dead, like a PC that lost its network or went to sleep.
    fn freeze(&self, d: Duration) {
        unsafe {
            NtSuspendProcess(self.child.as_raw_handle());
            std::thread::sleep(d);
            NtResumeProcess(self.child.as_raw_handle());
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn host() -> (App, String) {
    let mut h = App::start(&["--hidden"]);
    let s = h.until("online", 40, |s| s["online"] == true);
    (h, s["address"].to_string())
}
fn pair() -> (App, App) {
    let (mut h, address) = host();
    let mut v = App::start(&["connect", &address]);
    let s = h.until("request arrives", 60, |s| s["sessions"][0]["phase"] == "Asking");
    assert_eq!(s["bar"], false);
    assert!(s["sessions"][0]["address"].to_string().len() == 10);
    assert_eq!(v.state()["frames"], 0, "nothing is shown before they accept");
    h.tell("accept");
    v.until("connected", 20, |s| s["phase"] == "Live");
    v.until("picture", 15, |s| s["frames"].as_u64() > Some(3));
    assert_eq!(h.state()["bar"], true);
    (h, v)
}
fn input(v: Value) -> String {
    format!("say {}", json!({ "Input": v }))
}
/// Collects what the host would have pressed until `last` shows up.
#[track_caller]
fn pressed(h: &mut App, last: &str) -> Vec<String> {
    let (mut all, t) = (vec![], Instant::now());
    loop {
        all.extend(h.state()["input"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()));
        if all.iter().any(|x| x == last) { return all }
        assert!(t.elapsed() < Duration::from_secs(10), "{last} never arrived: {all:?}\n{}\n{}", h.state(), h.log());
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn control_clipboard_files_chat() {
    let (mut h, mut v) = pair();

    v.tell(input(json!({ "Button": { "b": 0, "down": true, "x": 0.5, "y": 0.5 } })));
    v.tell(input(json!({ "Button": { "b": 0, "down": false, "x": 0.5, "y": 0.5 } })));
    v.tell(input(json!({ "Wheel": { "dx": 0, "dy": -120 } })));
    v.tell("key 57435 1"); // left Windows key
    v.tell("key 57435 0");
    let got = pressed(&mut h, "key 91 11");
    for want in ["mouse 0 0 0 2", "mouse 0 0 0 4", "mouse 0 0 -120 2048", "key 91 9"] {
        assert!(got.iter().any(|g| g == want), "{want} in {got:?}");
    }
    println!("ok   mouse, wheel and Windows key");

    // Copy here, paste there: the text must be there before the V is.
    for text in ["zażółć gęślą jaźń ✓ 😀\r\nsecond line".to_string(), "x".repeat(3_000_000)] {
        v.tell(format!("copy {}", json!(text)));
        for k in ["key 29 1", "key 47 1", "key 47 0", "key 29 0"] { v.tell(k); }
        let t = Instant::now();
        loop {
            let s = h.state();
            if s["input"].as_array().unwrap().iter().any(|k| k == "key 47 8") {
                assert_eq!(s["clip"]["text"], text, "V arrived before the text");
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(20));
        }
        println!("ok   paste of {} characters", text.chars().count());
    }
    h.tell("copy \"back to you ąęł\"");
    v.until("copy the other way", 10, |s| s["clip"]["text"] == "back to you ąęł");
    v.tell("copyimage 800");
    h.until("copied picture", 20, |s| s["clip"]["image"] == 40 + 800 * 800 * 4);
    h.tell("copyimage 500");
    v.until("copied picture back", 20, |s| s["clip"]["image"] == 40 + 500 * 500 * 4);

    let file = v.dir.join("raport żółty.bin");
    let data: Vec<u8> = (0..30_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(&file, &data).unwrap();
    v.tell(format!("copyfile {}", file.display()));
    let s = h.until("copied file", 40, |s| s["clip"]["files"][0].is_string());
    let there = PathBuf::from(s["clip"]["files"][0].as_str().unwrap());
    assert!(there.ends_with("raport żółty.bin") && std::fs::read(&there).unwrap() == data);
    let _ = std::fs::remove_dir_all(there.parent().unwrap());

    v.tell(format!("file {}", file.display()));
    h.until("file sent", 40, |s| s["sessions"][0]["transfers"][0][1] == "Done");
    assert!(std::fs::read(h.dir.join("downloads").join("raport żółty.bin")).unwrap() == data);
    h.tell(format!("file {}", file.display()));
    v.until("file offered back", 20, |s| s["transfers"][0][1] == "Asking");
    assert!(!v.dir.join("downloads").exists(), "nothing is written before a yes");
    v.tell("approve");
    v.until("file received back", 40, |s| s["transfers"][0][1] == "Done");
    assert!(std::fs::read(v.dir.join("downloads").join("raport żółty.bin")).unwrap() == data);

    v.tell("say {\"Chat\":\"hello\"}");
    h.until("chat", 10, |s| s["sessions"][0]["chat"][0] == json!([false, "hello"]));
    h.tell("chat hi");
    v.until("chat back", 10, |s| s["chat"][1] == json!([false, "hi"]));

    // Second screen, if there is one.
    let s = v.state();
    if let Some(d) = s["displays"].as_array().unwrap().iter().find(|d| d["id"] != s["display"]) {
        let (id, before) = (d["id"].clone(), s["frames"].as_u64());
        v.tell(format!("say {}", json!({ "Display": id })));
        v.until("other screen", 10, |s| s["display"] == id && s["frames"].as_u64() > before.map(|b| b + 3));
    }

    // Held keys are let go when control is taken away, and nothing more gets through.
    v.tell("key 42 1");
    pressed(&mut h, "key 42 8");
    h.tell("control 0");
    v.until("view only", 5, |s| s["control"] == false);
    let got = pressed(&mut h, "key 42 10"); // by itself, without further input
    v.tell("key 30 1");
    std::thread::sleep(Duration::from_millis(500));
    let more = h.state()["input"].to_string();
    assert!(!got.iter().any(|k| k.starts_with("key 30")) && !more.contains("key 30"), "input after control was withdrawn");
    h.tell("clipboard 0");
    std::thread::sleep(Duration::from_millis(500));
    v.tell("copy \"secret\"");
    std::thread::sleep(Duration::from_secs(2));
    assert_ne!(h.state()["clip"]["text"], "secret");
    println!("ok   permissions are enforced");

    h.tell("end");
    v.until("ended by the host", 10, |s| s["phase"].as_str().unwrap().starts_with("Ended"));
    h.until("bar gone", 5, |s| s["bar"] == false && s["sessions"] == json!([]));
}

#[test]
fn survives_lost_connections() {
    let (mut h, mut v) = pair();
    v.tell("key 42 1");
    pressed(&mut h, "key 42 8");
    v.tell("cut");
    v.until("back after a cut", 20, |s| s["phase"] == "Live" && s["reconnects"] == 1);
    pressed(&mut h, "key 42 10"); // Shift doesn't stay stuck

    println!("     viewer without network for 20 s");
    let before = v.state()["frames"].as_u64().unwrap();
    v.freeze(Duration::from_secs(20));
    v.until("viewer comes back", 25, |s| s["phase"] == "Live" && s["frames"].as_u64() > Some(before + 3));
    println!("     host without network for 20 s");
    h.freeze(Duration::from_secs(20));
    let before = v.state()["frames"].as_u64().unwrap();
    v.until("host comes back", 25, |s| s["phase"] == "Live" && s["frames"].as_u64() > Some(before + 3));
    let s = h.state();
    assert_eq!(s["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(s["sessions"][0]["phase"], "Active");
    v.tell("key 30 1");
    pressed(&mut h, "key 30 8");
    println!("ok   keyboard works after reconnecting");
    v.until("picture runs again", 10, |s| s["frames"].as_u64() > Some(before + 3));
    v.tell("close"); // the window's X, while it is not visible
    h.until("viewer leaves", 10, |s| s["sessions"] == json!([]) && s["bar"] == false);
}

/// A benchmark can keep the graphics card from us for a long time. That must not end anything.
#[test]
fn stays_connected_while_the_host_is_overloaded() {
    let (mut h, mut v) = pair();
    h.tell("stall 1");
    v.until("viewer says it is busy", 12, |s| s["busy"] == true);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(22) {
        let s = v.state();
        assert!(s["phase"] == "Live" && s["reconnects"] == 0, "dropped after {:?}\n{s}\n{}", t.elapsed(), v.log());
        std::thread::sleep(Duration::from_millis(500));
    }
    v.tell("key 30 1");
    pressed(&mut h, "key 30 8");
    let before = v.state()["frames"].as_u64().unwrap();
    h.tell("stall 0");
    v.until("picture is back", 10, |s| s["busy"] == false && s["frames"].as_u64() > Some(before + 3));
    assert_eq!(v.state()["reconnects"], 0);
}

#[test]
fn always_accepted_computers() {
    let (mut h, mut v) = pair();
    let address = h.state()["address"].to_string();
    h.tell("trust 1");
    h.state();
    v.tell("quit");
    h.until("left", 10, |s| s["sessions"] == json!([]));
    v.reopen(&["connect", &address]);
    v.until("let in without asking", 60, |s| s["phase"] == "Live" && s["control"] == true);
    assert_eq!(h.state()["bar"], true, "the bar shows it all the same");

    let mut stranger = App::start(&["connect", &address]);
    h.until("someone else still has to ask", 60, |s| s["sessions"][1]["phase"] == "Asking");
    assert_eq!(stranger.state()["frames"], 0);
    h.tell("decline");
    stranger.until("declined", 10, |s| s["phase"].as_str().unwrap().contains("declined"));

    // The PC crashed or restarted: the session window gets back in by itself.
    h.reopen(&["--hidden"]);
    let before = v.state()["frames"].as_u64().unwrap();
    v.until("back after a restart there", 90, |s| s["phase"] == "Live" && s["frames"].as_u64() > Some(before + 3));
    h.until("connected again", 5, |s| s["sessions"][0]["phase"] == "Active");

    // But not when somebody there ended it, and not once it is off the list.
    h.tell("trust 0");
    h.tell("end");
    v.until("ended", 10, |s| s["phase"].as_str().unwrap().starts_with("Ended"));
    v.reopen(&["connect", &address]);
    h.until("has to ask again", 60, |s| s["sessions"][0]["phase"] == "Asking");
}

#[test]
fn password_and_refusal() {
    let (mut h, address) = host();
    let mut v = App::start(&["connect", &address]);
    h.until("request", 60, |s| s["sessions"][0]["phase"] == "Asking");
    h.tell("decline");
    v.until("declined", 10, |s| s["phase"].as_str().unwrap().contains("declined"));
    drop(v);

    h.tell("password correct horse battery");
    let mut v = App::start(&["connect", &address]);
    v.until("password accepted as a way in", 60, |s| s["phase"] == "Waiting { password: true }");
    v.tell("say {\"Password\":\"wrong\"}");
    v.until("wrong password", 10, |s| s["wrong"] == false);
    v.tell("say {\"Password\":\"correct horse battery\"}");
    v.until("right password", 10, |s| s["phase"] == "Live");
    assert_eq!(v.state()["control"], false, "the password alone only lets them watch");
    v.tell("quit");
    h.until("left", 10, |s| s["sessions"] == json!([]));

    let mut v = App::start(&["connect", &address]);
    v.until("waiting", 60, |s| s["phase"] == "Waiting { password: true }");
    for _ in 0..5 { v.tell("say {\"Password\":\"guess\"}"); }
    v.until("locked out", 15, |s| s["wrong"] == true);
    v.tell("say {\"Password\":\"correct horse battery\"}");
    std::thread::sleep(Duration::from_secs(1));
    assert_ne!(v.state()["phase"], "Live", "locked out means locked out");

    let mut v = App::start(&["connect", "1000000001"]);
    v.until("unknown address", 60, |s| s["phase"].as_str().unwrap().contains("No computer"));
}

#[test]
fn address_and_recent_survive_a_restart() {
    let (mut h, address) = host();
    let mut v = App::start(&["connect", &address]);
    h.until("request", 60, |s| s["sessions"][0]["phase"] == "Asking");
    h.tell("accept default");
    v.until("connected, watching only", 10, |s| s["phase"] == "Live" && s["frames"].as_u64() > Some(3));
    assert_eq!(v.state()["control"], false);
    // Even a tampered viewer that sends input anyway must get nowhere.
    v.tell("key 30 1");
    v.tell(input(json!({ "Button": { "b": 0, "down": true, "x": 0.5, "y": 0.5 } })));
    v.tell(input(json!({ "Move": { "x": 0.2, "y": 0.2 } })));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(h.state()["input"], json!([]), "a visitor used the mouse or keyboard without permission");
    h.tell("control 1");
    v.until("control allowed later", 5, |s| s["control"] == true);
    v.tell("key 30 1");
    pressed(&mut h, "key 30 8");

    // The same address after closing and opening, three times, and with a damaged file.
    for round in 0..4 {
        if round == 3 { std::fs::write(h.dir.join("config.json"), b"{ half a fi").unwrap(); }
        h.reopen(&["--hidden"]);
        assert_eq!(h.state()["address"].to_string(), address, "the address changed");
    }
    println!("ok   address stays the same");
    h.until("online again", 40, |s| s["online"] == true);

    // The other PC remembers it, and the address still leads there.
    v.reopen(&["--hidden"]);
    let s = v.state();
    assert_eq!(s["recent"][0]["address"].to_string(), address);
    assert_eq!(s["recent"].as_array().unwrap().len(), 1);
    v.reopen(&["connect", &address]);
    h.until("request after both restarted", 60, |s| s["sessions"][0]["phase"] == "Asking");
}

/// A long session: VANTIXDESK_SOAK=minutes. Checks that it never drops and memory stays flat.
#[test]
fn soak() {
    let Some(minutes) = std::env::var("VANTIXDESK_SOAK").ok().and_then(|m| m.parse::<u64>().ok()) else { return };
    let (mut h, mut v) = pair();
    std::thread::sleep(Duration::from_secs(30));
    let (m0, n0) = (h.state()["memory"].as_u64().unwrap(), v.state()["memory"].as_u64().unwrap());
    let t = Instant::now();
    let mut i = 0;
    while t.elapsed() < Duration::from_secs(minutes * 60) {
        i += 1;
        v.tell(input(json!({ "Move": { "x": (i % 100) as f32 / 100.0, "y": 0.5 } })));
        v.tell(format!("copy {}", json!(format!("copy number {i}"))));
        std::thread::sleep(Duration::from_secs(5));
        let s = v.state();
        assert!(s["phase"] == "Live" && s["reconnects"] == 0, "dropped after {:?}\n{s}\nviewer: {}\nhost: {}", t.elapsed(), v.log(), h.log());
        assert_eq!(h.state()["clip"]["text"], format!("copy number {i}"));
        if i % 12 == 0 { println!("{:.0} min: {} | memory {} + {} MB", t.elapsed().as_secs_f32() / 60.0, s["stats"], h.state()["memory"], s["memory"]); }
    }
    let (m1, n1) = (h.state()["memory"].as_u64().unwrap(), v.state()["memory"].as_u64().unwrap());
    println!("memory: host {m0} -> {m1} MB, viewer {n0} -> {n1} MB");
    assert!(m1 < m0 + 80 && n1 < n0 + 80, "memory grows");
}
