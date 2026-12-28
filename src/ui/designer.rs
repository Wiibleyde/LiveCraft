//! The title designer: the objects of a designed title, set one at a time or
//! several together.

use super::*;
use egui::{Slider, SliderClamping};

#[derive(Default)]
pub(super) struct Designer {
    /// The title shown; another one starts with a fresh choice.
    title: Option<u64>,
    /// Which objects are chosen, by their place in the title.
    picked: Vec<bool>,
    /// Where Shift+click starts from.
    anchor: usize,
    /// The object whose settings were copied. Kept from one title to the next.
    copied: Option<TitleObject>,
    dropper: bool,
    dropper_on_output: bool,
}

/// The pictures the eyedropper takes a colour from.
struct Pictures<'a> {
    engine: &'a Engine,
    preview: Option<egui::TextureId>,
    output: Option<egui::TextureId>,
    aspect: f32,
}

impl App {
    pub(super) fn designer_window(&mut self, ctx: &egui::Context, project: &Project) {
        let Some(id) = self.designer_for else {
            self.designer.title = None;
            return;
        };
        let Some(Kind::Designed { objects, anim_ms }) =
            project.inputs.iter().find(|i| i.id == id).map(|i| i.kind.clone())
        else {
            self.designer_for = None;
            return;
        };
        let mut list = objects.clone();
        let mut designer = std::mem::take(&mut self.designer);
        designer.follow(id, list.len());
        let pictures = Pictures {
            engine: &self.engine,
            preview: self.preview_tex.as_ref().map(|t| t.id()),
            output: self.program_tex.as_ref().map(|t| t.id()),
            aspect: project.out_w as f32 / project.out_h.max(1) as f32,
        };
        let mut open = true;
        egui::Window::new(t!("tools.designer_title"))
            .id(egui::Id::unique("Titre personnalise"))
            .open(&mut open)
            .default_size([420.0, 620.0])
            .vscroll(true)
            .show(ctx, |ui| designer.show(ui, &mut list, &pictures));
        self.designer = designer;
        if !open {
            self.designer_for = None;
        }
        if list != objects {
            self.with(|s| {
                if let Some(i) = s.input_mut(id) {
                    i.kind = Kind::Designed { objects: list, anim_ms };
                }
            });
            self.queue_restart(id, true);
        }
    }
}

impl Designer {
    fn follow(&mut self, id: u64, objects: usize) {
        if self.title != Some(id) {
            self.title = Some(id);
            self.dropper = false;
            self.picked.clear();
            self.pick_only(objects.saturating_sub(1), objects);
        }
        self.picked.resize(objects, false);
    }

    fn pick_only(&mut self, n: usize, objects: usize) {
        self.picked = (0..objects).map(|k| k == n).collect();
        self.anchor = n;
    }

    fn click(&mut self, n: usize, modifiers: egui::Modifiers) {
        if modifiers.shift {
            let (from, to) = (self.anchor.min(n), self.anchor.max(n));
            self.picked.iter_mut().enumerate().for_each(|(k, p)| *p = (from..=to).contains(&k));
        } else if modifiers.command {
            self.picked[n] = !self.picked[n];
            self.anchor = n;
        } else {
            self.pick_only(n, self.picked.len());
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, list: &mut Vec<TitleObject>, pictures: &Pictures) {
        self.rows(ui, list);
        self.add_buttons(ui, list);
        if list.is_empty() {
            return;
        }
        self.actions(ui, list);
        ui.separator();
        if !self.picked.contains(&true) {
            ui.label(RichText::new(t!("tools.designer_none")).color(DIM));
            return;
        }
        // Each choice has controls of its own: a value half typed for one
        // object must not land on the next one chosen.
        ui.push_id(self.picked.clone(), |ui| self.settings(ui, list, pictures));
    }

    fn rows(&mut self, ui: &mut egui::Ui, list: &[TitleObject]) {
        if list.is_empty() {
            ui.label(RichText::new(t!("tools.designer_empty")).color(DIM));
            return;
        }
        ui.label(RichText::new(t!("tools.designer_objects")).strong());
        let scroll = egui::ScrollArea::vertical().id_salt("objets").max_height(170.0);
        scroll.auto_shrink([false, true]).show(ui, |ui| {
            for (n, o) in list.iter().enumerate().rev() {
                let name = row_name(n, o);
                ui.horizontal(|ui| {
                    let tick = ui.checkbox(&mut self.picked[n], "");
                    if named(tick, t!("tools.designer_pick", name = name)).changed() {
                        self.anchor = n;
                    }
                    if ui.add(egui::Button::selectable(self.picked[n], name).truncate()).clicked() {
                        self.click(n, ui.input(|i| i.modifiers));
                    }
                });
            }
        });
        if list.len() > 1 {
            ui.label(RichText::new(t!("tools.designer_pick_hint")).small().color(DIM));
        }
    }

    fn add_buttons(&mut self, ui: &mut egui::Ui, list: &mut Vec<TitleObject>) {
        let mut add = None;
        let mask = TitleMask::Off;
        ui.horizontal_wrapped(|ui| {
            if ui.button(t!("tools.add_text")).clicked() {
                add = Some(TitleObject::Text {
                    text: t!("tools.default_text").into(),
                    x: 0.1,
                    y: 0.75,
                    size: 0.07,
                    color: [255, 255, 255],
                    bold: true,
                    spacing: 0.0,
                    mask,
                });
            }
            if ui.button(t!("tools.add_shape")).clicked() {
                add = Some(TitleObject::Rect {
                    x: 0.08,
                    y: 0.72,
                    w: 0.5,
                    h: 0.14,
                    color: [20, 24, 34],
                    alpha: 220,
                    mask,
                });
            }
            if ui.button(t!("tools.add_image")).clicked()
                && let Some(p) = FileDialog::new().pick_file()
            {
                let path = p.to_string_lossy().into_owned();
                add = Some(TitleObject::Image { path, x: 0.8, y: 0.05, w: 0.15, h: 0.15, mask });
            }
        });
        if let Some(o) = add {
            list.push(o);
            self.pick_only(list.len() - 1, list.len());
        }
    }

    /// What is done to the chosen objects as they are, not to a setting.
    fn actions(&mut self, ui: &mut egui::Ui, list: &mut Vec<TitleObject>) {
        let next_to = |a: bool, b: bool| self.picked.windows(2).any(|p| p[0] == a && p[1] == b);
        let (can_rise, can_sink) = (next_to(true, false), next_to(false, true));
        let first = self.picked.iter().position(|p| *p);
        let alone = self.picked.iter().filter(|p| **p).count() == 1;
        let pasted = self.copied.as_ref().map(|from| {
            let mut after = list.clone();
            chosen_mut(&mut after, &self.picked).for_each(|o| paste(from, o));
            after
        });
        let pastes = pasted.as_ref().is_some_and(|after| after != list);
        let button = |ui: &mut egui::Ui, on: bool, label: &str| ui.add_enabled(on, egui::Button::new(label));
        let (mut rise, mut sink, mut remove) = (false, false, false);
        ui.horizontal_wrapped(|ui| {
            rise = button(ui, can_rise, t!("tools.designer_forward")).clicked();
            sink = button(ui, can_sink, t!("tools.designer_backward")).clicked();
            remove = button(ui, first.is_some(), t!("tools.remove")).clicked();
        });
        ui.horizontal_wrapped(|ui| {
            if button(ui, alone, t!("tools.designer_copy")).clicked() {
                self.copied = first.map(|n| list[n].clone());
            }
            let tip = t!("tools.designer_paste_tip");
            let paste = button(ui, pastes, t!("tools.designer_paste"));
            if paste.on_hover_text(tip).on_disabled_hover_text(tip).clicked()
                && let Some(after) = pasted
            {
                *list = after;
            }
        });
        if rise {
            for n in (1..list.len()).rev() {
                if self.picked[n - 1] && !self.picked[n] {
                    list.swap(n - 1, n);
                    self.picked.swap(n - 1, n);
                }
            }
        }
        if sink {
            for n in 1..list.len() {
                if self.picked[n] && !self.picked[n - 1] {
                    list.swap(n - 1, n);
                    self.picked.swap(n - 1, n);
                }
            }
        }
        if rise || sink {
            self.anchor = self.picked.iter().position(|p| *p).unwrap_or(0);
        }
        if remove {
            let mut keep = self.picked.iter().map(|p| !p);
            list.retain(|_| keep.next().unwrap_or(true));
            self.picked = vec![false; list.len()];
            self.anchor = 0;
        }
    }

    /// Only what every chosen object has.
    fn settings(&mut self, ui: &mut egui::Ui, list: &mut [TitleObject], pictures: &Pictures) {
        let Self { picked, dropper, dropper_on_output, .. } = self;
        let count = picked.iter().filter(|p| **p).count();
        if count > 1 {
            ui.label(RichText::new(t!("tools.designer_count", n = count)).small().color(DIM));
        } else {
            match chosen_mut(list, picked).next() {
                Some(TitleObject::Text { text, .. }) => {
                    named(ui.text_edit_singleline(text), t!("tools.designer_text"));
                }
                Some(TitleObject::Image { path, .. }) => {
                    ui.add(egui::Label::new(RichText::new(path.as_str()).small()).truncate());
                }
                _ => {}
            }
        }
        let label = t!("input_settings.colour");
        let coloured = shared(ui, label, list, picked, colour, |ui, c, _| {
            ui.label(label);
            ui.color_edit_button_srgb(c);
            if ui.selectable_label(*dropper, t!("input_settings.key.eyedropper")).clicked() {
                *dropper = !*dropper;
            }
            false
        });
        *dropper &= coloured;
        if *dropper && let Some(c) = pictures.pick(ui, dropper_on_output) {
            chosen_mut(list, picked).filter_map(colour).for_each(|v| *v = c);
            *dropper = false;
        }
        place(ui, "X", list, picked, |o| place_of(o).0);
        place(ui, "Y", list, picked, |o| place_of(o).1);
        slider(ui, t!("tools.width"), list, picked, |o| Some(sides(o)?.0), 0.0..=1.0);
        slider(ui, t!("tools.height"), list, picked, |o| Some(sides(o)?.1), 0.0..=1.0);
        slider(ui, t!("tools.size"), list, picked, size, 0.01..=0.4);
        slider(ui, t!("tools.designer_spacing"), list, picked, spacing, -0.1..=1.0);
        shared(ui, t!("tools.bold"), list, picked, bold, |ui, b, mixed| {
            // Clicked while they differ, it makes them all bold.
            let mut on = *b && !mixed;
            let tick = ui.add(egui::Checkbox::new(&mut on, t!("tools.bold")).indeterminate(mixed));
            if tick.changed() {
                *b = on;
            }
            tick.changed()
        });
        slider(ui, t!("tools.opacity"), list, picked, opacity, 0..=255);
        let mut use_as = TitleMask::Off;
        let label = t!("tools.designer_mask");
        shared(ui, label, list, picked, mask, |ui, m, _| {
            ui.label(label);
            ui.selectable_value(m, TitleMask::Off, t!("tools.designer_mask_off"));
            ui.selectable_value(m, TitleMask::Inside, t!("tools.designer_mask_on"));
            ui.selectable_value(m, TitleMask::Outside, t!("tools.inverted"));
            use_as = *m;
            false
        });
        let hint = match use_as {
            TitleMask::Off => return,
            TitleMask::Inside => t!("tools.designer_mask_inside"),
            TitleMask::Outside => t!("tools.designer_mask_outside"),
        };
        ui.label(RichText::new(hint).small().color(DIM));
    }
}

impl Pictures<'_> {
    fn pick(&self, ui: &mut egui::Ui, on_output: &mut bool) -> Option<[u8; 3]> {
        ui.horizontal(|ui| {
            ui.selectable_value(on_output, false, t!("input_settings.preview"));
            ui.selectable_value(on_output, true, t!("input_settings.output"));
        });
        let Some(tex) = (if *on_output { self.output } else { self.preview }) else {
            ui.label(RichText::new(t!("tools.designer_no_picture")).color(DIM));
            return None;
        };
        ui.label(RichText::new(t!("tools.designer_pick_colour")).small().color(DIM));
        let width = ui.available_width().min(640.0);
        pick_colour(ui, tex, vec2(width, width / self.aspect), || {
            if *on_output {
                Some(self.engine.program.lock().unwrap().clone())
            } else {
                self.engine.preview.lock().unwrap().clone()
            }
        })
    }
}

fn row_name(n: usize, o: &TitleObject) -> String {
    let what = match o {
        TitleObject::Text { text, .. } if text.trim().is_empty() => t!("tools.default_text").into(),
        TitleObject::Text { text, .. } => text.clone(),
        TitleObject::Rect { .. } => t!("tools.shape").into(),
        TitleObject::Image { path, .. } => {
            t!("tools.designer_image", file = file_name(std::path::Path::new(path)))
        }
    };
    let name = format!("{}. {what}", n + 1);
    if o.mask() == TitleMask::Off { name } else { t!("tools.designer_masking", name = name) }
}

fn colour(o: &mut TitleObject) -> Option<&mut [u8; 3]> {
    match o {
        TitleObject::Text { color, .. } | TitleObject::Rect { color, .. } => Some(color),
        TitleObject::Image { .. } => None,
    }
}

fn size(o: &mut TitleObject) -> Option<&mut f32> {
    if let TitleObject::Text { size, .. } = o { Some(size) } else { None }
}

fn spacing(o: &mut TitleObject) -> Option<&mut f32> {
    if let TitleObject::Text { spacing, .. } = o { Some(spacing) } else { None }
}

fn bold(o: &mut TitleObject) -> Option<&mut bool> {
    if let TitleObject::Text { bold, .. } = o { Some(bold) } else { None }
}

fn opacity(o: &mut TitleObject) -> Option<&mut u8> {
    if let TitleObject::Rect { alpha, .. } = o { Some(alpha) } else { None }
}

fn sides(o: &mut TitleObject) -> Option<(&mut f32, &mut f32)> {
    match o {
        TitleObject::Rect { w, h, .. } | TitleObject::Image { w, h, .. } => Some((w, h)),
        TitleObject::Text { .. } => None,
    }
}

fn mask(o: &mut TitleObject) -> Option<&mut TitleMask> {
    let (TitleObject::Text { mask, .. } | TitleObject::Rect { mask, .. } | TitleObject::Image { mask, .. }) =
        o;
    Some(mask)
}

fn place_of(o: &mut TitleObject) -> (&mut f32, &mut f32) {
    let (TitleObject::Text { x, y, .. } | TitleObject::Rect { x, y, .. } | TitleObject::Image { x, y, .. }) =
        o;
    (x, y)
}

/// Gives `to` the settings of `from` it has too. Its text or picture, its
/// place and its use as a mask are what it is, not how it looks: they stay.
fn paste(from: &TitleObject, to: &mut TitleObject) {
    fn carry<T: Copy>(
        from: &TitleObject,
        to: &mut TitleObject,
        field: impl Fn(&mut TitleObject) -> Option<&mut T>,
    ) {
        if let (Some(v), Some(t)) = (field(&mut from.clone()).copied(), field(to)) {
            *t = v;
        }
    }
    carry(from, to, colour);
    carry(from, to, size);
    carry(from, to, spacing);
    carry(from, to, bold);
    carry(from, to, opacity);
    carry(from, to, |o| Some(sides(o)?.0));
    carry(from, to, |o| Some(sides(o)?.1));
}

fn chosen_mut<'a>(
    list: &'a mut [TitleObject],
    picked: &'a [bool],
) -> impl DoubleEndedIterator<Item = &'a mut TitleObject> {
    list.iter_mut().zip(picked).filter(|(_, p)| **p).map(|(o, _)| o)
}

/// One control for a setting all the chosen objects have, and nothing when one
/// of them lacks it; true when shown. It shows the value of the object nearest
/// the front, and writes to them all only once moved, or when `show` says so.
fn shared<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    label: &str,
    list: &mut [TitleObject],
    picked: &[bool],
    field: impl Fn(&mut TitleObject) -> Option<&mut T>,
    show: impl FnOnce(&mut egui::Ui, &mut T, bool) -> bool,
) -> bool {
    let values: Option<Vec<T>> = chosen_mut(list, picked).rev().map(|o| field(o).copied()).collect();
    let Some((&first, others)) = values.as_ref().and_then(|v| v.split_first()) else { return false };
    let mixed = others.iter().any(|v| *v != first);
    let mut value = first;
    let mut write = false;
    ui.horizontal_wrapped(|ui| {
        write = show(ui, &mut value, mixed);
        if mixed {
            let same =
                ui.small_button(t!("tools.designer_same")).on_hover_text(t!("tools.designer_same_tip"));
            write |= named(same, t!("tools.designer_same_named", what = label)).clicked();
        }
    });
    if write || value != first {
        chosen_mut(list, picked).filter_map(field).for_each(|v| *v = value);
    }
    true
}

/// A value out of the slider's range stays as saved until someone moves it.
fn slider<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    label: &str,
    list: &mut [TitleObject],
    picked: &[bool],
    field: impl Fn(&mut TitleObject) -> Option<&mut T>,
    range: std::ops::RangeInclusive<T>,
) {
    shared(ui, label, list, picked, field, |ui, v, _| {
        ui.add(Slider::new(v, range).clamping(SliderClamping::Edits).text(label));
        false
    });
}

/// Moves the chosen objects together: the slider is the edge of the group, and
/// stops where the first of them would leave the picture.
fn place(
    ui: &mut egui::Ui,
    label: &str,
    list: &mut [TitleObject],
    picked: &[bool],
    axis: impl Fn(&mut TitleObject) -> &mut f32,
) {
    let all: Vec<f32> = chosen_mut(list, picked).map(|o| *axis(o)).collect();
    let low = all.iter().copied().fold(f32::INFINITY, f32::min);
    let high = all.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut at = low;
    let range = 0.0..=(1.0 - (high - low)).max(0.0);
    ui.add(Slider::new(&mut at, range).clamping(SliderClamping::Edits).text(label));
    if at != low {
        chosen_mut(list, picked).map(axis).for_each(|v| *v = at + (*v - low));
    }
}
