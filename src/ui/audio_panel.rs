//! The audio mixer: outputs on the left, one strip per input with sound.

use super::*;
use crate::plugins::Owner;

const STRIP: f32 = 92.0;

fn head(ui: &mut egui::Ui, name: &str, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(STRIP, 17.0), Sense::hover());
    ui.painter().rect_filled(rect, 1.0, color);
    let shown: String = name.chars().take(13).collect();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        shown,
        egui::FontId::proportional(10.5),
        Color32::WHITE,
    );
}

/// Lit when the chain holds something, so a treated bus shows it.
fn fx_button(ui: &mut egui::Ui, used: bool, label: &str) -> bool {
    named(tiny(ui, "FX", used.then_some(ORANGE)), label).on_hover_text(t!("plugin_chain.title")).clicked()
}

impl App {
    /// The hold mark of a meter, kept here so the sound thread never waits on the window.
    pub(super) fn peak_mark(&mut self, ui: &egui::Ui, meter: Meter, peak: f32) -> Mark {
        let now = ui.input(|i| i.time);
        self.peak_holds.entry(meter).or_default().update(peak, now)
    }

    pub(super) fn audio_panel(&mut self, ui: &mut egui::Ui, project: &Project) {
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
            vertical_tag(ui, height, t!("audio_panel.outputs"));
            self.master_strip(ui, project, height);
            for b in 0..BUSES {
                let used = project.inputs.iter().any(|i| i.audio.buses & (1 << (b + 1)) != 0);
                if used {
                    self.bus_strip(ui, project, b, height);
                }
            }
            vertical_tag(ui, height, t!("audio_panel.inputs"));
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
                    let list = project.inputs.iter().filter(|i| i.kind.has_audio() && i.audio.visible);
                    for input in list {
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
        let peak = f32::from_bits(self.engine.bus_peaks[0].load(Ordering::Relaxed));
        let mark = self.peak_mark(ui, Meter::Bus(0), peak);
        let mut open_settings = false;
        let mut open_fx = false;
        ui.allocate_ui_with_layout(vec2(STRIP, height), egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.set_width(STRIP);
            head(ui, t!("audio_panel.master"), GREEN);
            let fader_h = (height - 72.0).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    open_settings |= gear(ui, BTN).on_hover_text(t!("audio_panel.settings")).clicked();
                    open_fx |= fx_button(
                        ui,
                        !project.master_plugins.is_empty() || project.master_noise.enabled,
                        &t!("plugin_chain.button_named", name = t!("audio_panel.master")),
                    );
                });
                ui.spacing_mut().slider_width = fader_h;
                ui.add(egui::Slider::new(&mut level, 0.0..=1.2).vertical().show_value(false));
                let (r, _) = ui.allocate_exact_size(vec2(10.0, fader_h), Sense::hover());
                draw_meter(ui, r, peak, mark, muted);
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().slider_width = STRIP - 46.0;
                let knob = ui.add(egui::Slider::new(&mut phones, 0.0..=1.2).show_value(false));
                knob.on_hover_text(t!("audio_panel.headphones"));
                let pre = tiny(ui, t!("audio_panel.phones_pre"), phones_before.then_some(BLUE));
                let tip = t!("audio_panel.phones_before_master");
                if named(pre, tip).on_hover_text(tip).clicked() {
                    phones_before = !phones_before;
                }
            });
            let fill = if muted { RED } else { GREEN };
            let m = egui::Button::new(RichText::new("M").size(11.0).color(Color32::WHITE))
                .fill(fill)
                .min_size(vec2(40.0, 17.0));
            if ui.add(m).on_hover_text(t!("audio_panel.mute_master")).clicked() {
                muted = !muted;
            }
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
        let peak = f32::from_bits(self.engine.bus_peaks[b + 1].load(Ordering::Relaxed));
        let mark = self.peak_mark(ui, Meter::Bus(b + 1), peak);
        let name = format!("Bus {}", BUS_LETTERS[b + 1]);
        let mut open_fx = false;
        ui.allocate_ui_with_layout(vec2(STRIP, height), egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.set_width(STRIP);
            head(ui, &name, BLUE);
            let fader_h = (height - 56.0).max(40.0);
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.spacing_mut().slider_width = fader_h;
                ui.add(egui::Slider::new(&mut level, 0.0..=1.2).vertical().show_value(false));
                let (r, _) = ui.allocate_exact_size(vec2(10.0, fader_h), Sense::hover());
                draw_meter(ui, r, peak, mark, muted);
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.add_space(4.0);
                if tiny(ui, "M", to_master.then_some(GREEN))
                    .on_hover_text(t!("audio_panel.send_master"))
                    .clicked()
                {
                    to_master = !to_master;
                }
                if icon_button(ui, Icon::Speaker(!muted), muted.then_some(RED)).clicked() {
                    muted = !muted;
                }
                open_fx = fx_button(
                    ui,
                    !cfg.plugins.is_empty() || cfg.noise.enabled,
                    &t!("plugin_chain.button_named", name = name),
                );
            });
        });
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
        let mut a = input.audio.clone();
        let mut solo = self.with(|s| s.solo.contains(&id));
        let was_solo = solo;
        let peak = self.engine.rt(id).map_or(0.0, |r| r.peak());
        let mark = self.peak_mark(ui, Meter::Input(id), peak);
        let on_air = project.program == Some(id);
        let mut open = false;
        ui.allocate_ui_with_layout(vec2(STRIP, height), egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.set_width(STRIP);
            head(ui, &input.name, if on_air { GREEN } else { BLUE });
            let fader_h = (height - 62.0).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    open |= gear(ui, BTN).on_hover_text(t!("audio_panel.input_settings")).clicked();
                    let s = named(
                        tiny(ui, "S", solo.then_some(ORANGE)),
                        t!("audio_panel.solo_named", name = &input.name),
                    );
                    if s.on_hover_text(t!("audio_panel.solo_tip")).clicked() {
                        solo = !solo;
                    }
                    let follow = icon_button(ui, Icon::Follow, a.follow.then_some(BTN));
                    let follow = named(follow, t!("audio_panel.follow_named", name = &input.name));
                    if follow.on_hover_text(t!("audio_panel.follow_tip")).clicked() {
                        a.follow = !a.follow;
                    }
                    let sp = icon_button(ui, Icon::Speaker(!a.muted), a.muted.then_some(RED));
                    let sp = named(sp, t!("audio_panel.mute_named", name = &input.name));
                    if sp.on_hover_text(t!("audio_panel.mute_tip")).clicked() {
                        a.muted = !a.muted;
                    }
                });
                ui.spacing_mut().slider_width = fader_h;
                ui.add(egui::Slider::new(&mut a.volume, 0.0..=1.2).vertical().show_value(false));
                let (r, _) = ui.allocate_exact_size(vec2(10.0, fader_h), Sense::hover());
                draw_meter(ui, r, peak, mark, a.muted);
            });
            for row in 0..2 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 1.0;
                    ui.spacing_mut().button_padding = vec2(4.0, 0.0);
                    ui.add_space(6.0);
                    for b in row * 4..row * 4 + 4 {
                        let on = a.buses & (1 << b) != 0;
                        let r = named(
                            tiny(ui, BUS_LETTERS[b], on.then_some(GREEN)),
                            format!("Bus {} {}", BUS_LETTERS[b], input.name),
                        );
                        if r.clicked() {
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
