//! Look and pieces shared by both windows.
use crate::files::{State, Transfers};
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Stroke, Theme, Ui};
use std::sync::Arc;

pub fn accent(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(124, 92, 240) } else { Color32::from_rgb(109, 63, 224) }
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
                (Color32::from_rgb(18, 19, 27), Color32::from_rgb(27, 29, 40), Color32::from_rgb(61, 64, 84), Color32::from_rgb(233, 233, 242))
            } else {
                (Color32::from_rgb(241, 240, 248), Color32::WHITE, Color32::from_rgb(207, 204, 222), Color32::from_rgb(30, 27, 46))
            };
            v.panel_fill = bg;
            v.window_fill = card;
            v.extreme_bg_color = card;
            v.override_text_color = Some(text);
            v.selection.bg_fill = if dark { Color32::from_rgb(72, 56, 140) } else { Color32::from_rgb(214, 204, 252) };
            v.selection.stroke = Stroke::new(1.0, text);
            for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.corner_radius = CornerRadius::same(6);
                w.weak_bg_fill = card;
                w.bg_fill = card;
                w.bg_stroke = Stroke::new(1.0, line);
                w.expansion = 0.0;
            }
            let hover = Stroke::new(1.0, Color32::from_rgb(139, 108, 246));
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
