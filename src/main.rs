#![windows_subsystem = "windows"]
//! VantixDesk: remote desktop without accounts, licences or limits.
//!
//!   vantixdesk                    the main window
//!   vantixdesk --hidden           start in the background, next to the clock
//!   vantixdesk connect <address>  control another computer
mod admin;
mod app;
mod audio;
mod capture;
mod client;
mod clip;
mod codec;
mod config;
mod files;
mod host;
mod input;
mod net;
mod overlay;
mod startup;
#[cfg(feature = "testing")]
mod testing;
mod ui;
mod update;
mod viewer;

use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

pub use config::log;

/// Automatic tests keep their windows out of sight, so nobody closes them by accident.
pub fn quiet() -> bool {
    cfg!(feature = "testing") && std::env::var_os("VANTIXDESK_NO_HOOK").is_some()
}

pub fn open_downloads() {
    let dir = config::downloads();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::panic::set_hook(Box::new(|p| log(&format!("internal error: {p}"))));
    unsafe {
        // Real pixels everywhere, or clicks would land in the wrong place on scaled screens.
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = windows::Win32::Media::timeBeginPeriod(1);
    }
    let r = match args.first().map(String::as_str) {
        // Used by the updater to try out a download.
        Some("is-version") => std::process::exit(if args.get(1).is_some_and(|v| v == update::VERSION) { 0 } else { 1 }),
        Some("connect") => match net::parse_address(&args[1..].concat()) {
            Some(a) => viewer::run(a),
            None => Err(anyhow::anyhow!("Usage: vantixdesk connect <10-digit address>")),
        },
        // Started by the settings page, as administrator.
        Some("--startup") => startup::apply(startup::State { admin: args.get(1).is_some_and(|a| a.starts_with('1')), start: args.get(1).is_some_and(|a| a.ends_with('1')) }),
        None | Some("--hidden" | "--updated") => main_window(&args),
        Some(other) => Err(anyhow::anyhow!("Unknown option {other}.\n\nvantixdesk\nvantixdesk --hidden\nvantixdesk connect <address>")),
    };
    if let Err(e) = r {
        log(&format!("{e:#}"));
        let text = HSTRING::from(format!("{e:#}"));
        unsafe { MessageBoxW(None, &text, w!("VantixDesk"), MB_ICONERROR); }
        std::process::exit(1);
    }
}

fn main_window(args: &[String]) -> anyhow::Result<()> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    config::dir().hash(&mut h);
    let id = h.finish();
    let updated = args.iter().any(|a| a == "--updated");
    // One copy per user. A second one only brings the first to the front.
    let started = Instant::now();
    unsafe {
        let show = admin::shared(|sa| CreateEventW(sa, false, false, &HSTRING::from(format!("PeerDeskShow-{id:x}"))))?;
        // Runs as administrator if the person here agrees, or Task Manager and similar
        // windows would ignore a remote mouse. Not when started with Windows: no questions then.
        if args.is_empty() && !cfg!(feature = "testing") && GetLastError() != ERROR_ALREADY_EXISTS && !admin::is_admin() && admin::available() {
            // Without a question, if that was chosen in Settings.
            if startup::run_task() {
                SetEvent(show)?; // the new copy starts hidden, and finds this
                while started.elapsed() < Duration::from_secs(15) {
                    std::thread::sleep(Duration::from_millis(200));
                    if let Ok(m) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(format!("PeerDeskRunning-{id:x}"))) {
                        let _ = CloseHandle(m);
                        return Ok(());
                    }
                }
                let _ = ResetEvent(show);
                log("the task did not start VantixDesk");
            }
            match admin::restart() {
                Ok(()) => return Ok(()),
                Err(_) => log("running without administrator rights"),
            }
        }
        loop {
            let m = admin::shared(|sa| CreateMutexW(sa, false, &HSTRING::from(format!("PeerDeskRunning-{id:x}"))))?;
            if GetLastError() != ERROR_ALREADY_EXISTS { break } // held until the process ends
            let _ = CloseHandle(m);
            if !updated || started.elapsed() > Duration::from_secs(20) {
                SetEvent(show)?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100)); // the old version is closing
        }
        update::clean_up();
        if !cfg!(feature = "testing") { std::thread::spawn(startup::upgrade); }
        let show = show.0 as isize;
        app::run(args.iter().any(|a| a == "--hidden"), move |f| {
            std::thread::spawn(move || loop {
                if WaitForSingleObject(HANDLE(show as *mut _), INFINITE) != WAIT_OBJECT_0 { return }
                f();
            });
        })
    }
}
