//! The main window: this PC's address, connecting, requests and settings.
use crate::config::{self, Config};
use crate::host::{Host, Phase, Session, Status};
use crate::net::{Perms, format_address, parse_address};
use crate::ui::{self, bold, muted};
use crate::{overlay, update};
use eframe::egui::{self, RichText, ViewportCommand, vec2};
use std::collections::HashMap;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, TrayIconBuilder, TrayIconEvent};

static SHOW: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);
/// Like QUIT, but a copy running as administrator is about to take over.
static RESTART: AtomicBool = AtomicBool::new(false);

pub fn run(hidden: bool, show_requested: impl Fn(Box<dyn Fn() + Send>)) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("VantixDesk").with_inner_size([860.0, 640.0]).with_min_inner_size([660.0, 480.0]).with_icon(ui::icon()).with_visible(!hidden).with_active(!hidden),
        ..Default::default()
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().on_thread_start(crate::net::quick_thread).build()?;
    let handle = rt.handle().clone();
    let r = eframe::run_native("VantixDesk", options, Box::new(move |cc| {
        ui::set_up(&cc.egui_ctx);
        let (a, b) = (cc.egui_ctx.clone(), cc.egui_ctx.clone());
        let show = move || {
            if crate::quiet() { return }
            SHOW.store(true, SeqCst); b.request_repaint(); };
        let host = Host::new(Config::load(), move || a.request_repaint(), show.clone());
        let h = host.clone();
        overlay::start(move || { let h = h.clone(); std::thread::spawn(move || h.end_all()); });
        handle.spawn(host.clone().run());
        show_requested(Box::new(show.clone()));

        let menu = Menu::new();
        let (open, stop, quit) = (MenuItem::new("Open VantixDesk", true, None), MenuItem::new("Disconnect everyone", true, None), MenuItem::new("Quit", true, None));
        menu.append_items(&[&open, &stop, &quit])?;
        let icon = ui::small_icon();
        let tray = TrayIconBuilder::new().with_tooltip("VantixDesk").with_menu(Box::new(menu)).with_menu_on_left_click(false).with_icon(tray_icon::Icon::from_rgba(icon.rgba, icon.width, icon.height)?);
        let tray = if crate::quiet() { None } else { Some(tray.build()?) };
        let (h, s, ctx) = (host.clone(), show.clone(), cc.egui_ctx.clone());
        let (open, stop, quit) = (open.id().clone(), stop.id().clone(), quit.id().clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if e.id == open { s() }
            else if e.id == stop { let h = h.clone(); std::thread::spawn(move || h.end_all()); }
            else if e.id == quit { QUIT.store(true, SeqCst); ctx.request_repaint(); }
        })));
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| if let TrayIconEvent::Click { button: MouseButton::Left, .. } = e { show() }));

        let updates = Arc::new(Updates { status: Mutex::new(if update::available() { update::Status::Idle } else { update::Status::Unavailable }), check: tokio::sync::Notify::new(), in_use: AtomicBool::new(true) });
        if update::available() { handle.spawn(updates.clone().run(host.clone())); }
        #[cfg(feature = "testing")]
        crate::testing::host(host.clone(), cc.egui_ctx.clone());
        Ok(Box::new(Home { host, updates, _tray: tray, to: String::new(), error: String::new(), page: Page::Home, children: vec![], drafts: HashMap::new(), asking: HashMap::new(), always: Default::default(), password: String::new(), note: String::new(), name: None, recents: config::recents(), copied: 0.0, visible: !hidden, startup: crate::startup::state(), startup_error: String::new(), focused: false, first: true, logo: ui::logo(&cc.egui_ctx) }))
    }));
    rt.shutdown_timeout(Duration::from_secs(1));
    r.map_err(|e| anyhow::anyhow!("the window could not be opened: {e}"))
}

struct Updates {
    status: Mutex<update::Status>,
    check: tokio::sync::Notify,
    /// Someone is using this copy: a session, or the window is in front.
    in_use: AtomicBool,
}
impl Updates {
    async fn run(self: Arc<Self>, host: Arc<Host>) {
        let set = |s: update::Status| { *self.status.lock().unwrap() = s; (host.wake)(); };
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut asked = false;
        loop {
            if (asked || host.config.lock().unwrap().auto_update) && let Some(ep) = host.endpoint.get() {
                set(update::Status::Checking);
                match update::fetch(ep).await {
                    Ok(None) => set(update::Status::Current),
                    Ok(Some(r)) => { set(update::Status::Ready(r.version)); break }
                    Err(e) => { crate::log(&format!("update: {e:#}")); set(update::Status::Failed) }
                }
            }
            asked = tokio::select! { _ = tokio::time::sleep(Duration::from_secs(3600)) => false, _ = self.check.notified() => true };
        }
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            (host.wake)(); // refreshes in_use, also while hidden
            tokio::time::sleep(Duration::from_millis(500)).await;
            if host.config.lock().unwrap().auto_update && !self.in_use.load(SeqCst) && !host.active() { INSTALL.store(true, SeqCst); (host.wake)(); }
        }
    }
}
static INSTALL: AtomicBool = AtomicBool::new(false);

#[derive(PartialEq)]
enum Page { Home, Settings }

struct Home {
    host: Arc<Host>,
    updates: Arc<Updates>,
    _tray: Option<tray_icon::TrayIcon>,
    to: String,
    error: String,
    page: Page,
    children: Vec<Child>,
    drafts: HashMap<u64, String>,
    asking: HashMap<u64, Perms>,
    always: std::collections::HashSet<u64>,
    password: String,
    note: String,
    name: Option<String>,
    recents: Vec<config::Recent>,
    copied: f64,
    visible: bool,
    startup: crate::startup::State,
    startup_error: String,
    focused: bool,
    first: bool,
    logo: egui::TextureHandle,
}

impl eframe::App for Home {
    /// Also runs while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        if SHOW.swap(false, SeqCst) {
            self.visible = true;
            for c in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus, ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical)] { ctx.send_viewport_cmd(c); }
        }
        if self.host.attention.swap(false, SeqCst) {
            if !self.visible { self.visible = true; ctx.send_viewport_cmd(ViewportCommand::Visible(true)); }
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        let front = self.visible && ctx.input(|i| i.viewport().focused.unwrap_or(false));
        self.updates.in_use.store(front || !self.children.is_empty() || self.host.active(), SeqCst);
        if INSTALL.swap(false, SeqCst) {
            match update::install(!self.visible) {
                Ok(()) => QUIT.store(true, SeqCst),
                Err(e) => { crate::log(&format!("installing the update: {e:#}")); *self.updates.status.lock().unwrap() = update::Status::Failed; }
            }
        }
        if RESTART.load(SeqCst) {
            let ids: Vec<u64> = self.host.sessions.lock().unwrap().iter().map(|s| s.id).collect();
            for id in ids { self.host.end(id, "VantixDesk is restarting there as administrator. Connect again in a few seconds."); }
            QUIT.store(true, SeqCst);
        }
        if QUIT.load(SeqCst) {
            crate::log("quitting");
            // Leave at once: closing a hidden window politely can wait for ever.
            self.host.end_all();
            std::thread::sleep(Duration::from_millis(400));
            std::process::exit(0);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.visible = false;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        // The window library shows every window after its first picture, even one that should start hidden.
        if std::mem::take(&mut self.first) && !self.visible { ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false)); }
        egui::Panel::top("head").show_separator_line(false).show(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(30.0, 30.0)));
                ui.label(bold("VantixDesk", 18.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(12.0);
                    let to = if self.page == Page::Home { "Settings" } else { "Back" };
                    if ui.button(to).clicked() {
                        self.page = if self.page == Page::Home { Page::Settings } else { Page::Home };
                        self.note.clear();
                        self.startup = crate::startup::state();
                    }
                    let (text, colour) = match *self.host.status.lock().unwrap() {
                        Status::Online => ("● Ready", ui::accent(ui)),
                        Status::Starting => ("● Connecting…", ui.visuals().weak_text_color()),
                        Status::Offline => ("● No internet connection. Trying again…", ui::danger(ui)),
                    };
                    ui.label(RichText::new(text).color(colour));
                });
            });
            ui.add_space(6.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| {
                    if let update::Status::Ready(v) = self.updates.status.lock().unwrap().clone() {
                        ui::card(ui, false, |ui| ui.horizontal(|ui| {
                            ui.label(format!("VantixDesk {v} is ready. It installs itself when nobody is using the app."));
                            if ui::primary(ui, "Restart now").clicked() { INSTALL.store(true, SeqCst); ui.ctx().request_repaint(); }
                        }));
                    }
                    let sessions = self.host.sessions.lock().unwrap().clone();
                    self.always.retain(|id| sessions.iter().any(|s| s.id == *id));
                    self.asking.retain(|id, _| sessions.iter().any(|s| s.id == *id));
                    self.drafts.retain(|id, _| sessions.iter().any(|s| s.id == *id));
                    for s in &sessions { ui.push_id(s.id, |ui| self.session(ui, s)); }
                    match self.page { Page::Home => self.home(ui), Page::Settings => self.settings(ui) }
                });
            });
        });
    }
}

fn perm_boxes(ui: &mut egui::Ui, p: &mut Perms) -> bool {
    let before = *p;
    egui::Grid::new("perms").num_columns(2).spacing([32.0, 4.0]).show(ui, |ui| {
        ui.checkbox(&mut p.control, "Use my mouse and keyboard");
        ui.checkbox(&mut p.clipboard, "Share what is copied");
        ui.end_row();
        ui.checkbox(&mut p.files, "Send files to this computer");
        ui.checkbox(&mut p.audio, "Hear this computer");
        ui.end_row();
    });
    before != *p
}

impl Home {
    fn connect(&mut self, address: Option<u64>) {
        self.error = match address {
            None => "An address has 10 digits.".into(),
            Some(a) if a == self.host.config.lock().unwrap().address => "That is this computer’s own address.".into(),
            Some(a) => match std::env::current_exe().and_then(|e| std::process::Command::new(e).args(["connect", &a.to_string()]).spawn()) {
                Ok(c) => { self.children.push(c); String::new() }
                Err(e) => format!("The session window didn’t open: {e}"),
            },
        };
    }

    fn session(&mut self, ui: &mut egui::Ui, s: &Arc<Session>) {
        let (phase, mut perms, chat) = { let i = s.inner.lock().unwrap(); (i.phase, i.perms, i.chat.clone()) };
        let end = |why: &'static str| { let (h, id) = (self.host.clone(), s.id); std::thread::spawn(move || h.end(id, why)); };
        ui::card(ui, phase == Phase::Asking, |ui| {
            if phase == Phase::Asking {
                ui.label(bold(format!("{} wants to connect", s.name), 18.0));
                ui.label(muted("They will see this screen. Names can be faked, so check that this is their address:"));
                ui.label(bold(format_address(s.address), 24.0));
                ui.label("They can only watch, unless you allow the mouse and keyboard here. You can change this at any time.");
                perm_boxes(ui, self.asking.entry(s.id).or_insert(Perms::WATCH));
                let mut always = self.always.contains(&s.id);
                if ui.checkbox(&mut always, "Always accept this computer, without asking").changed() {
                    if always { self.always.insert(s.id); } else { self.always.remove(&s.id); }
                }
                if always { ui.label(muted("It can then connect at any time with what is ticked above, also when nobody is here. Only for people you fully trust.")); }
                ui.horizontal(|ui| {
                    if ui::primary(ui, "Accept").clicked() {
                        let perms = self.asking[&s.id];
                        if self.always.contains(&s.id) { self.host.trust(s, Some(perms)); }
                        s.decide(Some(perms));
                    }
                    if ui.button("Decline").clicked() { s.decide(None); }
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.label(bold(if phase == Phase::Active { format!("{} is connected", s.name) } else { format!("{} lost the connection and may come back", s.name) }, 18.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if ui::danger_button(ui, "Disconnect").clicked() { end("The other side ended the session."); });
            });
            let mut always = self.host.trusts(s);
            if perm_boxes(ui, &mut perms) {
                s.set_perms(perms);
                if always { self.host.trust(s, Some(perms)); }
            }
            if ui.checkbox(&mut always, "Always accept this computer, without asking").on_hover_text("With the same permissions as now. You can change it here or in Settings.").changed() {
                self.host.trust(s, always.then_some(perms));
            }
            if perms.control && !crate::admin::is_admin() && crate::admin::available() {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Allow administrator windows").clicked() {
                        match crate::admin::restart() {
                            Ok(()) => RESTART.store(true, SeqCst),
                            Err(e) => self.error = format!("{e:#}"),
                        }
                    }
                    ui.label(muted("Task Manager and similar windows ignore them otherwise. VantixDesk restarts, and they have to connect again."));
                });
            }
            let draft = self.drafts.entry(s.id).or_default();
            if let Some(t) = ui::chat(ui, &chat, draft, &s.name, 140.0) { s.chat(t); }
            ui.horizontal(|ui| {
                if ui.button("Send file").clicked() && let Some(conn) = s.inner.lock().unwrap().conn.clone() {
                    let (t, rt) = (s.transfers.clone(), tokio::runtime::Builder::new_current_thread().enable_all().build());
                    std::thread::spawn(move || if let Ok(rt) = rt {
                        for p in rfd::FileDialog::new().set_title("Send files").pick_files().unwrap_or_default() { rt.block_on(t.send(conn.clone(), p)); }
                    });
                }
                if ui.button("Open received files").clicked() { crate::open_downloads(); }
            });
            ui::transfers(ui, &s.transfers, &s.name);
        });
        ui.add_space(4.0);
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        ui.columns(2, |c| {
            ui::card(&mut c[0], false, |ui| {
                ui.label(bold("This computer", 15.0));
                let (address, incoming) = { let c = self.host.config.lock().unwrap(); (c.address, c.allow_incoming) };
                let text = format_address(address);
                ui.label(bold(&text, 30.0));
                let now = ui.input(|i| i.time);
                if ui.button(if now < self.copied { "Copied" } else { "Copy address" }).clicked() {
                    ui.ctx().copy_text(text);
                    self.copied = now + 1.5;
                    ui.ctx().request_repaint_after(Duration::from_millis(1600));
                }
                ui.label(muted(if incoming { "Give this address to someone you trust so they can ask to connect." } else { "Incoming connections are turned off in Settings." }));
            });
            ui::card(&mut c[1], false, |ui| {
                ui.label(bold("Control another computer", 15.0));
                let r = ui.add(egui::TextEdit::singleline(&mut self.to).hint_text("Their address").font(egui::FontId::proportional(22.0)).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui::primary(ui, "Connect").clicked() || enter { let a = parse_address(&self.to); self.connect(a); }
                if !self.error.is_empty() { ui.label(RichText::new(&self.error).color(ui::danger(ui))); }
                else { ui.label(muted("They have to accept, unless they chose to always accept this computer or you know their access password.")); }
            });
        });
        // A session window may have added one since.
        let focused = ui.input(|i| i.focused);
        if focused != self.focused {
            self.focused = focused;
            self.recents = config::recents();
        }
        if !self.recents.is_empty() {
            ui.add_space(8.0);
            ui.label(bold("Recent", 15.0));
            let (mut go, mut forget) = (None, None);
            for r in &self.recents {
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(format!("{}    {}", r.name, format_address(r.address))).min_size(vec2(340.0, 34.0))).clicked() { go = Some(r.address); }
                    if ui.small_button("Forget").clicked() { forget = Some(r.address); }
                });
            }
            if go.is_some() { self.connect(go); }
            if let Some(a) = forget { self.recents.retain(|r| r.address != a); config::set_recents(&self.recents); }
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let mut c = self.host.config.lock().unwrap().clone();
        let mut changed = false;
        ui::card(ui, false, |ui| {
            ui.label(bold("This computer", 15.0));
            ui.horizontal(|ui| {
                ui.label("Name");
                let text = self.name.get_or_insert_with(|| c.name.clone());
                if ui.add(egui::TextEdit::singleline(text).char_limit(40).desired_width(260.0).margin(vec2(8.0, 6.0))).lost_focus() && !text.trim().is_empty() && *text != c.name { c.name = text.trim().into(); changed = true; }
            });
            changed |= ui.checkbox(&mut c.allow_incoming, "Let others ask to connect to this computer").changed();
            let before = self.startup;
            if before.admin || crate::admin::is_admin() || crate::admin::available() {
                ui.checkbox(&mut self.startup.admin, "Run as administrator, without asking each time");
                ui.label(muted("So that a remote mouse also works in Task Manager and similar windows. VantixDesk still opens only when you open it."));
            }
            ui.checkbox(&mut self.startup.start, "Start with Windows, in the background");
            if self.startup != before {
                self.startup_error.clear();
                if let Err(e) = crate::startup::set(self.startup) { self.startup_error = format!("{e:#}"); self.startup = before; }
            }
            if !self.startup_error.is_empty() { ui.label(RichText::new(&self.startup_error).color(ui::danger(ui))); }
        });
        ui::card(ui, false, |ui| {
            ui.label(bold("Accepted automatically", 15.0));
            if c.trusted.is_empty() {
                ui.label(muted("None. When someone connects, tick “Always accept this computer” to let them in without asking next time."));
            } else {
                ui.label(muted("These computers can connect at any time without someone accepting here."));
                let mut remove = None;
                for (i, t) in c.trusted.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("{}    {}    {}", t.name, format_address(t.address), if t.perms.control { "mouse and keyboard" } else { "watching only" }));
                        if ui.small_button("Remove").clicked() { remove = Some(i); }
                    });
                }
                if let Some(i) = remove { c.trusted.remove(i); changed = true; }
            }
        });
        ui::card(ui, false, |ui| {
            ui.label(bold("Access password", 15.0));
            ui.label(muted("Anyone with this password can connect to this computer without someone accepting here. Use at least 10 characters."));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.password).password(true).desired_width(260.0).margin(vec2(8.0, 6.0)));
                if ui.button(if c.password.is_some() { "Change" } else { "Set password" }).clicked() {
                    let r = self.host.config.lock().unwrap().set_password(&self.password);
                    self.note = match r { Ok(()) => { self.password.clear(); "Password saved.".into() } Err(e) => format!("{e:#}") };
                    c.password = self.host.config.lock().unwrap().password.clone();
                }
                if c.password.is_some() && ui.button("Remove").clicked() { c.password = None; changed = true; self.note = "Password removed.".into(); }
            });
            changed |= ui.checkbox(&mut c.password_control, "The password also allows using my mouse and keyboard").changed();
            if !self.note.is_empty() { ui.label(&self.note); }
        });
        ui::card(ui, false, |ui| {
            ui.label(bold("Updates", 15.0));
            let s = self.updates.status.lock().unwrap().clone();
            ui.add_enabled_ui(s != update::Status::Unavailable, |ui| {
                changed |= ui.checkbox(&mut c.auto_update, "Update VantixDesk automatically").changed();
                if ui.button("Check now").clicked() { self.updates.check.notify_one(); }
            });
            ui.label(muted(match s {
                update::Status::Unavailable => "This copy was not installed from a GitHub release, so it can’t update itself.".into(),
                update::Status::Idle => String::new(),
                update::Status::Checking => "Checking…".into(),
                update::Status::Current => "You have the newest version.".into(),
                update::Status::Ready(v) => format!("Version {v} is ready to install."),
                update::Status::Failed => "The last check didn’t work. It tries again later.".into(),
            }));
            ui.label(muted(format!("VantixDesk {}. Free software under the MIT licence.", update::VERSION)));
        });
        if changed {
            if let Err(e) = c.save() { self.note = format!("Settings can’t be saved: {e:#}"); }
            *self.host.config.lock().unwrap() = c;
        }
    }
}
