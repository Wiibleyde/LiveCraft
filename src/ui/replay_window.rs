//! The replay's window: the cameras to record and the offset of each, the
//! moments, and the angles they play on.

use super::*;
use crate::replay::{self, ReplayState};

/// How many cameras a line of the offsets holds.
const PER_LINE: usize = 4;

/// An angle as the lists show it: its number, which the functions take, and
/// the input it recorded while the project still has it.
fn angle_name(project: &Project, inputs: &[u64], n: usize) -> String {
    let input = inputs.get(n).and_then(|id| project.inputs.iter().find(|i| i.id == *id));
    match input {
        Some(i) => format!("{}. {}", n + 1, i.name),
        None => t!("tools.replay_angle", n = n + 1),
    }
}

/// A list of angles to choose one of.
fn angle_combo(
    ui: &mut egui::Ui,
    salt: (&str, usize),
    names: &dyn Fn(usize) -> String,
    count: usize,
    angle: &mut usize,
) -> egui::Response {
    let list = egui::ComboBox::from_id_salt(salt).height(420.0).selected_text(names(*angle));
    let list = list.show_ui(ui, |ui| {
        for n in 0..count {
            ui.selectable_value(angle, n, names(n));
        }
    });
    list.response
}

impl App {
    pub(super) fn replay_window(&mut self, ctx: &egui::Context, project: &Project) {
        if !self.replay_open {
            return;
        }
        let mut open = true;
        egui::Window::new(t!("tools.replay_title"))
            .id(egui::Id::unique("Ralenti"))
            .open(&mut open)
            .default_width(620.0)
            .show(ctx, |ui| {
                let running = self.engine.is_replay();
                if running {
                    self.replay_session(ui);
                } else {
                    self.replay_cameras(ui, project);
                }
                self.replay_offsets(ui, project);
                if running || !self.engine.replay.lock().unwrap().events.is_empty() {
                    self.replay_moments(ui, project);
                }
            });
        self.replay_open = open;
    }

    /// Before recording: which inputs.
    fn replay_cameras(&mut self, ui: &mut egui::Ui, project: &Project) {
        ui.label(RichText::new(t!("tools.replay_cams", max = replay::MAX_CAMERAS)).strong());
        let mut chosen = self.engine.replay.lock().unwrap().chosen.clone();
        let before = chosen.clone();
        ui.horizontal_wrapped(|ui| {
            for i in project.inputs.iter().filter(|i| i.kind.has_picture()) {
                let mut on = chosen.contains(&i.id);
                let full = chosen.len() >= replay::MAX_CAMERAS;
                if ui.add_enabled(on || !full, egui::Checkbox::new(&mut on, &i.name)).changed() {
                    chosen.retain(|x| *x != i.id);
                    if on {
                        chosen.push(i.id);
                    }
                }
            }
        });
        if !chosen.is_empty() {
            let cost = t!("tools.replay_cost", n = chosen.len());
            ui.label(RichText::new(cost).small().color(DIM));
        }
        if chosen != before {
            self.engine.replay.lock().unwrap().chosen = chosen;
        }
        if ui.button(t!("tools.replay_start")).clicked() {
            self.call("ReplayStartRecording", &Args::new());
        }
    }

    /// While recording: how the encoders do, and the marks.
    fn replay_session(&mut self, ui: &mut egui::Ui) {
        let (recorded, health) = {
            let mut r = self.engine.replay.lock().unwrap();
            (r.recorded_s(), r.health(Instant::now()))
        };
        ui.horizontal(|ui| {
            let time = clock((recorded * 1000.0) as u64);
            ui.label(RichText::new(t!("tools.replay_recorded", time = time)).strong());
            let encoders = t!("tools.replay_encoders", running = health.running, started = health.started);
            let color = if health.running < health.started { ORANGE } else { DIM };
            ui.label(RichText::new(encoders).color(color));
        });
        if !health.missing.is_empty() {
            let list: Vec<String> = health.missing.iter().map(|(name, n)| format!("{name} ({n})")).collect();
            let list = list.join(", ");
            let (text, color) = if health.losing {
                (t!("tools.replay_losing", list = list), ORANGE)
            } else {
                (t!("tools.replay_lost", list = list), DIM)
            };
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        }
        ui.horizontal(|ui| {
            if ui.button(t!("tools.mark_in")).clicked() {
                self.call("ReplayMarkIn", &Args::new());
            }
            if ui.button(t!("tools.mark_out")).clicked() {
                self.call("ReplayMarkOut", &Args::new());
            }
            for secs in ["5", "10", "20"] {
                if ui.button(format!("{secs} s")).clicked() {
                    self.call("ReplayMarkInOut", &Args::new().value(secs));
                }
            }
            if ui.button(t!("tools.stop")).clicked() && !self.padlocked(bars::Guarded::Stop) {
                self.engine.replay_stop();
            }
        });
    }

    /// The offset of each camera recorded, about to be, or seen by a moment.
    fn replay_offsets(&mut self, ui: &mut egui::Ui, project: &Project) {
        let mut r = self.engine.replay.lock().unwrap();
        let used = |r: &ReplayState, id: u64| {
            r.cams.iter().any(|c| c.input == id)
                || r.cams.is_empty() && r.chosen.contains(&id)
                || r.events.iter().any(|e| e.inputs.contains(&id))
        };
        let inputs: Vec<&Input> = project.inputs.iter().filter(|i| used(&r, i.id)).collect();
        if inputs.is_empty() {
            return;
        }
        egui::CollapsingHeader::new(t!("tools.replay_offsets")).id_salt("decalages").default_open(true).show(
            ui,
            |ui| {
                ui.label(RichText::new(t!("tools.replay_offsets_tip")).small().color(DIM));
                egui::Grid::new("decalages").show(ui, |ui| {
                    for (n, i) in inputs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let mut by = r.offset(i.id);
                            let value = egui::DragValue::new(&mut by)
                                .range(-replay::MAX_OFFSET..=replay::MAX_OFFSET)
                                .speed(0.1)
                                .custom_formatter(|v, _| format!("{v:+.0}"));
                            let label = t!("tools.replay_offset_of", name = &i.name);
                            if named(ui.add_sized([44.0, 18.0], value), label).changed() {
                                r.set_offset(i.id, by);
                            }
                            ui.add_sized(
                                [94.0, 18.0],
                                egui::Label::new(&i.name).truncate().halign(egui::Align::LEFT),
                            );
                        });
                        if n % PER_LINE == PER_LINE - 1 {
                            ui.end_row();
                        }
                    }
                });
            },
        );
    }

    /// The moments, and how they play.
    fn replay_moments(&mut self, ui: &mut egui::Ui, project: &Project) {
        let mut r = self.engine.replay.lock().unwrap();
        let mut speed = r.speed;
        ui.horizontal(|ui| {
            ui.add(egui::Slider::new(&mut speed, replay::MIN_SPEED..=1.0).text(t!("tools.speed")));
            ui.checkbox(&mut r.quad, t!("tools.quad"));
        });
        if r.quad {
            // The angles of the moment about to play.
            let e = r.selected.and_then(|n| r.events.get(n)).or(r.events.last()).cloned().unwrap_or_default();
            let (inputs, count) = (r.inputs_of(&e), r.angles_of(&e));
            let places = r.shown_together(&inputs, count);
            ui.horizontal(|ui| {
                for (place, was) in places.into_iter().enumerate() {
                    let mut angle = was;
                    let names = |n: usize| angle_name(project, &inputs, n);
                    let list = angle_combo(ui, ("place", place), &names, count, &mut angle);
                    let label = t!("tools.replay_place", n = place + 1);
                    named(list, label.as_str()).on_hover_text(label);
                    if angle != was {
                        r.show_together(&inputs, place, angle);
                    }
                }
            });
        }
        let sped = speed != r.speed;
        drop(r);
        if sped {
            self.engine.replay_set_speed(speed);
        }
        ui.add(egui::TextEdit::singleline(&mut self.replay_query).hint_text(t!("tools.replay_search")));
        let mut play = None;
        let mut r = self.engine.replay.lock().unwrap();
        let mut events = std::mem::take(&mut r.events);
        let mut selected = r.selected;
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            for (n, e) in events.iter_mut().enumerate() {
                if !replay::matches(e, &self.replay_query) {
                    continue;
                }
                ui.push_id(n, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(t!("tools.play")).clicked() {
                            play = Some(n);
                        }
                        let span = e.end_s - e.start_s;
                        let time = format!("{} ({span:.1} s)", clock((e.start_s * 1000.0) as u64));
                        ui.selectable_value(&mut selected, Some(n), time);
                        let (inputs, count) = (r.inputs_of(e), r.angles_of(e));
                        let names = |n: usize| angle_name(project, &inputs, n);
                        angle_combo(ui, ("cam", n), &names, count, &mut e.camera);
                        ui.add(
                            egui::TextEdit::singleline(&mut e.text)
                                .hint_text(t!("tools.note"))
                                .desired_width(110.0),
                        );
                        let mut tags = e.tag_text.clone().unwrap_or_else(|| e.tags.join(", "));
                        let edit = egui::TextEdit::singleline(&mut tags)
                            .hint_text(t!("tools.tags"))
                            .desired_width(100.0);
                        if ui.add(edit).changed() {
                            e.tags = tags
                                .split(',')
                                .map(|t| t.trim().to_string())
                                .filter(|t| !t.is_empty())
                                .collect();
                            e.tag_text = Some(tags);
                        }
                    });
                });
            }
        });
        r.events = events;
        r.selected = selected;
        drop(r);
        if let Some(n) = play
            && let Some(id) = self.engine.replay_play(n)
        {
            self.with(|s| s.set_preview(id));
        }
    }
}
