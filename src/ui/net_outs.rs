//! The NDI and OMT outputs in the settings: one row each, started and stopped
//! alone or together.

use super::settings::route_name;
use super::*;
use crate::net_outs::NET_OUTS;

fn has_own_sound(route: Route, p: &Project) -> bool {
    matches!(route, Route::Input(id) if p.inputs.iter().any(|i| i.id == id && i.kind.has_audio()))
}

fn sound_name(sound: NetSound) -> &'static str {
    match sound {
        NetSound::Bus(b) => BUS_LETTERS.get(b as usize).copied().unwrap_or(t!("model.audio_pick.master")),
        NetSound::Input => t!("settings.net_own_sound"),
        NetSound::Master => t!("model.audio_pick.master"),
    }
}

impl App {
    pub(super) fn net_outputs(&mut self, ui: &mut egui::Ui, p: &mut Project) {
        ui.label(RichText::new(t!("settings.net_title", most = NET_OUTS)).strong());
        let status = self.engine.net_status();
        let (mut switch, mut remove) = (None, None);
        if !p.net_outs.is_empty() {
            egui::Grid::new("net_outs").show(ui, |ui| {
                ui.label("");
                ui.label("");
                for title in [t!("settings.net_name"), t!("settings.net_picture"), t!("settings.net_sound")] {
                    ui.label(RichText::new(title).small().color(DIM));
                }
                ui.end_row();
                for n in 0..p.net_outs.len() {
                    let on = status.iter().any(|o| o.entry == Some(n));
                    let mut o = p.net_outs[n].clone();
                    self.net_output(ui, p, n, &mut o);
                    p.net_outs[n] = o;
                    let label = if on { t!("settings.net_stop_one") } else { t!("settings.net_start_one") };
                    let button = ui.small_button(label);
                    let said = if on {
                        t!("settings.net_stop_n", n = n + 1)
                    } else {
                        t!("settings.net_start_n", n = n + 1)
                    };
                    if named(button, said).clicked() {
                        switch = Some((n, on));
                    }
                    let away = ui.small_button(t!("settings.remove"));
                    if named(away, t!("settings.net_remove_n", n = n + 1)).clicked() {
                        remove = Some((n, on));
                    }
                    ui.end_row();
                }
            });
        }
        for n in 0..p.net_outs.len() {
            if let Some(other) = p.net_outs.clash(n).filter(|other| *other < n) {
                let line = t!("settings.net_same_name", a = other + 1, b = n + 1);
                ui.label(RichText::new(line).small().color(RED));
            }
        }
        if p.net_outs.len() < NET_OUTS && ui.button(t!("settings.net_add")).clicked() {
            p.net_outs.add();
        }
        for o in &status {
            let line =
                t!("settings.net_connections", net = o.net.label(), name = o.name, count = o.connections);
            ui.label(RichText::new(line).small().color(DIM));
        }
        let idle = |n: usize| !status.iter().any(|o| o.entry == Some(n));
        let more = p.net_outs.iter().enumerate().any(|(n, o)| o.enabled && idle(n));
        ui.horizontal(|ui| {
            if (status.is_empty() || more) && ui.button(t!("settings.net_start")).clicked() {
                self.call("StartNetOutput", &Args::new());
            }
            if !status.is_empty()
                && ui.button(t!("settings.net_stop")).clicked()
                && !self.padlocked(bars::Guarded::Stop)
            {
                self.call("StopNetOutput", &Args::new());
            }
        });
        if !status.is_empty() {
            ui.label(RichText::new(t!("settings.net_rename_note")).small().color(DIM));
        }
        if let Some((n, on)) = switch
            && !(on && self.padlocked(bars::Guarded::Stop))
        {
            let name = if on { "StopNetOutput" } else { "StartNetOutput" };
            self.call(name, &Args::new().value(&(n + 1).to_string()));
        }
        if let Some((n, on)) = remove
            && !(on && self.padlocked(bars::Guarded::Stop))
        {
            self.engine.remove_net_out(n);
            p.net_outs.remove(n);
        }
    }

    /// The settings of output `n`, in the first cells of its row.
    fn net_output(&self, ui: &mut egui::Ui, p: &Project, n: usize, o: &mut NetOutCfg) {
        let n = n + 1;
        named(ui.checkbox(&mut o.enabled, n.to_string()), t!("settings.net_tick_n", n = n));
        let kind = egui::ComboBox::from_id_salt(("net_kind", n))
            .width(56.0)
            .selected_text(o.net.label())
            .show_ui(ui, |ui| {
                for net in Net::ALL {
                    ui.selectable_value(&mut o.net, net, net.label());
                }
            });
        kind.response.on_hover_text(t!("settings.net_kind_n", n = n));
        let name =
            ui.add_sized([130.0, 20.0], egui::TextEdit::singleline(&mut o.name).id_salt(("net_name", n)));
        named(name, t!("settings.net_name_n", n = n));
        let shown = route_name(o.route, p);
        let route =
            egui::ComboBox::from_id_salt(("net_route", n)).width(110.0).truncate().selected_text(shown);
        let route = route.show_ui(ui, |ui| self.route_list(ui, &mut o.route, p));
        route.response.on_hover_text(t!("settings.net_picture_n", n = n));
        let own = has_own_sound(o.route, p);
        if o.sound == NetSound::Input && !own {
            o.sound = NetSound::Master;
        }
        let shown = sound_name(o.sound);
        let sound =
            egui::ComboBox::from_id_salt(("net_sound", n)).width(105.0).truncate().selected_text(shown);
        let sound = sound.show_ui(ui, |ui| {
            let buses = (1..=BUSES as u8).map(NetSound::Bus);
            for sound in std::iter::once(NetSound::Master).chain(buses) {
                ui.selectable_value(&mut o.sound, sound, sound_name(sound));
            }
            if own {
                ui.selectable_value(&mut o.sound, NetSound::Input, sound_name(NetSound::Input))
                    .on_hover_text(t!("settings.net_own_sound_hint"));
            }
        });
        sound.response.on_hover_text(t!("settings.net_sound_n", n = n));
    }
}
