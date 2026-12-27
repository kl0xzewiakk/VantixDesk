//! The session window. It runs as its own process, so nothing that happens in it can
//! disturb the main app or other sessions.
use crate::client::{Client, Command, Phase};
use crate::input::{self, CATCH_KEYS, SEVERAL_SCREENS, SWITCH_SCREEN, TOGGLE_FULLSCREEN};
use crate::net::{Input, Quality, ToHost};
use crate::ui::{self, bold, muted, sign, title};
use eframe::egui::{self, Align2, Color32, PointerButton, Rect, RichText, ViewportCommand, pos2, vec2};
use eframe::glow::{self, HasContext};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn run(address: u64) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("VantixDesk").with_inner_size([1280.0, 800.0]).with_min_inner_size([760.0, 460.0]).with_icon(ui::icon()).with_drag_and_drop(true).with_visible(!crate::quiet()),
        ..Default::default()
    };
    eframe::run_native("VantixDesk session", options, Box::new(move |cc| {
        ui::set_up(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let client = Client::start(address, move || ctx.request_repaint());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = cc.egui_ctx.clone();
        input::start_hook(tx, move || ctx.request_repaint());
        let c = client.clone();
        std::thread::spawn(move || while let Some((scan, down)) = rx.blocking_recv() {
            let _ = c.commands.send(Command::Key(scan, down));
        });
        #[cfg(feature = "testing")]
        crate::testing::viewer(client.clone(), cc.egui_ctx.clone());
        let gl = cc.gl.clone().ok_or("no OpenGL")?;
        let screen = Screen::new(&gl).map_err(|e| e.to_string())?;
        Ok(Box::new(Window { client, screen: Arc::new(Mutex::new(screen)), cursor: None, focus: true, side: false, full: false, bar_until: 0.0, actual: false, draft: String::new(), password: String::new(), seen: (0, 0), pressed: vec![], title: String::new(), first: true, switched: -9.0, logo: ui::logo(&cc.egui_ctx) }))
    })).map_err(|e| anyhow::anyhow!("the window could not be opened: {e}"))
}

struct Window {
    client: Arc<Client>,
    screen: Arc<Mutex<Screen>>,
    cursor: Option<(egui::TextureHandle, egui::Vec2, egui::Vec2)>,
    /// The remote picture, not a box in this window, gets the keyboard.
    focus: bool,
    side: bool,
    full: bool,
    bar_until: f64,
    actual: bool,
    draft: String,
    password: String,
    seen: (usize, usize),
    pressed: Vec<u8>,
    title: String,
    first: bool,
    /// When the screen was last switched, to show its number for a moment.
    switched: f64,
    logo: egui::TextureHandle,
}

fn step(at: usize, by: i32, count: usize) -> usize {
    (at as i64 + by as i64).rem_euclid(count.max(1) as i64) as usize
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.first) && crate::quiet() { ctx.send_viewport_cmd(ViewportCommand::Visible(false)); }
        let phase = self.client.state.lock().unwrap().phase.clone();
        let name = self.client.state.lock().unwrap().name.clone();
        if name != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(format!("{name} – VantixDesk")));
            self.title = name;
        }
        if TOGGLE_FULLSCREEN.swap(false, Relaxed) {
            self.set_full(&ctx, !self.full);
        }
        match phase {
            Phase::Live | Phase::Reconnecting => self.live(ui, &ctx, phase == Phase::Reconnecting),
            other => {
                CATCH_KEYS.store(false, Relaxed);
                if self.full { self.set_full(&ctx, false); }
                ui::backdrop(ui);
                egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(16)).show(ui, |ui| self.message(ui, &ctx, other));
            }
        }
    }

    /// Also called when the window is closed while minimized, unlike ui.
    fn on_exit(&mut self, _: Option<&glow::Context>) {
        CATCH_KEYS.store(false, Relaxed);
        crate::log("session window closed");
        // Tell the other PC, or it would keep the session open for a while.
        let _ = self.client.commands.send(Command::Quit);
        let until = std::time::Instant::now() + Duration::from_millis(1500);
        while !self.client.done() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Window {
    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
        self.full = on;
        self.bar_until = ctx.input(|i| i.time) + 3.0;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
    }

    fn show_screen(&mut self, ctx: &egui::Context, pick: usize) {
        let id = {
            let mut s = self.client.state.lock().unwrap();
            let Some(id) = s.displays.get(pick).map(|d| d.id.clone()) else { return };
            if id == s.display { return }
            s.display = id.clone();
            id
        };
        self.client.say(ToHost::Display(id));
        self.switched = ctx.input(|i| i.time);
        ctx.request_repaint_after(Duration::from_millis(2100));
    }

    fn message(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, phase: Phase) {
        let address = crate::net::format_address(self.client.address);
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.24);
            ui.add(egui::Image::new(&self.logo).fit_to_exact_size(vec2(64.0, 64.0)));
            ui.add_space(14.0);
            match phase {
                Phase::Waiting { password } => {
                    ui.label(title("Waiting for them to accept", 26.0));
                    ui.label(muted(format!("Someone at {address} has to accept in VantixDesk.")));
                    ui.add_space(8.0);
                    ui.spinner();
                    if password {
                        ui.add_space(16.0);
                        ui.label(muted("Or use the access password of that computer:"));
                        let locked = self.client.state.lock().unwrap().password_error;
                        let r = ui.add(ui::field(&mut self.password, "Access password").password(true).desired_width(240.0));
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let go = ui.add_enabled_ui(locked != Some(true), |ui| ui::primary(ui, "Connect").clicked()).inner;
                        if (go || enter) && !self.password.is_empty() && locked != Some(true) {
                            self.client.state.lock().unwrap().password_error = None;
                            self.client.say(ToHost::Password(std::mem::take(&mut self.password)));
                        }
                        if let Some(locked) = locked {
                            ui.label(RichText::new(if locked { "Too many wrong passwords. Wait 10 minutes, or ask them to accept." } else { "Wrong password." }).color(ui::DANGER));
                        }
                    }
                }
                Phase::Ended(why) => {
                    ui.label(title("Not connected", 26.0));
                    ui.label(muted(why));
                    ui.add_space(12.0);
                    if ui::primary(ui, "Try again").clicked() {
                        let _ = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(["connect", &self.client.address.to_string()]).spawn());
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    if ui.button("Close").clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }
                }
                _ => {
                    ui.label(title(format!("Connecting to {address}"), 26.0));
                    ui.add_space(8.0);
                    ui.spinner();
                }
            }
        });
    }

    fn live(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, reconnecting: bool) {
        let (perms, blocked, admin, busy, copying, news) = {
            let mut s = self.client.state.lock().unwrap();
            if std::mem::take(&mut s.cursor_changed) && let Some(c) = &s.cursor {
                let image = egui::ColorImage::from_rgba_unmultiplied([c.width as usize, c.height as usize], &c.rgba);
                self.cursor = Some((ctx.load_texture("pointer", image, egui::TextureOptions::LINEAR), vec2(c.width as f32, c.height as f32), vec2(c.hot_x as f32, c.hot_y as f32)));
            }
            (s.perms, s.blocked, s.admin_window, s.busy, s.copying, (s.chat.iter().filter(|c| !c.0).count(), self.client.transfers.list.lock().unwrap().len()))
        };
        if news.0 > self.seen.0 || news.1 > self.seen.1 { self.side = true; }
        self.seen = news;

        let (count, at) = {
            let s = self.client.state.lock().unwrap();
            (s.displays.len(), s.displays.iter().position(|d| d.id == s.display).unwrap_or(0))
        };
        SEVERAL_SCREENS.store(count > 1, Relaxed);
        // When only watching, the keys arrive here instead of in the keyboard hook.
        let by = SWITCH_SCREEN.swap(0, Relaxed) + ctx.input(|i| i.events.iter().map(|e| match e {
            egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if modifiers.ctrl && modifiers.alt => match key { egui::Key::ArrowRight => 1, egui::Key::ArrowLeft => -1, _ => 0 },
            _ => 0,
        }).sum::<i32>());
        if by != 0 && count > 1 && !reconnecting { self.show_screen(ctx, step(at, by, count)); }

        // In full screen the toolbar appears when the mouse touches the top edge.
        let time = ctx.input(|i| i.time);
        if self.full && ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.y < if time < self.bar_until { 52.0 } else { 3.0 }) {
            self.bar_until = time + 0.6;
            ctx.request_repaint_after(Duration::from_millis(700));
        }
        let mut in_bar = false;
        if !self.full {
            egui::Panel::top("bar").show(ui, |ui| in_bar = self.toolbar(ui, ctx, perms));
        } else if time < self.bar_until {
            // Floats, so the picture underneath neither moves nor shrinks.
            let width = ctx.input(|i| i.content_rect().width());
            egui::Area::new(egui::Id::unique("floating bar")).order(egui::Order::Foreground).fixed_pos(pos2(0.0, 0.0)).show(ctx, |ui| {
                egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
                    ui.set_width(width - 16.0);
                    in_bar = self.toolbar(ui, ctx, perms);
                });
            });
            // An open menu keeps the bar.
            if in_bar { self.bar_until = time + 0.6; }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.side {
            let frame = egui::Frame::new().fill(ui.visuals().window_fill).inner_margin(egui::Margin::symmetric(14, 6));
            egui::Panel::right("side").resizable(false).exact_size(300.0).frame(frame).show(ui, |ui| self.side_panel(ui));
        }

        let picture = egui::CentralPanel::default().frame(egui::Frame::new().fill(ui::INK)).show(ui, |ui| {
            let area = ui.available_rect_before_wrap();
            if let Some(p) = self.client.picture.lock().unwrap().take() {
                self.screen.lock().unwrap().next = Some(p);
            }
            let (w, h) = { let s = self.screen.lock().unwrap(); s.next.as_ref().map(|p| (p.width, p.height)).unwrap_or(s.size) };
            if w == 0 {
                ui.put(area, egui::Spinner::new());
                return None;
            }
            let size = vec2(w as f32, h as f32) / ctx.pixels_per_point();
            let fit = (area.width() / size.x).min(area.height() / size.y);
            let k = if self.actual { 1.0 } else { fit };
            let mut rect = Rect::from_center_size(area.center(), size * k);
            // At actual size, the view follows the pointer when the picture doesn't fit.
            if self.actual && let Some(p) = ctx.input(|i| i.pointer.hover_pos()) {
                let slide = |a0: f32, a1: f32, len: f32, p: f32| if len > a1 - a0 { a0 - ((p - a0) / (a1 - a0)).clamp(0.0, 1.0) * (len - (a1 - a0)) } else { (a0 + a1 - len) / 2.0 };
                rect = Rect::from_min_size(pos2(slide(area.left(), area.right(), rect.width(), p.x), slide(area.top(), area.bottom(), rect.height(), p.y)), rect.size());
            }
            // Whole physical pixels, or sharp text would be smeared across two.
            let ppp = ctx.pixels_per_point();
            rect = Rect::from_min_max((rect.min * ppp).round() / ppp, (rect.max * ppp).round() / ppp);
            let screen = self.screen.clone();
            ui.painter().with_clip_rect(area).add(egui::PaintCallback {
                rect,
                callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, painter| screen.lock().unwrap().paint(painter.gl(), &info))),
            });
            Some((area, rect))
        }).inner;

        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if let Some((area, rect)) = picture {
            self.pointer(ui, ctx, area, rect, perms.control && !reconnecting, focused);
        }
        if ctx.memory(|m| m.focused()).is_some() { self.focus = false; }
        let catch = focused && self.focus && perms.control && !reconnecting && !in_bar;
        if CATCH_KEYS.swap(catch, Relaxed) && !catch {
            self.client.say(ToHost::Release);
            self.pressed.clear();
        }

        let note = if reconnecting { Some("Connection interrupted. Reconnecting…") }
            else if blocked { Some("Windows is not showing its screen right now (a security prompt or the lock screen).") }
            else if busy { Some("The other PC is very busy. Still connected; the picture comes back as soon as it can.") }
            else if admin && perms.control { Some("An administrator window, such as Task Manager, is in front there, so Windows blocks your mouse and keyboard.\nAsk them to close it, or to press \"Allow administrator windows\" in VantixDesk.") }
            else if copying { Some("Copying to the other PC…") } else { None };
        if let Some(n) = note {
            egui::Area::new(egui::Id::unique("note")).anchor(Align2::CENTER_TOP, vec2(0.0, 64.0)).interactable(false).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(n));
            });
        }
        if note.is_none() && count > 1 && time - self.switched < 2.0 {
            let at = { let s = self.client.state.lock().unwrap(); s.displays.iter().position(|d| d.id == s.display).unwrap_or(0) };
            egui::Area::new(egui::Id::unique("screen number")).anchor(Align2::CENTER_TOP, vec2(0.0, 64.0)).interactable(false).show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(bold(format!("Screen {} of {count}", at + 1), 18.0)));
            });
        }
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            if perms.files { let _ = self.client.commands.send(Command::File(f.path().to_path_buf())); }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, perms: crate::net::Perms) -> bool {
        let mut open = false;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let (displays, display, mut quality, audio, stats) = {
                let s = self.client.state.lock().unwrap();
                (s.displays.clone(), s.display.clone(), s.quality, s.audio, s.stats.clone())
            };
            ui.label(bold(&self.title, 14.5));
            ui.small(muted(stats));
            if !perms.control {
                egui::Frame::new().fill(ui.visuals().selection.bg_fill).corner_radius(8).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| ui.small("View only"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui::danger_button(ui, "Disconnect").clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }
                ui.add_space(4.0);
                if ui::icon_button(ui, if self.full { sign::WINDOW } else { sign::FULL }, if self.full { "Exit full screen (Ctrl+Alt+Enter)" } else { "Full screen (Ctrl+Alt+Enter)" }, false).clicked() { self.set_full(ctx, !self.full); self.focus = true; }
                let r = ui::icon_button(ui, sign::SETTINGS, "Picture", false);
                let before = quality;
                open |= egui::Popup::menu(&r).show(|ui| {
                    ui.set_min_width(170.0);
                    ui.small(muted("Quality"));
                    ui.selectable_value(&mut quality, Quality::Sharp, "Best quality");
                    ui.selectable_value(&mut quality, Quality::Balanced, "Balanced");
                    ui.selectable_value(&mut quality, Quality::Slow, "Slow network");
                    ui.separator();
                    ui.small(muted("Size"));
                    ui.selectable_value(&mut self.actual, false, "Fit window");
                    ui.selectable_value(&mut self.actual, true, "Actual size");
                }).is_some();
                if quality != before { self.client.say(ToHost::Quality(quality)); }
                if ui::icon_button(ui, sign::CHAT, "Chat and files", self.side).clicked() { self.side = !self.side; self.focus = !self.side; }
                if ui.add_enabled_ui(perms.files, |ui| ui::icon_button(ui, sign::ATTACH, "Send file", false).clicked()).inner {
                    let c = self.client.clone();
                    std::thread::spawn(move || for p in rfd::FileDialog::new().set_title("Send files").pick_files().unwrap_or_default() {
                        let _ = c.commands.send(Command::File(p));
                    });
                }
                let r = ui.add_enabled_ui(perms.control, |ui| ui::icon_button(ui, sign::KEYBOARD, "Send keys", false)).inner;
                open |= egui::Popup::menu(&r).show(|ui| {
                    ui.set_min_width(210.0);
                    for (label, keys) in [("Windows key", &[0xe05bu16][..]), ("Alt+Tab", &[0x38, 0x0f]), ("Alt+F4", &[0x38, 0x3e]), ("Show desktop (Win+D)", &[0xe05b, 0x20]), ("Task Manager (Ctrl+Shift+Esc)", &[0x1d, 0x2a, 0x01])] {
                        if ui.selectable_label(false, label).clicked() {
                            for k in keys { let _ = self.client.commands.send(Command::Key(*k, true)); }
                            for k in keys.iter().rev() { let _ = self.client.commands.send(Command::Key(*k, false)); }
                            ui.close();
                        }
                    }
                }).is_some();
                if ui.add_enabled_ui(perms.audio, |ui| ui::icon_button(ui, if audio { sign::SOUND } else { sign::MUTED }, if audio { "Mute" } else { "Hear sound" }, false).clicked()).inner { self.client.say(ToHost::Audio(!audio)); }
                if displays.len() > 1 {
                    ui.add_space(6.0);
                    let at = displays.iter().position(|d| d.id == display).unwrap_or(0);
                    // One click each. Laid out from the right, so the last one comes first.
                    for (i, d) in displays.iter().enumerate().rev() {
                        if ui.selectable_label(i == at, format!("{}", i + 1)).on_hover_text(format!("Screen {} ({}x{})\nCtrl+Alt+Left / Right", i + 1, d.width, d.height)).clicked() {
                            self.show_screen(ctx, i);
                            self.focus = true;
                        }
                    }
                    ui.small(muted("Screen"));
                }
            });
        });
        open
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(bold("Files", 15.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if ui::icon_button(ui, sign::FOLDER, "Open received files", false).clicked() { crate::open_downloads(); });
        });
        let half = ui.available_height() * 0.45;
        egui::ScrollArea::vertical().id_salt("files").max_height(half).show(ui, |ui| ui::transfers(ui, &self.client.transfers, &self.title));
        ui.label(muted("Drop files on the picture to send them.").small());
        ui.separator();
        ui.label(bold("Chat", 15.0));
        let lines = self.client.state.lock().unwrap().chat.clone();
        let height = (ui.available_height() - 48.0).max(40.0);
        if let Some(t) = ui::chat(ui, &lines, &mut self.draft, &self.title, height, |_| {}) { self.client.say(ToHost::Chat(t)); }
    }

    fn pointer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, area: Rect, rect: Rect, control: bool, focused: bool) {
        let at = |p: egui::Pos2| ((p.x - rect.left()) / rect.width(), (p.y - rect.top()) / rect.height());
        let visible = rect.intersect(area);
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let over = hover.is_some_and(|p| visible.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l == ui.layer_id()));
        if !control { return }
        if over {
            // Draw the other PC's pointer at our own position: it moves without any delay.
            let shown = self.client.state.lock().unwrap().cursor_visible;
            match (&self.cursor, hover) {
                (Some((t, size, hot)), Some(p)) if shown => {
                    let k = 1.0 / ctx.pixels_per_point();
                    ctx.set_cursor_icon(egui::CursorIcon::None);
                    ui.painter().with_clip_rect(area).image(t.id(), Rect::from_min_size(p - *hot * k, *size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                _ => {}
            }
        }
        let mut moved = None;
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::PointerMoved(p) if focused && (over || !self.pressed.is_empty()) => moved = Some(at(p)),
                egui::Event::PointerButton { pos, button, pressed, .. } => {
                    let b = match button { PointerButton::Primary => 0, PointerButton::Secondary => 1, PointerButton::Middle => 2, PointerButton::Extra1 => 3, PointerButton::Extra2 => 4 };
                    let (x, y) = at(pos);
                    if pressed && over && visible.contains(pos) {
                        self.focus = true;
                        ctx.memory_mut(|m| if let Some(id) = m.focused() { m.surrender_focus(id) });
                        self.pressed.push(b);
                        moved = None;
                        self.client.say(ToHost::Input(Input::Button { b, down: true, x, y }));
                    } else if !pressed && let Some(i) = self.pressed.iter().position(|p| *p == b) {
                        self.pressed.remove(i);
                        moved = None;
                        self.client.say(ToHost::Input(Input::Button { b, down: false, x, y }));
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } if over => {
                    let k = match unit { egui::MouseWheelUnit::Line => 120.0, egui::MouseWheelUnit::Page => 960.0, egui::MouseWheelUnit::Point => 2.4 };
                    self.client.say(ToHost::Input(Input::Wheel { dx: -(delta.x * k) as i32, dy: (delta.y * k) as i32 }));
                }
                _ => {}
            }
        }
        if let Some((x, y)) = moved { self.client.say(ToHost::Input(Input::Move { x, y })); }
    }
}

// ---------------------------------------------------------------- drawing the picture
/// Uploads the decoded planes and converts them to RGB on the graphics card.
struct Screen {
    program: glow::Program,
    vao: glow::VertexArray,
    planes: [glow::Texture; 2],
    size: (u32, u32),
    scale: (f32, f32),
    next: Option<crate::codec::Picture>,
}

impl Screen {
    fn new(gl: &glow::Context) -> anyhow::Result<Self> {
        let vertex = "#version 330 core
            out vec2 uv; uniform vec2 scale;
            void main() { vec2 p = vec2(gl_VertexID & 1, gl_VertexID >> 1); uv = vec2(p.x, 1.0 - p.y) * scale; gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0); }";
        let fragment = "#version 330 core
            in vec2 uv; out vec4 color; uniform sampler2D luma; uniform sampler2D chroma;
            void main() {
                float y = (texture(luma, uv).r - 16.0 / 255.0) * 255.0 / 219.0;
                vec2 c = (texture(chroma, uv).rg - 128.0 / 255.0) * 255.0 / 224.0;
                color = vec4(clamp(vec3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x), 0.0, 1.0), 1.0);
            }";
        unsafe {
            let program = gl.create_program().map_err(anyhow::Error::msg)?;
            for (kind, source) in [(glow::VERTEX_SHADER, vertex), (glow::FRAGMENT_SHADER, fragment)] {
                let s = gl.create_shader(kind).map_err(anyhow::Error::msg)?;
                gl.shader_source(s, source);
                gl.compile_shader(s);
                anyhow::ensure!(gl.get_shader_compile_status(s), "shader: {}", gl.get_shader_info_log(s));
                gl.attach_shader(program, s);
            }
            gl.link_program(program);
            anyhow::ensure!(gl.get_program_link_status(program), "shader: {}", gl.get_program_info_log(program));
            let vao = gl.create_vertex_array().map_err(anyhow::Error::msg)?;
            let plane = || -> anyhow::Result<glow::Texture> {
                let t = gl.create_texture().map_err(anyhow::Error::msg)?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                for (k, v) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                // Slightly in favour of the sharper level when the window is smaller than the screen.
                gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_LOD_BIAS, -0.6);
                Ok(t)
            };
            let planes = [plane()?, plane()?];
            Ok(Self { program, vao, planes, size: (0, 0), scale: (1.0, 1.0), next: None })
        }
    }

    fn paint(&mut self, gl: &glow::Context, info: &egui::PaintCallbackInfo) {
        unsafe {
            if let Some(p) = self.next.take() {
                let (s, r) = (p.stride as i32, p.rows as i32);
                let (y, uv) = p.data.split_at((p.stride * p.rows) as usize);
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
                for (t, inner, w, h, format, data) in [(self.planes[0], glow::R8, s, r, glow::RED, y), (self.planes[1], glow::RG8, s / 2, r / 2, glow::RG, uv)] {
                    gl.bind_texture(glow::TEXTURE_2D, Some(t));
                    gl.tex_image_2d(glow::TEXTURE_2D, 0, inner as i32, w, h, 0, format, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
                    gl.generate_mipmap(glow::TEXTURE_2D);
                }
                self.size = (p.width, p.height);
                self.scale = (p.width as f32 / p.stride as f32, p.height as f32 / p.rows as f32);
            }
            let v = info.viewport_in_pixels();
            gl.viewport(v.left_px, v.from_bottom_px, v.width_px, v.height_px);
            gl.use_program(Some(self.program));
            gl.disable(glow::BLEND);
            gl.disable(glow::FRAMEBUFFER_SRGB);
            for (i, name) in ["luma", "chroma"].iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.planes[i]));
                gl.uniform_1_i32(gl.get_uniform_location(self.program, name).as_ref(), i as i32);
            }
            gl.uniform_2_f32(gl.get_uniform_location(self.program, "scale").as_ref(), self.scale.0, self.scale.1);
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.active_texture(glow::TEXTURE0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn screens_go_round() {
        assert_eq!(super::step(0, 1, 2), 1);
        assert_eq!(super::step(1, 1, 2), 0);
        assert_eq!(super::step(0, -1, 3), 2);
    }
}
