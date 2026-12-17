//! The two monitors and the transition column between them.

use super::*;

impl App {
    pub(super) fn monitors(&mut self, ui: &mut egui::Ui, project: &Project) {
        let area = ui.available_rect_before_wrap();
        let half = (area.width() - MID_W) / 2.0;
        let aspect = project.out_w as f32 / project.out_h.max(1) as f32;
        const CONTROLS_H: f32 = 22.0;
        let usable_h = area.height() - HEADER_H - CONTROLS_H;
        let mon_w = (half - 24.0).min(usable_h * aspect).max(120.0);
        let mon_h = mon_w / aspect + HEADER_H;
        let top = area.top() + ((area.height() - mon_h - CONTROLS_H) / 2.0).max(0.0);
        let left = area.left() + (half - mon_w) / 2.0;
        let right = area.right() - half + (half - mon_w) / 2.0;

        let name_of = |id: Option<u64>| {
            id.and_then(|i| project.inputs.iter().find(|x| x.id == i))
                .map_or(String::new(), |i| i.name.clone())
        };
        let l = Rect::from_min_size(pos2(left, top), vec2(mon_w, mon_h));
        let r = Rect::from_min_size(pos2(right, top), vec2(mon_w, mon_h));
        let safe = self.safe_area;
        let tex = self.preview_tex.as_ref();
        let name = name_of(project.preview);
        let clicks = draw_monitor(ui, l, tex, &name, ORANGE, "apercu", true, safe);
        if clicks.gear {
            self.editing = project.preview;
        }
        if clicks.safe {
            self.safe_area = (self.safe_area + 1) % SAFE_AREAS;
        }
        if clicks.scopes {
            self.scope_open = !self.scope_open;
        }
        let tex = self.program_tex.as_ref();
        let name = name_of(project.program);
        if draw_monitor(ui, r, tex, &name, GREEN, "direct", false, 0).gear {
            self.editing = project.program;
        }
        // Inputs with a timeline get position and play controls underneath.
        for (rect, id, salt) in [(l, project.preview, "ctl-apercu"), (r, project.program, "ctl-direct")] {
            let timed =
                id.and_then(|i| project.inputs.iter().find(|x| x.id == i)).filter(|i| i.kind.has_timeline());
            if let Some((input, rt)) = timed.and_then(|i| Some((i.key_id(), self.engine.rt(i.id)?))) {
                let bar = Rect::from_min_size(rect.left_bottom() + vec2(0.0, 2.0), vec2(rect.width(), 20.0));
                let mut c = ui.new_child(egui::UiBuilder::new().id_salt(salt).max_rect(bar));
                let click = video_controls(&mut c, rt.is_playing(), rt.pos_ms(), rt.dur_ms(), bar.width());
                self.video_click(&input, click);
            }
        }

        let col = Rect::from_min_size(
            pos2(area.center().x - MID_W / 2.0 + 8.0, area.top()),
            vec2(MID_W - 16.0, area.height()),
        );
        let layout = egui::Layout::top_down(egui::Align::Center);
        let builder = egui::UiBuilder::new().id_salt("transitions").max_rect(col).layout(layout);
        let mut mid = ui.new_child(builder);
        self.transition_panel(&mut mid, project);
    }

    fn transition_panel(&mut self, ui: &mut egui::Ui, project: &Project) {
        let width = ui.available_width();
        let clocks = project.show_clocks;
        let fixed = if clocks { 150.0 } else { 80.0 };
        let btn_h = ((ui.available_height() - fixed) / 7.0 - 5.0).clamp(20.0, 30.0);
        ui.spacing_mut().item_spacing = vec2(3.0, 5.0);
        ui.add_space(2.0);
        let quick = column_button(ui, t!("switcher.go_live"), width, btn_h, false);
        if quick.on_hover_text(t!("switcher.go_live_tip")).clicked() {
            self.with(|s| s.quick_play_preview(Instant::now()));
        }
        if column_button(ui, t!("switcher.cut"), width, btn_h, false).clicked() {
            self.with(State::cut);
        }
        for slot in 0..4 {
            self.transition_button(ui, project, slot, width, btn_h);
        }
        let ftb = self.with(|s| s.ftb);
        if column_button(ui, t!("switcher.fade_to_black"), width, btn_h, ftb).clicked() {
            self.with(|s| s.ftb = !s.ftb);
        }
        // Overlay channels: 1 to 8, on with the input in Preview, or off.
        for row in 0..2 {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.add_space((width - 4.0 * 24.0 - 6.0) / 2.0);
                for slot in row * 4..row * 4 + 4 {
                    self.overlay_button(ui, project, slot);
                }
            });
        }
        let mut t = self.with(|s| s.tbar);
        ui.spacing_mut().slider_width = width - 6.0;
        let bar = egui::Slider::new(&mut t, 0.0..=1.0).show_value(false);
        let r = ui.add(bar).on_hover_text(t!("switcher.tbar_tip"));
        if r.drag_stopped() && t >= 0.98 {
            self.with(|s| s.set_tbar(1.0));
        } else if r.changed() {
            self.with(|s| s.set_tbar(t.min(0.99)));
        }
        if clocks {
            self.production_clocks(ui, project, width);
        }
    }

    fn transition_button(&mut self, ui: &mut egui::Ui, project: &Project, slot: usize, width: f32, h: f32) {
        let t = project.trans[slot];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            if column_button(ui, &t.kind.label(), width - 17.0, h, false).clicked() {
                self.with(|s| s.auto(Instant::now(), slot));
            }
            let open = egui::Button::new("").fill(BTN).min_size(vec2(16.0, h));
            let menu = egui::containers::menu::MenuButton::from_button(open);
            let (resp, _) = menu.ui(ui, |ui| {
                ui.set_min_width(170.0);
                let mut ms = t.ms;
                let d = egui::DragValue::new(&mut ms).range(50..=10000).speed(10).suffix(" ms");
                if ui.add(d).changed() {
                    self.with(|s| s.project.trans[slot].ms = ms);
                }
                ui.separator();
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for kind in TransKind::ALL {
                        if ui.selectable_label(t.kind == kind, kind.label()).clicked() {
                            self.with(|s| s.project.trans[slot].kind = kind);
                            ui.close();
                        }
                    }
                    ui.separator();
                    for n in 0..8 {
                        let kind = TransKind::Stinger(n);
                        if ui.selectable_label(t.kind == kind, kind.label()).clicked() {
                            self.with(|s| s.project.trans[slot].kind = kind);
                            ui.close();
                        }
                    }
                });
            });
            draw_down_arrow(ui, resp.rect.center());
        });
    }

    fn overlay_button(&mut self, ui: &mut egui::Ui, project: &Project, slot: usize) {
        let on = project.overlays[slot].is_some();
        let fill = if on { GREEN } else { BTN };
        let label = RichText::new(format!("{}", slot + 1)).size(11.0).color(Color32::WHITE);
        let b = egui::Button::new(label).fill(fill).min_size(vec2(24.0, 18.0));
        let name = |id: Option<u64>| {
            id.and_then(|id| project.inputs.iter().find(|i| i.id == id)).map(|i| i.name.clone())
        };
        let shown = name(project.overlays[slot])
            .or_else(|| name(project.overlay_last[slot]).map(|n| t!("switcher.overlay_last", name = n)))
            .unwrap_or_else(|| t!("switcher.overlay_takes_preview").to_string());
        let r = ui.add(b).on_hover_text(shown);
        let r = named(r, t!("switcher.channel", n = slot + 1));
        if r.clicked() {
            self.with(|s| s.overlay_button(Instant::now(), slot));
        }
    }

    /// The panel of two clocks below the T-bar.
    fn production_clocks(&mut self, ui: &mut egui::Ui, project: &Project, width: f32) {
        let (rect, resp) = ui.allocate_exact_size(vec2(width - 6.0, 62.0), Sense::click());
        if resp.on_hover_text(t!("switcher.clocks_tip")).double_clicked() {
            self.clocks_open = true;
        }
        let half = rect.height() / 2.0;
        for (n, cfg) in project.clocks.iter().enumerate() {
            let (text, tint) = self.clock_text(cfg);
            let r = Rect::from_min_size(rect.min + vec2(0.0, n as f32 * half), vec2(rect.width(), half));
            let (bg, fg) =
                if cfg.inverted { (Color32::WHITE, Color32::BLACK) } else { (Color32::BLACK, tint) };
            ui.painter().rect_filled(r, 0.0, bg);
            let size = if n == 0 { 20.0 } else { 15.0 };
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(size),
                fg,
            );
        }
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
    }

    fn clock_text(&self, c: &ClockCfg) -> (String, Color32) {
        let r = self.with(|s| self.engine.clock_readings(s, Instant::now()));
        let (text, [r, g, b]) = crate::production_clock::text_of(c, &r);
        (text, Color32::from_rgb(r, g, b))
    }
}
