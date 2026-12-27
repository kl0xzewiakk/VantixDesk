//! Look and pieces shared by both windows.
use crate::files::{State, Transfers};
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Stroke, Theme, Ui};
use std::sync::Arc;

pub fn accent(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(47, 158, 147) } else { Color32::from_rgb(15, 118, 110) }
}
pub fn danger(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(240, 138, 128) } else { Color32::from_rgb(179, 38, 30) }
}

pub fn set_up(ctx: &egui::Context) {
    // Windows' own font: looks at home and has every European letter.
    let mut fonts = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    for (name, file, family) in [("segoe", "segoeui.ttf", FontFamily::Proportional), ("segoe-bold", "seguisb.ttf", FontFamily::Name("bold".into()))] {
        let list = fonts.families.entry(family).or_default();
        if let Ok(raw) = std::fs::read(dir.join(file)) {
            list.insert(0, name.into());
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(raw)));
        }
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.get_mut(&FontFamily::Name("bold".into())).unwrap().extend(fallback);
    ctx.set_fonts(fonts);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |s| {
            let dark = theme == Theme::Dark;
            let v = &mut s.visuals;
            let (bg, card, line, text) = if dark {
                (Color32::from_rgb(18, 22, 26), Color32::from_rgb(27, 33, 38), Color32::from_rgb(58, 69, 79), Color32::from_rgb(230, 236, 236))
            } else {
                (Color32::from_rgb(238, 242, 242), Color32::WHITE, Color32::from_rgb(200, 210, 210), Color32::from_rgb(22, 32, 31))
            };
            v.panel_fill = bg;
            v.window_fill = card;
            v.extreme_bg_color = card;
            v.override_text_color = Some(text);
            v.selection.bg_fill = if dark { Color32::from_rgb(28, 94, 88) } else { Color32::from_rgb(170, 220, 213) };
            v.selection.stroke = Stroke::new(1.0, text);
            for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.corner_radius = CornerRadius::same(6);
                w.weak_bg_fill = card;
                w.bg_fill = card;
                w.bg_stroke = Stroke::new(1.0, line);
                w.expansion = 0.0;
            }
            let hover = Stroke::new(1.0, Color32::from_rgb(47, 158, 147));
            v.widgets.hovered.bg_stroke = hover;
            v.widgets.active.bg_stroke = hover;
            s.spacing.button_padding = egui::vec2(12.0, 6.0);
            s.spacing.item_spacing = egui::vec2(8.0, 8.0);
            s.spacing.interact_size.y = 30.0;
            for (style, size) in [(egui::TextStyle::Body, 14.5), (egui::TextStyle::Button, 14.5), (egui::TextStyle::Small, 12.5)] {
                s.text_styles.insert(style, egui::FontId::proportional(size));
            }
        });
    }
}

pub fn bold(s: impl Into<String>, size: f32) -> RichText {
    RichText::new(s).family(FontFamily::Name("bold".into())).size(size)
}
pub fn muted(s: impl Into<String>) -> RichText {
    RichText::new(s).weak()
}
pub fn primary(ui: &mut Ui, text: &str) -> egui::Response {
    let c = accent(ui);
    ui.add(egui::Button::new(bold(text, 14.5).color(Color32::WHITE)).fill(c).stroke(Stroke::NONE))
}
pub fn danger_button(ui: &mut Ui, text: &str) -> egui::Response {
    let c = danger(ui);
    ui.button(RichText::new(text).color(c))
}
pub fn card<R>(ui: &mut Ui, border: bool, f: impl FnOnce(&mut Ui) -> R) -> R {
    let line = if border { Stroke::new(2.0, accent(ui)) } else { ui.visuals().widgets.inactive.bg_stroke };
    egui::Frame::new().fill(ui.visuals().window_fill).stroke(line).corner_radius(10).inner_margin(18).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), f).inner
    }).inner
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
                    ui.add(egui::ProgressBar::new(x.done as f32 / x.size.max(1) as f32).desired_height(6.0).fill(accent(ui)));
                    ui.horizontal(|ui| {
                        ui.small(format!("{} of {}", bytes(x.done), bytes(x.size)));
                        if ui.small_button("Cancel").clicked() { cancel = Some(x.id); }
                    });
                }
                State::Waiting => { ui.small("Waiting…"); }
                State::Done if x.incoming => { ui.small(muted("Saved in Downloads › VantixDesk")); }
                State::Done => { ui.small(muted("Sent")); }
                _ => { ui.small(RichText::new(format!("Not sent: {}", x.note)).color(danger(ui))); }
            }
        });
        ui.separator();
    }
    if let Some((id, yes)) = answer { t.answer(id, yes); }
    if let Some(id) = cancel { t.cancel(id); }
}

/// Returns the message when one was sent.
pub fn chat(ui: &mut Ui, lines: &[(bool, String)], draft: &mut String, peer: &str, height: f32) -> Option<String> {
    egui::ScrollArea::vertical().id_salt("chat").max_height(height).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
        for (mine, text) in lines {
            ui.small(muted(if *mine { "You" } else { peer }));
            ui.label(text);
        }
    });
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 74.0).max(60.0);
        let r = ui.add(egui::TextEdit::singleline(draft).hint_text("Write a message").desired_width(width).char_limit(4000).margin(egui::vec2(8.0, 6.0)));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if enter { r.request_focus(); }
        ((ui.button("Send").clicked() || enter) && !draft.trim().is_empty()).then(|| std::mem::take(draft).trim().to_string())
    }).inner
}

pub fn icon() -> egui::IconData {
    let (rgba, size) = icon_pixels(64);
    egui::IconData { rgba, width: size, height: size }
}
/// Two overlapping screens, drawn here so no image files are needed.
pub fn icon_pixels(n: u32) -> (Vec<u8>, u32) {
    let inside = |x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32| {
        let (dx, dy) = ((x - cx).abs() - hw + r, (y - cy).abs() - hh + r);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) <= r
    };
    let colour = |x: f32, y: f32| -> Option<[f32; 3]> {
        if inside(x, y, 316., 312., 112., 84., 22.) { Some([255., 255., 255.]) }
        else if inside(x, y, 316., 312., 132., 104., 38.) { Some([15., 118., 110.]) }
        else if inside(x, y, 206., 206., 122., 92., 24.) { Some([153., 226., 213.]) }
        else if inside(x, y, 256., 256., 248., 248., 108.) { Some([15., 118., 110.]) }
        else { None }
    };
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n { for x in 0..n {
        let (mut c, mut a) = ([0f32; 3], 0f32);
        for j in 0..4 { for i in 0..4 {
            let at = |v: u32, k: i32| (v as f32 + (k as f32 + 0.5) / 4.0) * 512.0 / n as f32;
            if let Some(p) = colour(at(x, i), at(y, j)) { for k in 0..3 { c[k] += p[k]; } a += 1.0; }
        }}
        out.extend(c.map(|v| if a > 0.0 { (v / a) as u8 } else { 0 }));
        out.push((a / 16.0 * 255.0) as u8);
    }}
    (out, n)
}
