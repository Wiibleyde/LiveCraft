//! The audio mixer: outputs on the left, one strip per input with sound.

use super::*;
use crate::plugins::Owner;

const STRIP: f32 = 90.0;
const GAP: f32 = 4.0;
const TAG: f32 = 18.0;
const HEAD: f32 = 18.0;
/// Two rows of bus buttons, kept by every strip so that the faders line up.
const FOOT: f32 = 2.0 * 19.0 + 2.0;
const READOUT: f32 = 13.0;
const KEYS_W: f32 = 24.0;
const METER_W: f32 = 11.0;

fn mixed(project: &Project) -> impl Iterator<Item = &Input> {
    project.inputs.iter().filter(|i| i.kind.has_audio() && i.audio.visible)
}

fn bus_used(project: &Project, b: usize) -> bool {
    project.inputs.iter().any(|i| i.audio.buses & (1 << (b + 1)) != 0)
}

/// As wide as its strips need, without taking the cards more than their half.
pub(super) fn width(project: &Project, room: f32) -> f32 {
    let strips = 1 + (0..BUSES).filter(|b| bus_used(project, *b)).count() + mixed(project).count();
    let wanted = 2.0 * (TAG + GAP) + strips as f32 * (STRIP + GAP);
    wanted.clamp(300.0, (room * 0.46).max(450.0))
}

fn head(ui: &mut egui::Ui, name: &str, color: Color32) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), HEAD), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, color);
    let font = egui::FontId::proportional(11.0);
    let mut job = egui::text::LayoutJob::simple_singleline(name.into(), font, ink(color));
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 6.0);
    let text = ui.painter().layout_job(job);
    let cut = text.elided;
    ui.painter().galley(rect.center() - text.size() / 2.0, text, ink(color));
    if cut {
        r.on_hover_text(name);
    }
}

/// The box of a strip, and its content from top to bottom.
fn strip(ui: &mut egui::Ui, salt: Meter, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    let (rect, _) = ui.allocate_exact_size(vec2(STRIP, height), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, PANEL);
    ui.painter().rect_stroke(rect, 2.0, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
    let layout = egui::Layout::top_down(egui::Align::Min);
    let inside = egui::UiBuilder::new().id_salt(salt).max_rect(rect.shrink(4.0)).layout(layout);
    let mut ui = ui.new_child(inside);
    ui.spacing_mut().item_spacing = vec2(3.0, 3.0);
    add(&mut ui);
}

/// Buttons on the left, then the fader, the meter and its figures, and the
/// fader's level under them. Leaves the room of the foot.
fn body(
    ui: &mut egui::Ui,
    name: &str,
    level: &mut f32,
    (levels, marks, muted): ([f32; 2], [Mark; 2], bool),
    keys: impl FnOnce(&mut egui::Ui, egui::Vec2),
) {
    let height = (ui.available_height() - FOOT - READOUT - 6.0).max(40.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(KEYS_W, height), |ui| {
            ui.vertical(|ui| {
                ui.set_width(KEYS_W);
                ui.spacing_mut().item_spacing.y = 2.0;
                keys(ui, vec2(KEYS_W, ((height - 6.0) / 4.0).clamp(14.0, 22.0)));
            });
        });
        let f = fader(ui, level, height, &t!("audio_panel.level_named", name = name));
        f.on_hover_text(t!("audio_panel.fader_tip", db = fader_db(*level)));
        let (meter, _) = ui.allocate_exact_size(vec2(METER_W, height), Sense::hover());
        draw_meter(ui, meter, levels, marks, muted);
        draw_meter_scale(ui, meter);
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), READOUT), Sense::hover());
    let font = egui::FontId::proportional(10.5);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, fader_db(*level), font, DIM);
}

/// Lit when the chain holds something, so a treated bus shows it.
fn fx_button(ui: &mut egui::Ui, size: egui::Vec2, used: bool, name: &str) -> bool {
    let label = t!("plugin_chain.button_named", name = name);
    named(text_key(ui, "FX", size, used.then_some(ORANGE)), label)
        .on_hover_text(t!("plugin_chain.title"))
        .clicked()
}

fn speaker(ui: &mut egui::Ui, size: egui::Vec2, muted: bool) -> egui::Response {
    icon_button(ui, Icon::Speaker(!muted), size, Some(if muted { RED } else { GREEN }))
}

impl App {
    /// The hold marks of a meter, kept here so the sound thread never waits on the window.
    pub(super) fn peak_marks(&mut self, ui: &egui::Ui, meter: Meter, levels: [f32; 2]) -> [Mark; 2] {
        let now = ui.input(|i| i.time);
        let holds = self.peak_holds.entry(meter).or_default();
        [holds[0].update(levels[0], now), holds[1].update(levels[1], now)]
    }

    pub(super) fn audio_panel(&mut self, ui: &mut egui::Ui, project: &Project) {
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, 3.0);
            vertical_tag(ui, height, t!("audio_panel.outputs"));
            self.master_strip(ui, project, height);
            for b in (0..BUSES).filter(|b| bus_used(project, *b)) {
                self.bus_strip(ui, project, b, height);
            }
            vertical_tag(ui, height, t!("audio_panel.inputs"));
            let count = mixed(project).count() as f32;
            // The bar that scrolls them must not lie over the bus buttons.
            let scrolls = count * (STRIP + GAP) - GAP > ui.available_width();
            let height = if scrolls { height - 10.0 } else { height };
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(GAP, 3.0);
                    for input in mixed(project) {
                        self.input_strip_audio(ui, project, input, height);
                    }
                });
            });
        });
    }

    fn master_strip(&mut self, ui: &mut egui::Ui, project: &Project, height: f32) {
        let mut level = project.master_level;
        let mut muted = project.master_muted;
        let mut phones = project.headphones_level;
        let mut phones_before = project.headphones_before_master;
        let levels = self.engine.bus_levels[0].get();
        let marks = self.peak_marks(ui, Meter::Bus(0), levels);
        let treated = !project.master_plugins.is_empty() || project.master_noise.enabled;
        let name = t!("audio_panel.master");
        let (mut open_settings, mut open_fx) = (false, false);
        strip(ui, Meter::Bus(0), height, |ui| {
            head(ui, name, GREEN);
            body(ui, name, &mut level, (levels, marks, muted), |ui, size| {
                open_settings = gear(ui, size, None).on_hover_text(t!("audio_panel.settings")).clicked();
                open_fx = fx_button(ui, size, treated, name);
                let tip = t!("audio_panel.mute_master");
                if named(speaker(ui, size, muted), tip).on_hover_text(tip).clicked() {
                    muted = !muted;
                }
            });
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(vec2(KEYS_W, 18.0), Sense::hover());
                draw_icon(ui, icon.center(), Icon::Headphones, DIM);
                let tip = t!("audio_panel.phones_before_master");
                let size = vec2(ui.available_width(), 18.0);
                let pre = text_key(ui, t!("audio_panel.phones_pre"), size, phones_before.then_some(ORANGE));
                if named(pre, tip).on_hover_text(tip).clicked() {
                    phones_before = !phones_before;
                }
            });
            ui.spacing_mut().slider_width = ui.available_width();
            let knob = ui.add(egui::Slider::new(&mut phones, 0.0..=1.2).show_value(false));
            named_slider(&knob, phones, t!("audio_panel.headphones"));
            knob.on_hover_text(t!("audio_panel.headphones"));
        });
        if open_settings {
            self.open_settings(5);
        }
        if open_fx {
            self.plugins_for = Some(Owner::Bus(0));
        }
        if level != project.master_level
            || muted != project.master_muted
            || phones != project.headphones_level
            || phones_before != project.headphones_before_master
        {
            self.with(|s| {
                let d = &mut s.project;
                if level != project.master_level {
                    d.master_level = level;
                }
                if muted != project.master_muted {
                    d.master_muted = muted;
                }
                if phones != project.headphones_level {
                    d.headphones_level = phones;
                }
                if phones_before != project.headphones_before_master {
                    d.headphones_before_master = phones_before;
                }
            });
        }
    }

    fn bus_strip(&mut self, ui: &mut egui::Ui, project: &Project, b: usize, height: f32) {
        let cfg = &project.buses[b];
        let (mut level, mut muted, mut to_master) = (cfg.level, cfg.muted, cfg.send_to_master);
        let levels = self.engine.bus_levels[b + 1].get();
        let marks = self.peak_marks(ui, Meter::Bus(b + 1), levels);
        let name = format!("Bus {}", BUS_LETTERS[b + 1]);
        let treated = !cfg.plugins.is_empty() || cfg.noise.enabled;
        let (mut open_settings, mut open_fx) = (false, false);
        strip(ui, Meter::Bus(b + 1), height, |ui| {
            head(ui, &name, BLUE);
            body(ui, &name, &mut level, (levels, marks, muted), |ui, size| {
                open_settings = gear(ui, size, None).on_hover_text(t!("audio_panel.settings")).clicked();
                open_fx = fx_button(ui, size, treated, &name);
                let mute = named(speaker(ui, size, muted), t!("audio_panel.mute_named", name = name));
                if mute.on_hover_text(t!("audio_panel.mute_tip")).clicked() {
                    muted = !muted;
                }
            });
            let size = vec2(ui.available_width(), 18.0);
            let send = text_key(ui, t!("audio_panel.to_master"), size, to_master.then_some(GREEN));
            let send = named(send, t!("audio_panel.send_master_named", name = name));
            if send.on_hover_text(t!("audio_panel.send_master")).clicked() {
                to_master = !to_master;
            }
        });
        if open_settings {
            self.open_settings(5);
        }
        if open_fx {
            self.plugins_for = Some(Owner::Bus(b as u8 + 1));
        }
        if level != cfg.level || muted != cfg.muted || to_master != cfg.send_to_master {
            self.with(|s| {
                let c = &mut s.project.buses[b];
                if level != cfg.level {
                    c.level = level;
                }
                if muted != cfg.muted {
                    c.muted = muted;
                }
                if to_master != cfg.send_to_master {
                    c.send_to_master = to_master;
                }
            });
        }
    }

    fn input_strip_audio(&mut self, ui: &mut egui::Ui, project: &Project, input: &Input, height: f32) {
        let id = input.id;
        let name = &input.name;
        let mut a = input.audio.clone();
        let mut solo = self.with(|s| s.solo.contains(&id));
        let was_solo = solo;
        let levels = self.engine.rt(id).map_or([0.0; 2], |r| r.level.get());
        let marks = self.peak_marks(ui, Meter::Input(id), levels);
        let on_air = project.program == Some(id);
        let mut open = false;
        strip(ui, Meter::Input(id), height, |ui| {
            head(ui, name, if on_air { GREEN } else { BLUE });
            let width = ui.available_width();
            balance_slider(ui, &mut a.balance, width, &t!("audio_panel.balance_named", name = name))
                .on_hover_text(t!("audio_panel.balance_tip"));
            let (muted, mut volume) = (a.muted, a.volume);
            body(ui, name, &mut volume, (levels, marks, muted), |ui, size| {
                open = gear(ui, size, None).on_hover_text(t!("audio_panel.input_settings")).clicked();
                let s = text_key(ui, "S", size, solo.then_some(ORANGE));
                let s = named(s, t!("audio_panel.solo_named", name = name));
                if s.on_hover_text(t!("audio_panel.solo_tip")).clicked() {
                    solo = !solo;
                }
                let follow = icon_button(ui, Icon::Follow, size, a.follow.then_some(BRIGHT_BLUE));
                let follow = named(follow, t!("audio_panel.follow_named", name = name));
                if follow.on_hover_text(t!("audio_panel.follow_tip")).clicked() {
                    a.follow = !a.follow;
                }
                let mute = named(speaker(ui, size, a.muted), t!("audio_panel.mute_named", name = name));
                if mute.on_hover_text(t!("audio_panel.mute_tip")).clicked() {
                    a.muted = !a.muted;
                }
            });
            a.volume = volume;
            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            let size = vec2((width - 6.0) / 4.0, 18.0);
            for row in 0..2 {
                ui.horizontal(|ui| {
                    for b in row * 4..row * 4 + 4 {
                        let on = a.buses & (1 << b) != 0;
                        let key = text_key(ui, BUS_LETTERS[b], size, on.then_some(GREEN));
                        if named(key, format!("Bus {} {name}", BUS_LETTERS[b])).clicked() {
                            a.buses ^= 1 << b;
                        }
                    }
                });
            }
        });
        if open {
            self.editing = Some(id);
            self.edit_tab = 8;
        }
        if a != input.audio || solo != was_solo {
            let was = &input.audio;
            self.with(|s| {
                if let Some(slot) = s.audio_mut(id) {
                    if a.volume != was.volume {
                        slot.volume = a.volume;
                    }
                    if a.balance != was.balance {
                        slot.balance = a.balance;
                    }
                    if a.muted != was.muted {
                        slot.muted = a.muted;
                    }
                    if a.follow != was.follow {
                        slot.follow = a.follow;
                    }
                    if a.buses != was.buses {
                        slot.buses = a.buses;
                    }
                }
                if solo != was_solo {
                    if solo {
                        s.solo.insert(id);
                    } else {
                        s.solo.remove(&id);
                    }
                }
            });
        }
    }
}
