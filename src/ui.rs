//! Look and pieces shared by both windows.
use crate::files::{State, Transfers};
use eframe::egui::{self, FontTweak, epaint::text::VariationCoords, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Response, RichText, Role, Sense, Stroke, StrokeKind, Theme, Ui, WidgetInfo, WidgetText, pos2, vec2};
use std::sync::Arc;

/// The colours of vantixfps.pl/desk.
pub const INK: Color32 = Color32::from_rgb(7, 6, 12);
const CARD: Color32 = Color32::from_rgb(16, 14, 25);
const LINE: Color32 = Color32::from_rgb(38, 36, 47);
const MIST: Color32 = Color32::from_rgb(172, 167, 191);
const ACCENT: Color32 = Color32::from_rgb(109, 75, 255);
const ACCENT_HOVER: Color32 = Color32::from_rgb(125, 95, 255);
const FOCUS: Color32 = Color32::from_rgb(165, 150, 255);
pub const DANGER: Color32 = Color32::from_rgb(255, 138, 128);
pub const GOOD: Color32 = Color32::from_rgb(52, 211, 153);

/// Signs from the icon font that comes with Windows 10 and 11.
pub mod sign {
    pub const SETTINGS: &str = "\u{E713}";
    pub const BACK: &str = "\u{E72B}";
    pub const COPY: &str = "\u{E8C8}";
    pub const DONE: &str = "\u{E73E}";
    pub const CLOSE: &str = "\u{E711}";
    pub const FULL: &str = "\u{E740}";
    pub const WINDOW: &str = "\u{E73F}";
    pub const SOUND: &str = "\u{E767}";
    pub const MUTED: &str = "\u{E74F}";
    pub const KEYBOARD: &str = "\u{E765}";
    pub const CHAT: &str = "\u{E8BD}";
    pub const ATTACH: &str = "\u{E723}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const SEND: &str = "\u{E724}";
}
fn signs(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("signs".into()))
}

pub fn set_up(ctx: &egui::Context) {
    // The same font as on the page. Windows' own one fills in letters it doesn't have.
    let mut fonts = FontDefinitions::default();
    for (name, family, weight, width) in [("text", FontFamily::Proportional, 430.0, 100.0), ("bold", FontFamily::Name("bold".into()), 640.0, 100.0), ("wide", FontFamily::Name("wide".into()), 780.0, 116.0)] {
        let tweak = FontTweak { coords: VariationCoords::new([(b"wght", weight), (b"wdth", width)]), ..Default::default() };
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(include_bytes!("../assets/Archivo.ttf")).tweak(tweak)));
        fonts.families.entry(family).or_default().insert(0, name.into());
    }
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    for (name, file, family) in [("segoe", "segoeui.ttf", FontFamily::Proportional), ("segoe-bold", "seguisb.ttf", FontFamily::Name("bold".into())), ("segoe-bold", "seguisb.ttf", FontFamily::Name("wide".into())), ("signs-11", "SegoeIcons.ttf", FontFamily::Name("signs".into())), ("signs-10", "segmdl2.ttf", FontFamily::Name("signs".into()))] {
        let list = fonts.families.entry(family.clone()).or_default();
        if let Ok(raw) = std::fs::read(dir.join(file)) {
            list.insert(if family == FontFamily::Name("signs".into()) { list.len() } else { 1 }, name.into());
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(raw)));
        }
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for f in ["bold", "wide", "signs"] { fonts.families.get_mut(&FontFamily::Name(f.into())).unwrap().extend(fallback.clone()); }
    ctx.set_fonts(fonts);
    // Always dark, like the page, and so is the title bar.
    ctx.set_theme(Theme::Dark);
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
    ctx.style_mut_of(Theme::Dark, |s| {
        let v = &mut s.visuals;
        let c = Color32::from_rgb;
        v.panel_fill = INK;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(12);
        v.extreme_bg_color = INK;
        v.override_text_color = Some(c(236, 235, 244));
        v.weak_text_color = Some(MIST);
        v.selection.bg_fill = c(48, 36, 104);
        v.selection.stroke = Stroke::new(1.5, FOCUS);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        for (w, fill, line) in [(&mut v.widgets.inactive, c(31, 29, 41), c(49, 47, 60)), (&mut v.widgets.hovered, c(45, 43, 56), c(74, 72, 86)), (&mut v.widgets.active, c(45, 43, 56), FOCUS), (&mut v.widgets.open, c(45, 43, 56), c(74, 72, 86))] {
            w.corner_radius = CornerRadius::same(10);
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.expansion = 0.0;
        }
        s.spacing.button_padding = vec2(15.0, 7.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.interact_size.y = 34.0;
        for (style, size) in [(egui::TextStyle::Body, 14.5), (egui::TextStyle::Button, 14.5), (egui::TextStyle::Small, 13.0)] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
    });
}

/// The page's background: nearly black, with a purple light in the upper right.
pub fn backdrop(ui: &Ui) {
    let area = ui.ctx().content_rect();
    let (centre, radius) = (pos2(area.right() - area.width() * 0.2, area.top() + 40.0), (area.width() * 0.62).clamp(380.0, 720.0));
    let (rings, parts) = (20u32, 48u32);
    let mut m = egui::Mesh::default();
    for r in 0..=rings {
        let far = r as f32 / rings as f32;
        let colour = INK.lerp_to_gamma(ACCENT, 0.21 * (1.0 - far * far).powi(2));
        for i in 0..parts {
            let a = i as f32 / parts as f32 * std::f32::consts::TAU;
            m.colored_vertex(centre + radius * far * vec2(a.cos(), a.sin()), colour);
        }
    }
    for r in 0..rings {
        for i in 0..parts {
            let (a, b) = (r * parts + i, r * parts + (i + 1) % parts);
            m.add_triangle(a, b, a + parts);
            m.add_triangle(b, b + parts, a + parts);
        }
    }
    ui.painter().rect_filled(area, 0, INK);
    ui.painter().add(m);
}

/// The name as on the page: “Desk” runs from blue to purple.
pub fn name(ui: &mut Ui, size: f32) -> Response {
    let (blue, violet, pink) = (Color32::from_rgb(127, 178, 255), Color32::from_rgb(143, 123, 255), Color32::from_rgb(192, 139, 255));
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: &str, color| job.append(text, 0.0, egui::TextFormat { font_id: FontId::new(size, FontFamily::Name("wide".into())), color, extra_letter_spacing: -size * 0.02, ..Default::default() });
    add("Vantix", Color32::WHITE);
    for (letter, color) in [("D", blue.lerp_to_gamma(violet, 0.4)), ("e", violet), ("s", violet.lerp_to_gamma(pink, 0.5)), ("k", pink)] { add(letter, color); }
    ui.label(job)
}

pub fn bold(s: impl Into<String>, size: f32) -> RichText {
    RichText::new(s).family(FontFamily::Name("bold".into())).size(size)
}
pub fn muted(s: impl Into<String>) -> RichText {
    RichText::new(s).weak()
}
/// Wide and heavy, for headings and addresses.
pub fn title(s: impl Into<String>, size: f32) -> RichText {
    RichText::new(s).family(FontFamily::Name("wide".into())).size(size).color(Color32::WHITE).extra_letter_spacing(-size * 0.02)
}
/// The purple button with its light around it.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let light = ui.painter().add(egui::Shape::Noop);
    let r = ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for (w, fill, line) in [(&mut w.inactive, ACCENT, ACCENT), (&mut w.hovered, ACCENT_HOVER, ACCENT_HOVER), (&mut w.active, ACCENT_HOVER, Color32::WHITE)] {
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
        }
        ui.add(egui::Button::new(bold(text, 14.5).color(Color32::WHITE)).min_size(vec2(0.0, 36.0)))
    }).inner;
    if ui.is_enabled() {
        let t = ui.ctx().animate_bool_responsive(r.id.with("light"), r.hovered());
        let shadow = egui::Shadow { offset: [0, 5], blur: 22, spread: 0, color: ACCENT.gamma_multiply(egui::lerp(0.4..=0.75, t)) };
        ui.painter().set(light, shadow.as_shape(r.rect, 10));
        let y = r.rect.top() + 1.0;
        ui.painter().line_segment([pos2(r.rect.left() + 9.0, y), pos2(r.rect.right() - 9.0, y)], Stroke::new(1.0, Color32::from_white_alpha(60)));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}
pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    ui.button(RichText::new(text).color(DANGER))
}
pub fn card<R>(ui: &mut Ui, border: bool, f: impl FnOnce(&mut Ui) -> R) -> R {
    let line = if border { Stroke::new(1.5, ACCENT_HOVER) } else { ui.visuals().widgets.noninteractive.bg_stroke };
    egui::Frame::new().fill(ui.visuals().window_fill).stroke(line).corner_radius(16).inner_margin(20).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), f).inner
    }).inner
}
/// A small heading with a card below it.
pub fn section<R>(ui: &mut Ui, title: &str, f: impl FnOnce(&mut Ui) -> R) -> R {
    heading(ui, title);
    let r = card(ui, false, f);
    ui.add_space(18.0);
    r
}
pub fn heading(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(self::title(title, 17.0));
    });
}
/// Keeps lines short in a wide window.
pub fn column<R>(ui: &mut Ui, f: impl FnOnce(&mut Ui) -> R) -> R {
    let all = ui.available_rect_before_wrap();
    let width = (all.width() - 48.0).min(780.0);
    let left = all.left() + (all.width() - width) / 2.0;
    ui.scope_builder(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(pos2(left, all.top()), pos2(left + width, all.bottom()))), f).inner
}
pub fn divider(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0, ui.visuals().widgets.noninteractive.bg_stroke.color);
}

/// A line of text with a switch at the end. The whole line can be clicked.
pub fn switch(ui: &mut Ui, on: &mut bool, title: &str, hint: &str) -> Response {
    let (width, track) = (ui.available_width(), vec2(38.0, 22.0));
    let wrap = Some(egui::TextWrapMode::Wrap);
    let room = (width - track.x - 14.0).max(40.0);
    let text = WidgetText::from(title).into_galley(ui, wrap, room, egui::TextStyle::Body);
    let hint = (!hint.is_empty()).then(|| WidgetText::from(muted(hint)).into_galley(ui, wrap, room, egui::TextStyle::Small));
    let lines = text.size().y + hint.as_ref().map_or(0.0, |h| h.size().y + 2.0);
    let (rect, mut r) = ui.allocate_exact_size(vec2(width, lines.max(track.y) + 6.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(Role::Switch, ui.is_enabled(), *on, title));
    let (color, p) = (ui.visuals().text_color(), ui.painter());
    let mut at = pos2(rect.left(), rect.center().y - lines / 2.0);
    let height = text.size().y;
    p.galley(at, text, color);
    at.y += height + 2.0;
    if let Some(h) = hint { p.galley(at, h, color); }
    let t = ui.ctx().animate_bool_responsive(r.id, *on);
    let track = egui::Rect::from_center_size(pos2(rect.right() - track.x / 2.0, rect.center().y), track);
    p.rect_filled(track, 11, Color32::from_rgb(58, 53, 83).lerp_to_gamma(ACCENT, t));
    p.circle_filled(pos2(egui::lerp(track.left() + 11.0..=track.right() - 11.0, t), track.center().y), 8.0, Color32::WHITE);
    if r.has_focus() { p.rect_stroke(track.expand(2.0), 13, ui.visuals().selection.stroke, StrokeKind::Outside); }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Only a sign; `tip` says what it does.
pub fn icon_button(ui: &mut Ui, sign: &str, tip: &str, selected: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tip));
    let v = ui.visuals();
    if selected { ui.painter().rect_filled(rect, 8, v.selection.bg_fill); }
    else if r.hovered() || r.has_focus() { ui.painter().rect_filled(rect, 8, v.widgets.hovered.bg_fill); }
    if r.has_focus() { ui.painter().rect_stroke(rect, 8, v.selection.stroke, StrokeKind::Inside); }
    let color = if selected || r.hovered() { v.text_color() } else { v.weak_text_color() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, sign, signs(15.0), color);
    r.on_hover_text(tip).on_disabled_hover_text(format!("{tip} (not allowed by the other side)"))
}
/// A computer in a list: first letter, name and a second line.
pub fn person(ui: &Ui, rect: egui::Rect, name: &str, detail: &str) {
    let (p, v) = (ui.painter(), ui.visuals());
    let c = pos2(rect.left() + 18.0, rect.center().y);
    p.circle_filled(c, 18.0, v.selection.bg_fill);
    let first = name.chars().find(|c| c.is_alphanumeric()).map_or("?".into(), |c| c.to_uppercase().to_string());
    p.text(c, Align2::CENTER_CENTER, first, FontId::new(15.0, FontFamily::Name("bold".into())), v.text_color());
    let clip = p.with_clip_rect(rect.intersect(p.clip_rect()));
    clip.text(pos2(c.x + 30.0, c.y - 1.0), Align2::LEFT_BOTTOM, name, FontId::new(14.5, FontFamily::Name("bold".into())), v.text_color());
    clip.text(pos2(c.x + 30.0, c.y + 1.0), Align2::LEFT_TOP, detail, FontId::proportional(12.5), v.weak_text_color());
}
/// One line in a list, with a button to remove it. Returns (clicked, removed).
pub fn row(ui: &mut Ui, name: &str, detail: &str, remove: &str, click: bool) -> (bool, bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), if click { Sense::click() } else { Sense::hover() });
    if click {
        r.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("Connect to {name}, {detail}")));
        if r.contains_pointer() || r.has_focus() { ui.painter().rect_filled(rect, 10, ui.visuals().widgets.inactive.bg_fill); }
    }
    let inner = rect.shrink2(vec2(if click { 10.0 } else { 0.0 }, 0.0));
    let end = egui::Rect::from_center_size(pos2(inner.right() - 17.0, rect.center().y), vec2(34.0, 34.0));
    person(ui, inner.with_max_x(end.left() - 8.0), name, detail);
    let removed = icon_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(end)), sign::CLOSE, remove, false).clicked();
    if click { r.clone().on_hover_cursor(egui::CursorIcon::PointingHand); }
    (r.clicked(), removed)
}

pub fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1000.0 {
            return if unit == "B" || v >= 100.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") };
        }
        v /= 1000.0;
    }
    format!("{v:.1} TB")
}

pub fn transfers(ui: &mut Ui, t: &Transfers, peer: &str) {
    let (mut answer, mut cancel) = (None, None);
    for x in t.list.lock().unwrap().iter() {
        ui.push_id(x.id, |ui| {
            if x.state == State::Asking {
                ui.label(format!("{peer} wants to send you “{}” ({}).", x.name, bytes(x.size)));
                ui.horizontal(|ui| {
                    if primary(ui, "Save file").clicked() { answer = Some((x.id, true)); }
                    if ui.button("Decline").clicked() { answer = Some((x.id, false)); }
                });
                return;
            }
            ui.add(egui::Label::new(format!("{} {}", if x.incoming { "↓" } else { "↑" }, x.name)).truncate());
            match x.state {
                State::Running => {
                    ui.add(egui::ProgressBar::new(x.done as f32 / x.size.max(1) as f32).desired_height(6.0).fill(ACCENT));
                    ui.horizontal(|ui| {
                        ui.small(format!("{} of {}", bytes(x.done), bytes(x.size)));
                        if ui.small_button("Cancel").clicked() { cancel = Some(x.id); }
                    });
                }
                State::Waiting => { ui.small("Waiting…"); }
                State::Done if x.incoming => { ui.small(muted("Saved in Downloads › VantixDesk")); }
                State::Done => { ui.small(muted("Sent")); }
                _ => { ui.small(RichText::new(format!("Not sent: {}", x.note)).color(DANGER)); }
            }
        });
        ui.add_space(4.0);
    }
    if let Some((id, yes)) = answer { t.answer(id, yes); }
    if let Some(id) = cancel { t.cancel(id); }
}

/// `buttons` go in front of the box. Returns the message when one was sent.
pub fn chat(ui: &mut Ui, lines: &[(bool, String)], draft: &mut String, peer: &str, height: f32, buttons: impl FnOnce(&mut Ui)) -> Option<String> {
    if !lines.is_empty() { egui::ScrollArea::vertical().id_salt("chat").max_height(height).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
        for (mine, text) in lines {
            let fill = if *mine { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_fill };
            ui.with_layout(egui::Layout::top_down(if *mine { egui::Align::Max } else { egui::Align::Min }), |ui| {
                ui.set_max_width(ui.available_width() - 8.0);
                egui::Frame::new().fill(fill).corner_radius(10).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| ui.label(text)).response.on_hover_text(if *mine { "You" } else { peer });
            });
        }
    }); }
    ui.horizontal(|ui| {
        buttons(ui);
        let width = (ui.available_width() - 42.0).max(60.0);
        let r = ui.add(field(draft, "Write a message").desired_width(width).char_limit(4000));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if enter { r.request_focus(); }
        ((icon_button(ui, sign::SEND, "Send", false).clicked() || enter) && !draft.trim().is_empty()).then(|| std::mem::take(draft).trim().to_string())
    }).inner
}
pub fn field<'a>(text: &'a mut String, hint: &str) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text).hint_text(hint).margin(vec2(10.0, 8.0)).align(Align2::LEFT_CENTER)
}

pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-64.png")).expect("a valid picture")
}
/// For the notification area.
pub fn small_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-32.png")).expect("a valid picture")
}
pub fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let i = icon();
    let image = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
    ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
}
