//! Fenster: weißer Hintergrund, rechteckiger Raum, ein Punkt je Lautsprecher.
//! Grün = an diesem Ausgang kommt Ton an. Farblos = kein Ton.
use crate::kernel_card;
use crate::recorder::Recorder;
use crate::state::*;
use anyhow::{Result, anyhow};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Stroke, StrokeKind, Vec2};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const GREEN: Color32 = Color32::from_rgb(34, 197, 94);
const GREEN_DARK: Color32 = Color32::from_rgb(21, 128, 61);
const INK: Color32 = Color32::from_rgb(31, 41, 55);
const SOFT: Color32 = Color32::from_rgb(107, 114, 128);
const LINE: Color32 = Color32::from_rgb(156, 163, 175);
const RED: Color32 = Color32::from_rgb(185, 28, 28);
/// Kurze Impulse bleiben so lange sichtbar.
const HOLD: Duration = Duration::from_millis(90);

pub fn run(shared: Arc<Shared>) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MONK Interface")
            .with_app_id("monk-interface")
            .with_inner_size([1000.0, 720.0])
            .with_min_inner_size([680.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native("MONK Interface", options, Box::new(|cc| {
        cc.egui_ctx.set_theme(egui::Theme::Light);
        cc.egui_ctx.style_mut_of(egui::Theme::Light, |s| {
            s.visuals.panel_fill = Color32::WHITE;
            s.visuals.window_fill = Color32::WHITE;
            s.visuals.override_text_color = Some(INK);
            s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.5));
            s.spacing.item_spacing = Vec2::new(8.0, 7.0);
        });
        Ok(Box::new(App { shared, lit: [None; MAX_CH], recorder: None, notice: None, seen: 0 }))
    }))
    .map_err(|e| anyhow!("Fenster: {e}"))
}

struct App {
    shared: Arc<Shared>,
    lit: [Option<Instant>; MAX_CH],
    recorder: Option<Recorder>,
    notice: Option<(String, bool)>,
    seen: u64,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
        let meter = *lock(&self.shared.meter);
        if meter.sequence != self.seen {
            self.seen = meter.sequence;
            for c in 0..meter.channels {
                if meter.active(c) {
                    self.lit[c] = Some(Instant::now());
                }
            }
        }
        if self.recorder.as_ref().is_some_and(|r| r.epoch != self.shared.epoch.load(Relaxed)) {
            self.stop_recording("Aufnahme beendet, weil die Karte umgestellt wurde");
        }
        egui::Panel::right("einstellungen").resizable(false).exact_size(268.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.controls(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| self.room(ui, &meter));
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_recording("");
    }
}

impl App {
    fn room(&mut self, ui: &mut egui::Ui, meter: &Meter) {
        let room = lock(&self.shared.room).clone();
        let device = lock(&self.shared.device).clone();
        let area = ui.available_rect_before_wrap();
        let p = ui.painter_at(area);
        let n = room.speakers.len();
        let head = format!("{n} Ausgänge · Raum {} × {} m", num(room.width_m), num(room.depth_m));
        p.text(area.center_top() + Vec2::new(0.0, 10.0), Align2::CENTER_TOP, head, FontId::proportional(16.0), INK);

        let inner = Rect::from_min_max(area.min + Vec2::new(46.0, 76.0), area.max - Vec2::new(46.0, 72.0));
        let scale = (inner.width() / room.width_m).min(inner.height() / room.depth_m).max(1.0);
        let r = Rect::from_center_size(inner.center(), Vec2::new(room.width_m, room.depth_m) * scale);
        let at = |x: f32, y: f32| -> Pos2 { r.center() + Vec2::new(x, -y) * scale };
        p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.5, LINE), StrokeKind::Middle);

        // Punktgröße aus dem engsten Abstand, damit sich nichts überlappt.
        let pts: Vec<Pos2> = room.speakers.iter().flatten().map(|s| at(s.x, s.y)).collect();
        let mut gap = f32::MAX;
        for (i, a) in pts.iter().enumerate() {
            for b in &pts[..i] {
                gap = gap.min(a.distance(*b));
            }
        }
        let radius = (gap * 0.36).clamp(7.0, 22.0);
        p.text(r.center_top() - Vec2::new(0.0, radius + 6.0), Align2::CENTER_BOTTOM, "VORNE", FontId::proportional(11.0), SOFT);
        let l = at(room.listener.x, room.listener.y);
        p.line_segment([l - Vec2::X * 7.0, l + Vec2::X * 7.0], Stroke::new(1.5, LINE));
        p.line_segment([l - Vec2::Y * 7.0, l + Vec2::Y * 7.0], Stroke::new(1.5, LINE));
        p.text(l + Vec2::new(0.0, 11.0), Align2::CENTER_TOP, "Hörplatz", FontId::proportional(11.0), SOFT);

        let lit = |c: usize| device.online && c < meter.channels && self.lit[c].is_some_and(|t| t.elapsed() < HOLD);
        for (c, s) in room.speakers.iter().enumerate() {
            let Some(s) = s else { continue };
            let pos = at(s.x, s.y);
            let on = lit(c);
            let (fill, line, text) = if on { (GREEN, GREEN_DARK, Color32::WHITE) } else { (Color32::WHITE, LINE, INK) };
            p.circle(pos, radius, fill, Stroke::new(1.5, line));
            p.text(pos, Align2::CENTER_CENTER, (c + 1).to_string(), FontId::proportional(radius * 0.95), text);
            let hit = ui.interact(Rect::from_center_size(pos, Vec2::splat(radius * 2.0)), ui.scope_id().with(("ls", c)), egui::Sense::hover());
            if hit.hovered() {
                hit.on_hover_text(format!("Ausgang {} · {}\nX {} m · Y {} m\nSpitze {}", c + 1, s.id, num(s.x), num(s.y), db(meter.peak[c])));
            }
        }
        if !device.online {
            p.text(r.center() - Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, &device.message, FontId::proportional(17.0), RED);
        }
        let on: Vec<String> = (0..meter.channels.min(n)).filter(|c| lit(*c)).map(|c| (c + 1).to_string()).collect();
        let foot = if on.is_empty() { "Kein Ton".to_string() } else { format!("Ton auf {}", on.join(", ")) };
        p.text(Pos2::new(area.center().x, area.bottom() - 14.0), Align2::CENTER_BOTTOM, foot, FontId::proportional(13.0), SOFT);
        ui.allocate_rect(area, egui::Sense::hover());
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let sh = self.shared.clone();
        let (mut s, app, device) = (sh.settings(), lock(&sh.app).clone(), lock(&sh.device).clone());
        let before = s.clone();
        ui.add_space(8.0);
        ui.heading("MONK Interface");
        ui.label(if device.online { RichText::new("Karte bereit").color(GREEN_DARK) } else { RichText::new(&device.message).color(RED) });

        if let Some(origin) = app.pending_origin.clone() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Diese Webseite möchte die Karte benutzen:").strong());
                ui.label(&origin);
                ui.horizontal(|ui| {
                    if ui.button("Erlauben").clicked() {
                        s.allowed_origins.push(origin.clone());
                        lock(&sh.app).pending_origin = None;
                    }
                    if ui.button("Ablehnen").clicked() {
                        let mut a = lock(&sh.app);
                        a.pending_origin = None;
                        a.denied.push(origin.clone());
                    }
                });
            });
        }

        section(ui, "Karte");
        // Solange audioMONASTRY verbunden ist, bestimmt die App Modus und Rate.
        ui.add_enabled_ui(!app.connected, |ui| {
            ui.horizontal(|ui| {
                for m in MODES {
                    let sel = s.channels == m;
                    let text = RichText::new(m.to_string()).size(16.0);
                    if ui.add_sized([54.0, 30.0], egui::Button::selectable(sel, text)).clicked() {
                        s.channels = m;
                    }
                }
            });
            grid(ui, "karte", |ui| {
                ui.label("Abtastrate");
                combo(ui, "rate", &mut s.rate, &RATES, |r| format!("{} kHz", num(r as f32 / 1000.0)));
                ui.end_row();
                ui.label("Bittiefe");
                combo(ui, "bits", &mut s.bits, &BITS, |b| format!("{b} Bit"));
                ui.end_row();
                ui.label("Anschluss");
                combo(ui, "bus", &mut s.bus, &[Bus::Usb, Bus::Pcie], |b| b.label().into());
                ui.end_row();
                ui.label("Puffer");
                let (q, rate) = (s.bus.quanta(), s.rate as f32);
                combo(ui, "puffer", &mut s.quantum, q, |q| format!("{q} ({} ms)", num((q as f32 * 10_000.0 / rate).round() / 10.0)));
                ui.end_row();
            });
        });

        section(ui, "audioMONASTRY");
        let on = app.connected;
        ui.label(if on { RichText::new("Verbunden").color(GREEN_DARK) } else { RichText::new("Nicht verbunden") });
        ui.label(RichText::new(if on { app.origin.as_str() } else { "–" }).small().color(SOFT));
        grid(ui, "app", |ui| {
            ui.label("Verzug");
            ui.label(if on { format!("{:.0} ms", sh.app_latency_ms()) } else { "–".into() });
            ui.end_row();
            ui.label("Aussetzer");
            ui.label(if on { (sh.app_stats.underruns.load(Relaxed) + sh.dropouts.load(Relaxed)).to_string() } else { "–".into() });
            ui.end_row();
        });
        let card = match (sh.card_state.load(Relaxed), kernel_card::in_use()) {
            (0, _) => "ALSA-Karte: nicht eingerichtet",
            (1, true) => "ALSA-Karte hw:MONK: wird benutzt",
            (1, false) => "ALSA-Karte hw:MONK: bereit",
            _ => "ALSA-Karte hw:MONK: Fehler",
        };
        ui.label(RichText::new(card).small().color(SOFT));

        section(ui, "Testen");
        let mut tone = sh.tone.load(Relaxed);
        if ui.checkbox(&mut tone, "Testton reihum").changed() {
            sh.tone.store(tone, Relaxed);
        }
        match &self.recorder {
            None => {
                if ui.add_enabled(device.online, egui::Button::new("Alle Ausgänge aufnehmen")).clicked() {
                    self.start_recording();
                }
            }
            Some(r) => {
                let secs = r.frames.load(Relaxed) / r.rate as u64;
                if ui.button(format!("Aufnahme stoppen ({}:{:02})", secs / 60, secs % 60)).clicked() {
                    self.stop_recording("");
                }
            }
        }
        if let Some((text, ok)) = &self.notice {
            ui.label(RichText::new(text).small().color(if *ok { SOFT } else { RED }));
        }

        section(ui, "Fehler simulieren");
        let mut off = sh.unplugged.load(Relaxed);
        if ui.checkbox(&mut off, "Gerät abgezogen").changed() {
            sh.set_unplugged(off);
        }
        let mut drop = sh.dropout_permille.load(Relaxed);
        if ui.add(egui::Slider::new(&mut drop, 0..=200).text("Aussetzer ‰")).changed() {
            sh.dropout_permille.store(drop, Relaxed);
        }
        let mut ppm = sh.drift_ppm.load(Relaxed);
        if ui.add(egui::Slider::new(&mut ppm, -500..=500).text("Takt ppm")).changed() {
            sh.drift_ppm.store(ppm, Relaxed);
        }

        ui.add_space(10.0);
        ui.label(RichText::new("Virtuelles Testgerät. Misst angekommene Signale, keinen Raumklang.").small().color(SOFT));

        if s != before {
            let c = before;
            sh.update(|t| {
                // Nur Geändertes übernehmen, die App kann gleichzeitig umstellen.
                if s.channels != c.channels { t.channels = s.channels }
                if s.rate != c.rate { t.rate = s.rate }
                if s.bits != c.bits { t.bits = s.bits }
                if s.bus != c.bus { t.bus = s.bus }
                if s.quantum != c.quantum { t.quantum = s.quantum }
                if s.allowed_origins != c.allowed_origins { t.allowed_origins = s.allowed_origins.clone() }
            });
            sh.settings().save();
        }
    }

    fn start_recording(&mut self) {
        let s = self.shared.settings();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        let base = ["Musik", "Music"].iter().map(|d| home.join(d)).find(|d| d.is_dir()).unwrap_or(home);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let path = base.join(format!("MONK-Interface/aufnahme-{stamp}-{}ch-{}Hz.wav", s.channels, s.rate));
        match Recorder::start(&self.shared, path) {
            Ok(r) => (self.recorder, self.notice) = (Some(r), None),
            Err(e) => self.notice = Some((format!("Aufnahme nicht möglich: {e}"), false)),
        }
    }
    fn stop_recording(&mut self, why: &str) {
        let Some(r) = self.recorder.take() else { return };
        self.notice = Some(match r.finish(&self.shared) {
            Ok(p) => {
                let lost = self.shared.rec_lost.load(Relaxed);
                let extra = if lost > 0 { format!(" – {lost} Frames fehlen") } else { String::new() };
                (format!("{}{}Gespeichert: {}{extra}", why, if why.is_empty() { "" } else { ". " }, p.display()), lost == 0)
            }
            Err(e) => (format!("Aufnahme fehlerhaft: {e}"), false),
        });
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(title).strong());
}
fn grid(ui: &mut egui::Ui, id: &str, f: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id).num_columns(2).min_col_width(90.0).show(ui, f);
}
fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, all: &[T], name: impl Fn(T) -> String) {
    egui::ComboBox::from_id_salt(id).width(130.0).selected_text(name(*value)).show_ui(ui, |ui| {
        for v in all {
            ui.selectable_value(value, *v, name(*v));
        }
    });
}
/// Zahl mit deutschem Komma, ohne überflüssige Nullen.
fn num(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}
fn db(peak: f32) -> String {
    if peak < 1e-6 { "still".into() } else { format!("{} dBFS", num((200.0 * peak.log10()).round() / 10.0)) }
}
