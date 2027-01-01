//! Interface tests: the real window and engine, driven by real clicks.

use super::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::thread::sleep;

/// Tests find widgets by their French text, whatever language this computer speaks.
fn saved(project: Project) -> Saved {
    Saved { language: "fr".into(), ..Saved::fresh(project) }
}

fn desk(project: Project) -> Harness<'static, App> {
    // Steps short enough for two clicks to count as a double click.
    let builder =
        Harness::builder().with_size(vec2(2200.0, 1100.0)).with_step_dt(0.05).with_accessibility_check(false);
    let mut h =
        builder.build_eframe(move |cc| App::assemble(cc, saved(project), None, "", None, None, false));
    h.run_steps(4);
    h
}

fn small_project() -> Project {
    let mut p = Project::sample();
    p.out_w = 320;
    p.out_h = 180;
    p.inputs.iter_mut().for_each(|i| i.compact = false);
    for t in &mut p.trans {
        t.ms = 60;
    }
    p.quick_play.ms = 60;
    p
}

/// How long a test waits for something other threads do. It is the limit of a
/// failure, not an expected time: a machine busy with builds and other tests
/// can take several seconds for what takes milliseconds alone, and a wait
/// ends the moment its condition holds.
const LIMIT: Duration = Duration::from_secs(30);

fn click(h: &mut Harness<'static, App>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn wait_ms(ms: u64) {
    sleep(Duration::from_millis(ms));
}

fn wait(h: &mut Harness<'static, App>, ms: u64) {
    sleep(Duration::from_millis(ms));
    h.run_steps(3);
}

/// Live threads take their time, more so with many tests running at once.
fn wait_for_air(h: &mut Harness<'static, App>, target: Option<u64>, what: &str) {
    let deadline = Instant::now() + LIMIT;
    while h.state().with(|s| s.project.program != target || s.trans.is_some()) {
        assert!(Instant::now() < deadline, "{what} n'est pas arrivé au direct");
        wait(h, 20);
    }
}

fn project(h: &Harness<'static, App>) -> Project {
    h.state().with(|s| s.project.clone())
}

fn end(h: Harness<'static, App>) {
    h.state().engine.shutdown();
}

/// The reported bug: hide a channel, reshow it, the same input comes back.
#[test]
fn a_channel_brings_back_what_it_showed_not_the_preview() {
    let mut h = desk(small_project());
    click(&mut h, "Incrustation 1 Bandeau titre");
    assert_eq!(project(&h).overlays[0], Some(11));
    click(&mut h, "Entrée CAM 2");
    assert_eq!(project(&h).preview, Some(2));

    click(&mut h, "Canal 1");
    assert_eq!(project(&h).overlays[0], None);
    click(&mut h, "Canal 1");
    assert_eq!(project(&h).overlays[0], Some(11), "must not take the preview");
    click(&mut h, "Canal 1");
    click(&mut h, "Canal 1");
    assert_eq!(project(&h).overlays[0], Some(11), "still the same on a second round");
    end(h);
}

#[test]
fn an_unused_channel_takes_the_preview() {
    let mut h = desk(small_project());
    click(&mut h, "Entrée Horloge");
    click(&mut h, "Canal 5");
    assert_eq!(project(&h).overlays[4], Some(14));
    end(h);
}

#[test]
fn each_channel_keeps_its_own_memory() {
    let mut h = desk(small_project());
    click(&mut h, "Incrustation 2 Bandeau titre");
    click(&mut h, "Incrustation 3 Horloge");
    click(&mut h, "Canal 2");
    click(&mut h, "Canal 3");
    click(&mut h, "Canal 3");
    click(&mut h, "Canal 2");
    let p = project(&h);
    assert_eq!(p.overlays[1], Some(11));
    assert_eq!(p.overlays[2], Some(14));
    end(h);
}

#[test]
fn card_overlay_buttons_toggle_and_replace() {
    let mut h = desk(small_project());
    click(&mut h, "Incrustation 8 Bandeau titre");
    assert_eq!(project(&h).overlays[7], Some(11));
    click(&mut h, "Incrustation 8 Horloge");
    assert_eq!(project(&h).overlays[7], Some(14));
    click(&mut h, "Incrustation 8 Horloge");
    assert_eq!(project(&h).overlays[7], None);
    click(&mut h, "Canal 8");
    assert_eq!(project(&h).overlays[7], Some(14), "the one shown last");
    end(h);
}

#[test]
fn a_closed_input_does_not_come_back_on_a_channel() {
    let mut h = desk(small_project());
    click(&mut h, "Incrustation 1 Horloge");
    click(&mut h, "Canal 1");
    click(&mut h, "Fermer Horloge");
    click(&mut h, "Entrée CAM 2");
    click(&mut h, "Canal 1");
    assert_eq!(project(&h).overlays[0], Some(2));
    end(h);
}

#[test]
fn clicking_a_card_previews_and_cut_swaps() {
    let mut h = desk(small_project());
    click(&mut h, "Entrée CAM 3");
    assert_eq!(project(&h).preview, Some(3));
    let before = project(&h).program;
    click(&mut h, "Coupe");
    let p = project(&h);
    assert_eq!(p.program, Some(3));
    assert_eq!(p.preview, before);
    end(h);
}

#[test]
fn quick_play_and_every_transition_button_reach_air() {
    let mut h = desk(small_project());
    for button in ["Passer au direct", "Fondu", "Fusion", "Rideau", "Zoom"] {
        let target = project(&h).preview;
        click(&mut h, button);
        wait_for_air(&mut h, target, button);
    }
    end(h);
}

#[test]
fn card_go_and_card_cut_work_on_their_own_input() {
    let mut h = desk(small_project());
    click(&mut h, "GO CAM 3");
    wait_for_air(&mut h, Some(3), "GO");
    click(&mut h, "Coupe CAM 2");
    assert_eq!(project(&h).program, Some(2));
    end(h);
}

#[test]
fn fade_to_black_turns_on_and_off() {
    let mut h = desk(small_project());
    click(&mut h, "Fondu au noir");
    assert!(h.state().with(|s| s.ftb));
    click(&mut h, "Fondu au noir");
    assert!(!h.state().with(|s| s.ftb));
    end(h);
}

#[test]
fn a_production_clock_can_show_the_show_and_its_buttons_start_pause_and_reset_it() {
    let mut h = desk(small_project());
    h.state_mut().with(|s| s.project.clocks[0].precision = 0);
    h.state_mut().clocks_open = true;
    h.run_steps(3);
    h.get_all_by_label("Émission").next().unwrap().click();
    h.run_steps(3);
    assert_eq!(project(&h).clocks[0].kind, ClockType::Show);
    assert_eq!(project(&h).clocks[0].precision, 1, "minutes would look frozen, so it moves to seconds");
    assert!(!h.state().with(|s| s.clock.running()));
    click(&mut h, "Émission Démarrer");
    assert!(h.state().with(|s| s.clock.running()), "start runs it");
    wait(&mut h, 1100);
    let seen = h.state().with(|s| s.clock.elapsed(Instant::now()));
    assert!(seen >= Duration::from_secs(1), "it counts: {seen:?}");
    click(&mut h, "Émission Pause");
    assert!(!h.state().with(|s| s.clock.running()), "pause stops it");
    click(&mut h, "Émission Démarrer");
    assert!(h.state().with(|s| s.clock.running()), "and it resumes");
    click(&mut h, "Émission Remettre à zéro");
    let (running, spent) = h.state().with(|s| (s.clock.running(), s.clock.elapsed(Instant::now())));
    assert!(!running && spent == Duration::ZERO, "reset stops it at zero");
    end(h);
}

/// Added from the menu, a production clock opens its settings, where the
/// clock it shows is picked; the message typed in the Clocks window reaches
/// the desk, and is cleared from there.
#[test]
fn a_production_clock_is_added_from_the_menu_and_the_clocks_window_sends_the_message() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Couleur et mires");
    click(&mut h, "Horloge de production");
    let id = project(&h).inputs.iter().find(|i| matches!(i.kind, Kind::ProductionClock { .. })).map(|i| i.id);
    let id = id.expect("the menu adds a production clock");
    assert_eq!(h.state().editing, Some(id), "its settings open at once");
    click(&mut h, "Afficher l'horloge de production 2");
    let kind = project(&h).inputs.iter().find(|i| i.id == id).unwrap().kind.clone();
    assert_eq!(kind, Kind::ProductionClock { clock: 1 });
    click(&mut h, "Horloges et message…");
    h.get_by_label("Texte du message").focus();
    h.run_steps(2);
    h.get_by_label("Texte du message").type_text("2 minutes");
    h.run_steps(2);
    click(&mut h, "Envoyer le message");
    assert_eq!(h.state().with(|s| s.clock_message.clone()), "2 minutes");
    assert!(h.query_by_label_contains("Affiché : 2 minutes").is_some(), "the window says what is shown");
    click(&mut h, "Effacer le message");
    assert_eq!(h.state().with(|s| s.clock_message.clone()), "");
    end(h);
}

#[test]
fn loading_a_project_does_not_reset_a_running_show_clock() {
    let h = desk(small_project());
    let engine = h.state().engine.clone();
    engine.call("StartShowClock", &Args::new()).unwrap();
    wait_ms(1100);
    let before = engine.state.lock().unwrap().clock.elapsed(Instant::now());
    engine.load_project(Project::blank());
    let s = engine.state.lock().unwrap();
    assert!(s.clock.running(), "still running");
    assert!(s.clock.elapsed(Instant::now()) >= before, "and not back at zero");
    drop(s);
    end(h);
}

#[test]
fn tabs_filter_and_search_narrow_the_cards() {
    let mut h = desk(small_project());
    click(&mut h, "TEXTES");
    assert!(h.query_by_label("Entrée CAM 1").is_none());
    assert!(h.query_by_label("Entrée Bandeau titre").is_some());
    click(&mut h, "Tout");
    assert!(h.query_by_label("Entrée CAM 1").is_some());
    h.state_mut().search = "horl".into();
    h.run_steps(3);
    assert!(h.query_by_label("Entrée CAM 1").is_none());
    assert!(h.query_by_label("Entrée Horloge").is_some());
    end(h);
}

#[test]
fn closing_then_undo_restores_the_input_and_its_place_in_scenes() {
    let mut h = desk(small_project());
    let count = project(&h).inputs.len();
    click(&mut h, "Fermer CAM 1");
    assert_eq!(project(&h).inputs.len(), count - 1);
    click(&mut h, "Annuler");
    let p = project(&h);
    assert_eq!(p.inputs.len(), count);
    assert_eq!(p.inputs[0].name, "CAM 1");
    let scene = p.inputs.iter().find(|i| i.name == "2 CAM").unwrap();
    assert!(scene.layers.iter().any(|l| l.input == 1), "the layer comes back too");
    end(h);
}

#[test]
fn the_padlock_protects_inputs() {
    let mut h = desk(small_project());
    click(&mut h, "Cadenas");
    let count = project(&h).inputs.len();
    click(&mut h, "Fermer CAM 1");
    assert_eq!(project(&h).inputs.len(), count);
    click(&mut h, "Cadenas");
    click(&mut h, "Fermer CAM 1");
    assert_eq!(project(&h).inputs.len(), count - 1);
    end(h);
}

#[test]
fn simple_mode_hides_card_buttons_and_returns() {
    let mut h = desk(small_project());
    click(&mut h, "Simple");
    assert!(h.query_by_label("GO CAM 1").is_none());
    click(&mut h, "Avancé");
    assert!(h.query_by_label("GO CAM 1").is_some());
    end(h);
}

#[test]
fn audio_strip_buttons_change_only_sound() {
    let mut h = desk(small_project());
    let version = h.state().with(|s| s.version);
    click(&mut h, "Muet Son de test");
    let tone = |p: &Project| p.inputs.iter().find(|i| i.name == "Son de test").unwrap().audio.clone();
    assert!(!tone(&project(&h)).muted);
    click(&mut h, "Bus A Son de test");
    assert_eq!(tone(&project(&h)).buses & 2, 2);
    click(&mut h, "Suivi Son de test");
    assert!(tone(&project(&h)).follow);
    click(&mut h, "Solo Son de test");
    assert!(h.state().with(|s| !s.solo.is_empty()));
    assert_eq!(h.state().with(|s| s.version), version, "the picture has nothing to redo");
    end(h);
}

fn double_click_at(h: &mut Harness<'static, App>, at: egui::Pos2) {
    h.hover_at(at);
    h.run_steps(1);
    for _ in 0..2 {
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn a_double_click_puts_a_fader_and_a_balance_back() {
    let mut h = desk(small_project());
    let tone = |h: &Harness<'static, App>| {
        let p = project(h);
        let a = &p.inputs.iter().find(|i| i.name == "Son de test").unwrap().audio;
        (a.volume, a.balance)
    };
    let before = project(&h);
    slide(&mut h, "Niveau Son de test", 0.5);
    slide(&mut h, "Balance Son de test", -0.6);
    assert_eq!(tone(&h), (0.5, -0.6));
    for (label, wanted) in [("Niveau Son de test", (1.0, -0.6)), ("Balance Son de test", (1.0, 0.0))] {
        let at = h.get_by_role_and_label(egui::accesskit::Role::Slider, label).rect();
        double_click_at(&mut h, at.left_bottom() + vec2(3.0, -5.0));
        assert_eq!(tone(&h), wanted, "{label}");
    }
    assert_eq!(project(&h).master_level, before.master_level, "the other faders stay");
    end(h);
}

#[test]
fn master_and_bus_strips_mute_and_send() {
    let mut p = small_project();
    p.inputs.iter_mut().find(|i| i.name == "Son de test").unwrap().audio.buses |= 0b10;
    let mut h = desk(p);
    click(&mut h, "Couper ou rétablir la sortie générale");
    assert!(project(&h).master_muted);
    click(&mut h, "Muet Bus A");
    click(&mut h, "Envoyer Bus A vers Général");
    let bus = project(&h).buses[0].clone();
    assert!(bus.muted && bus.send_to_master);
    slide(&mut h, "Niveau Bus A", 0.25);
    assert_eq!(project(&h).buses[0].level, 0.25);
    assert!(!project(&h).buses[1].muted, "the other buses stay");
    end(h);
}

#[test]
fn headphones_switch_before_and_after_the_master_fader() {
    let mut h = desk(small_project());
    let tip = "Le casque entend le Master avant son fader et sa coupure (après ses plug-ins)";
    assert!(!project(&h).headphones_before_master);
    click(&mut h, tip);
    assert!(project(&h).headphones_before_master);
    click(&mut h, tip);
    assert!(!project(&h).headphones_before_master);
    end(h);
}

#[test]
fn new_project_asks_first_and_can_be_cancelled() {
    let mut h = desk(small_project());
    let count = project(&h).inputs.len();
    click(&mut h, "Nouveau");
    click(&mut h, "Annuler");
    assert_eq!(project(&h).inputs.len(), count);
    click(&mut h, "Nouveau");
    click(&mut h, "Tout vider");
    assert!(project(&h).inputs.is_empty());
    end(h);
}

#[test]
fn every_tab_of_input_settings_opens_for_every_kind_of_input() {
    let mut p = small_project();
    let extra = [
        Kind::Image { path: "x.png".into() },
        Kind::Video { path: "x.mp4".into(), looped: true, mark_in: 0, mark_out: 0, rate: 1.0 },
        Kind::AudioFile { path: "x.mp3".into(), looped: false },
        Kind::List { items: Vec::new(), auto_next: true, auto_first: false, looped: false, shuffle: false },
        Kind::Photos { folder: "x".into(), seconds: 0.0 },
        Kind::ImageSequence { first: "x0001.png".into(), fps: 30.0, looped: true },
        Kind::Dvd { path: "C:/introuvable/disque.iso".into(), title: 1 },
        Kind::PowerPoint { path: "x.pptx".into() },
        Kind::Camera { device: "x".into(), ptz_host: String::new(), mode: String::new() },
        Kind::Network { url: "srt://127.0.0.1:1".into(), buffer_ms: 0 },
        Kind::Ndi { source: String::new() },
        Kind::Omt { source: "omt://127.0.0.1:1".into() },
        Kind::Browser { url: "about:blank".into(), alpha: false },
        Kind::Microphone { device: "x".into() },
        Kind::Designed { objects: Vec::new(), anim_ms: 500 },
        Kind::Mix { preview: Some(1), output: Some(2), ms: 500 },
        Kind::Telestrator { background: None },
        crate::sets::new_set(SetLook::Evening),
        Kind::Replay,
        crate::call::new_call(),
    ];
    for (n, kind) in extra.into_iter().enumerate() {
        p.inputs.push(Input::new(100 + n as u64, format!("Essai {n}"), kind));
    }
    let ids: Vec<u64> = p.inputs.iter().map(|i| i.id).collect();
    let mut h = desk(p);
    for id in ids {
        h.state_mut().editing = Some(id);
        for tab in 0..10 {
            h.state_mut().edit_tab = tab;
            h.run_steps(2);
        }
    }
    end(h);
}

/// An input added from the menu used to have its settings closed again at
/// once, as the window read the project from before the click.
#[test]
fn a_web_page_added_from_the_menu_opens_its_settings() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Page web");
    let added = project(&h).inputs.iter().find(|i| matches!(i.kind, Kind::Browser { .. })).map(|i| i.id);
    assert!(added.is_some());
    assert_eq!(h.state().editing, added);
    assert!(h.query_by_label("Adresse de la page").is_some(), "its address can be typed at once");
    end(h);
}

fn calls(h: &Harness<'static, App>) -> Vec<(u64, String)> {
    let p = project(h);
    p.inputs
        .iter()
        .filter_map(|i| match &i.kind {
            Kind::VideoCall { token, .. } => Some((i.id, token.clone())),
            _ => None,
        })
        .collect()
}

/// The link shown is the one the desk answers, a new one shuts the old one
/// out, and two guests never share a link.
#[test]
fn a_video_call_shows_the_link_that_lets_its_guest_in() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Appel vidéo");
    let found = calls(&h);
    assert_eq!(found.len(), 1);
    let (id, first) = found[0].clone();
    assert_eq!(h.state().editing, Some(id), "its settings open at once, link in view");
    let link = |token: &str| format!("https://127.0.0.1:{}/call/{token}", crate::api::HTTP_PORT);
    assert!(h.query_by_label(&link(&first)).is_some(), "shown: {:?}", link(&first));
    assert!(h.state().engine.guest_page(&first).is_some(), "the link shown opens the guest's page");

    click(&mut h, "Nouveau lien");
    let renewed = calls(&h)[0].1.clone();
    assert_ne!(renewed, first);
    assert!(h.query_by_label(&link(&first)).is_none(), "the old link is no longer shown");
    assert!(h.query_by_label(&link(&renewed)).is_some());
    assert!(h.state().engine.guest_page(&first).is_none(), "the old link no longer opens anything");
    assert!(h.state().engine.guest_page(&renewed).is_some());

    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Appel vidéo");
    let both = calls(&h);
    assert_eq!(both.len(), 2);
    assert_ne!(both[0].1, both[1].1, "each guest has a link of their own");
    end(h);
}

/// A copy of a call is a call of its own: one link for both would let the
/// copy's holder into the original's call.
#[test]
fn a_duplicated_call_gets_a_link_of_its_own() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Appel vidéo");
    // What the card's "Dupliquer" does; the card itself may be scrolled away.
    let call = project(&h).inputs.iter().find(|i| matches!(i.kind, Kind::VideoCall { .. })).cloned().unwrap();
    h.state_mut().duplicate_input(&call);
    h.run_steps(3);
    let found = calls(&h);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_ne!(found[0].1, found[1].1, "the copy has a link of its own");
    for (_, token) in &found {
        assert!(h.state().engine.guest_page(token).is_some(), "each link opens its own call");
    }
    end(h);
}

/// In English, a video call's settings say nothing in French, and the way to
/// the network setting is named as that window names it.
#[test]
fn a_video_call_is_set_up_in_english_too() {
    use crate::i18n::{Lang, set_language};
    // Before the desk, so the demo inputs are named in English; after it, as
    // the window starts in the language saved with it.
    set_language(Lang::En);
    let mut h = desk(small_project());
    set_language(Lang::En);
    h.run_steps(2);
    click(&mut h, "Add input");
    click(&mut h, "Video call");
    for shown in
        ["Link to send the guest", "Copy link", "New link", "Waiting for the guest", "Address in the link"]
    {
        assert!(h.query_by_label(shown).is_some(), "{shown}");
    }
    let way = "Only this computer can open this link. For a guest elsewhere, tick “Reachable from the local network” \
               in Settings, Web control, then restart.";
    assert!(h.query_by_label(way).is_some(), "{way}");
    assert_eq!(french_left(&h), Vec::<String>::new(), "French left on screen");
    end(h);
}

#[test]
fn every_settings_tab_and_tool_window_opens() {
    let mut h = desk(small_project());
    h.state_mut().settings_open = true;
    for tab in 0..11 {
        h.state_mut().settings_tab = tab;
        h.run_steps(2);
    }
    h.state_mut().settings_open = false;
    let s = h.state_mut();
    s.playlist_open = true;
    s.overlays_open = true;
    s.categories_open = true;
    s.clocks_open = true;
    s.stats_open = true;
    s.help_open = true;
    s.multi_open = true;
    s.replay_open = true;
    s.scope_open = true;
    h.run_steps(4);
    for pick in 0..16 {
        h.state_mut().overlay_pick = pick;
        h.run_steps(2);
    }
    end(h);
}

/// The overlay's box is dragged over the output to move it, and with Shift to
/// resize it; what is saved follows the pointer.
#[test]
fn an_overlay_picture_is_placed_by_dragging_its_box() {
    let mut p = small_project();
    p.overlay_cfg[2].pip = true;
    p.overlay_cfg[2].placement = Placement { x: 0.1, y: 0.2, scale: 0.4 };
    let mut h = desk(p);
    h.state_mut().overlays_open = true;
    h.state_mut().overlay_pick = 2;
    h.run_steps(4);
    let cfg = |h: &Harness<'static, App>| project(h).overlay_cfg[2];
    let drag = |h: &mut Harness<'static, App>, by: egui::Vec2, modifiers: egui::Modifiers| {
        let from = h.get_by_role_and_label(egui::accesskit::Role::Button, "Incrustation 3").rect().center();
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.hover_at(from);
        h.run_steps(1);
        h.drag_at(from);
        h.run_steps(1);
        for step in 1..=4 {
            h.hover_at(from + by * (step as f32 / 4.0));
            h.run_steps(1);
        }
        h.drop_at(from + by);
        h.run_steps(2);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    };
    // The box is 340 points wide, at the output's 16:9.
    let (w, hgt) = (340.0, 340.0 * 9.0 / 16.0);
    drag(&mut h, vec2(0.25 * w, 0.3 * hgt), egui::Modifiers::NONE);
    let moved = cfg(&h).placement;
    assert!((moved.x - 0.35).abs() < 0.01 && (moved.y - 0.5).abs() < 0.01, "{moved:?}");
    assert_eq!(moved.scale, 0.4, "moving keeps the size");
    drag(&mut h, vec2(-0.1 * w, 0.0), egui::Modifiers::SHIFT);
    let sized = cfg(&h).placement;
    assert!((sized.scale - 0.3).abs() < 0.01, "{sized:?}");
    assert_eq!((sized.x, sized.y), (moved.x, moved.y), "resizing keeps the place");

    let left = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Coupe gauche");
    left.set_value_accesskit(0.5);
    h.run_steps(3);
    assert_eq!(cfg(&h).crop, [0.5, 0.0, 0.0, 0.0]);
    let shown = h.get_by_role_and_label(egui::accesskit::Role::Button, "Incrustation 3").rect();
    assert!((shown.width() - 0.15 * w).abs() < 1.5, "the box is what the crop leaves: {shown:?}");
    drag(&mut h, vec2(-0.9 * w, 0.0), egui::Modifiers::NONE);
    let x = cfg(&h).placement.x;
    assert!((x + 0.55).abs() < 0.01, "a cropped picture reaches the edges: {x}");
    end(h);
}

/// On the smallest main window, the last settings of an overlay are reached by
/// scrolling.
#[test]
fn the_overlay_settings_scroll_on_a_small_window() {
    let mut p = small_project();
    p.overlay_cfg[0].pip = true;
    p.overlay_cfg[0].shape.kind = crate::model::ShapeKind::Rectangle;
    let mut h = desk(p);
    h.set_size(vec2(1100.0, 640.0));
    h.state_mut().overlays_open = true;
    h.state_mut().overlay_pick = 0;
    h.run_steps(4);
    let border = |h: &Harness<'static, App>| h.get_by_label("Bordure").rect();
    assert!(border(&h).bottom() > 640.0, "nothing to scroll to: {:?}", border(&h));
    h.get_by_label("Bordure").scroll_to_me();
    h.run_steps(10);
    assert!(border(&h).bottom() < 640.0, "{:?}", border(&h));
    end(h);
}

/// A shape is chosen on an overlay, on a layer and on an input's alpha mask.
#[test]
fn shapes_are_chosen_on_overlays_layers_and_inputs() {
    use crate::model::{Effect, EffectKind, ShapeKind};
    let mut p = small_project();
    p.overlay_cfg[0].pip = true;
    p.inputs[0].layers = vec![Layer::new(p.inputs[1].id, Placement { x: 0.1, y: 0.1, scale: 0.5 })];
    p.inputs[0].effects = vec![Effect { kind: EffectKind::AlphaMask, enabled: true, ..Effect::default() }];
    let id = p.inputs[0].id;
    let mut h = desk(p);

    h.state_mut().overlays_open = true;
    h.state_mut().overlay_pick = 0;
    h.run_steps(4);
    click_shown(&mut h, "Ellipse");
    click_shown(&mut h, "En faire un cercle");
    click_shown(&mut h, "Inversé (garder l'extérieur)");
    let shape = project(&h).overlay_cfg[0].shape;
    assert_eq!((shape.kind, shape.inverted, shape.h), (ShapeKind::Ellipse, true, 1.0));
    assert!((shape.w * 16.0 / 9.0 - 1.0).abs() < 0.001, "round at 16:9: {shape:?}");
    h.state().engine.state.lock().unwrap().project.overlay_cfg[0].shape.h = 0.06;
    h.run_steps(3);
    click_shown(&mut h, "En faire un cercle");
    let shape = project(&h).overlay_cfg[0].shape;
    assert!((shape.w * 16.0 / 9.0 - shape.h).abs() < 0.001, "round even when small: {shape:?}");
    h.state_mut().overlays_open = false;

    h.state_mut().editing = Some(id);
    h.state_mut().edit_tab = 6;
    h.state_mut().selected_layer = 0;
    h.run_steps(4);
    click_shown(&mut h, "Rectangle");
    let rounded = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Coins arrondis");
    rounded.set_value_accesskit(0.5);
    h.run_steps(3);
    let layer = project(&h).inputs[0].layers[0].shape;
    assert_eq!((layer.kind, layer.rounding), (ShapeKind::Rectangle, 0.5));

    h.state_mut().edit_tab = 4;
    h.run_steps(4);
    assert!(h.query_by_label("Fichier…").is_some(), "the mask is an image until a shape is chosen");
    click_shown(&mut h, "Ellipse");
    assert!(h.query_by_label("Fichier…").is_none());
    assert_eq!(project(&h).inputs[0].effects[0].shape.kind, ShapeKind::Ellipse);
    end(h);
}

fn text_object(text: &str, x: f32, y: f32, size: f32, color: [u8; 3]) -> TitleObject {
    let (text, mask) = (text.into(), TitleMask::Off);
    TitleObject::Text { text, x, y, size, color, bold: false, spacing: 0.0, mask }
}

fn shape_object(x: f32, y: f32, color: [u8; 3]) -> TitleObject {
    TitleObject::Rect { x, y, w: 0.5, h: 0.2, color, alpha: 200, mask: TitleMask::Off }
}

/// The title 50 open in the designer, over a red preview and a blue output.
fn designing(objects: Vec<TitleObject>) -> Harness<'static, App> {
    let mut p = small_project();
    p.inputs.push(Input::new(50, "Titre", Kind::Designed { objects, anim_ms: 500 }));
    p.inputs.push(Input::new(51, "Rouge", Kind::Solid { color: [200, 30, 30] }));
    p.inputs.push(Input::new(52, "Bleu", Kind::Solid { color: [20, 40, 210] }));
    (p.preview, p.program) = (Some(51), Some(52));
    let mut h = desk(p);
    h.state_mut().designer_for = Some(50);
    h.run_steps(4);
    h
}

fn designed(h: &Harness<'static, App>, id: u64) -> Vec<TitleObject> {
    match project(h).inputs.into_iter().find(|i| i.id == id).map(|i| i.kind) {
        Some(Kind::Designed { objects, .. }) => objects,
        other => panic!("{other:?}"),
    }
}

fn click_holding(h: &mut Harness<'static, App>, modifiers: egui::Modifiers, label: &str) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    click(h, label);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(1);
}

fn slide(h: &mut Harness<'static, App>, label: &str, value: f64) {
    h.get_by_role_and_label(egui::accesskit::Role::Slider, label).set_value_accesskit(value);
    h.run_steps(3);
}

/// Several objects are chosen with Ctrl and Shift, or their boxes; a setting
/// changes for all of them and nothing else does, and they move together.
#[test]
fn title_objects_are_chosen_and_set_together() {
    let before = vec![
        shape_object(0.05, 0.6, [20, 24, 34]),
        text_object("Nom", 0.1, 0.65, 0.1, [255, 255, 255]),
        text_object("Rôle", 0.3, 0.8, 0.05, [200, 200, 0]),
    ];
    let mut h = designing(before.clone());
    let objects = |h: &Harness<'static, App>| designed(h, 50);
    assert_eq!(objects(&h), before, "opening the window changes nothing");

    click(&mut h, "2. Nom");
    click_holding(&mut h, egui::Modifiers::COMMAND, "3. Rôle");
    slide(&mut h, "Espacement des lettres", 0.25);
    let mut expected = before.clone();
    for o in &mut expected[1..] {
        if let TitleObject::Text { spacing, .. } = o {
            *spacing = 0.25;
        }
    }
    assert_eq!(objects(&h), expected, "sizes, colours, texts and places stay as different as they were");

    // Dragged with the pointer, over many frames.
    let rail = h.get_by_role_and_label(egui::accesskit::Role::Slider, "X").rect();
    let from = pos2(rail.left() + rail.height() / 2.0 + 0.125 * rail.width(), rail.center().y);
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    for step in 1..=6 {
        h.hover_at(from + vec2(6.0 * step as f32, 0.0));
        h.run_steps(1);
    }
    h.drop_at(from + vec2(36.0, 0.0));
    h.run_steps(2);
    let place = |o: &TitleObject| match o {
        TitleObject::Text { x, y, .. } | TitleObject::Rect { x, y, .. } | TitleObject::Image { x, y, .. } => {
            (*x, *y)
        }
    };
    let moved: Vec<_> = objects(&h).iter().map(place).collect();
    assert_eq!(moved[0], (0.05, 0.6), "the shape was not chosen");
    assert!(moved[1].0 > 0.2, "{moved:?}");
    assert!((moved[2].0 - moved[1].0 - 0.2).abs() < 1e-5, "the gap is kept: {moved:?}");
    assert_eq!((moved[1].1, moved[2].1), (0.65, 0.8));
    slide(&mut h, "X", 1.0);
    let moved: Vec<_> = objects(&h).iter().map(place).collect();
    assert!(
        (moved[2].0 - 1.0).abs() < 1e-5 && (moved[1].0 - 0.8).abs() < 1e-5,
        "even at the edge: {moved:?}"
    );

    // The colours differ: the one shown is that of the object in front.
    click(&mut h, "Égaliser : Couleur");
    let colours = |h: &Harness<'static, App>| {
        let colour = |o: &TitleObject| match o {
            TitleObject::Text { color, .. } | TitleObject::Rect { color, .. } => *color,
            TitleObject::Image { .. } => unreachable!(),
        };
        objects(h).iter().map(colour).collect::<Vec<_>>()
    };
    assert_eq!(colours(&h), [[20, 24, 34], [200, 200, 0], [200, 200, 0]]);
    assert!(h.query_by_label("Égaliser : Couleur").is_none());

    // Only what a shape and texts share is offered once all three are chosen.
    click(&mut h, "Choisir 1. Forme");
    assert!(h.query_by_label("Pipette").is_some());
    let slider = |h: &Harness<'static, App>, label| {
        h.query_by_role_and_label(egui::accesskit::Role::Slider, label).is_some()
    };
    assert!(slider(&h, "Y") && !slider(&h, "Taille") && !slider(&h, "Largeur"));
    click(&mut h, "1. Forme");
    assert!(slider(&h, "Largeur") && !slider(&h, "Taille"));
    click_holding(&mut h, egui::Modifiers::SHIFT, "3. Rôle");
    click(&mut h, "Retirer");
    assert_eq!(objects(&h), []);
    end(h);
}

/// Pasted settings leave each object its text, its place and its mask, and
/// reach the objects of another title.
#[test]
fn copied_settings_are_pasted_on_other_objects() {
    let mut model = text_object("Modèle", 0.1, 0.1, 0.2, [250, 120, 0]);
    if let TitleObject::Text { bold, spacing, mask, .. } = &mut model {
        (*bold, *spacing, *mask) = (true, 0.4, TitleMask::Inside);
    }
    let shape = shape_object(0.2, 0.3, [1, 2, 3]);
    let image =
        TitleObject::Image { path: "logo.png".into(), x: 0.8, y: 0.1, w: 0.1, h: 0.1, mask: TitleMask::Off };
    let start = vec![model.clone(), text_object("Nom", 0.5, 0.6, 0.05, [9, 9, 9]), shape, image.clone()];
    let mut h = designing(start);
    click(&mut h, "1. Modèle (masque)");
    click(&mut h, "Copier les réglages");
    click(&mut h, "2. Nom");
    click_holding(&mut h, egui::Modifiers::SHIFT, "4. Image logo");
    click(&mut h, "Coller les réglages");
    let mut name = text_object("Nom", 0.5, 0.6, 0.2, [250, 120, 0]);
    if let TitleObject::Text { bold, spacing, .. } = &mut name {
        (*bold, *spacing) = (true, 0.4);
    }
    // A shape takes the colour alone, and an image has nothing of a text's.
    let expected = [model, name.clone(), shape_object(0.2, 0.3, [250, 120, 0]), image];
    assert_eq!(designed(&h, 50), expected);

    h.state().with(|s| {
        let objects = vec![text_object("Ailleurs", 0.5, 0.6, 0.05, [9, 9, 9])];
        s.project.inputs.push(Input::new(60, "Autre", Kind::Designed { objects, anim_ms: 500 }));
    });
    h.state_mut().designer_for = Some(60);
    h.run_steps(3);
    click(&mut h, "Coller les réglages");
    if let TitleObject::Text { text, .. } = &mut name {
        *text = "Ailleurs".into();
    }
    assert_eq!(designed(&h, 60), [name]);
    end(h);
}

/// The eyedropper takes the colour clicked in the preview or the output.
#[test]
fn the_title_eyedropper_takes_a_colour_from_the_preview_or_the_output() {
    let texts = ["Un", "Deux"].map(|t| text_object(t, 0.1, 0.1, 0.1, [255; 3]));
    let mut h = designing(texts.to_vec());
    let is = |p: Option<Arc<crate::frame::Frame>>, c: [u8; 3]| p.is_some_and(|f| f.data[..3] == c);
    settle(&mut h, "both monitors show their colour", |h| {
        let e = &h.state().engine;
        let program = e.program.lock().unwrap().clone();
        is(e.preview.lock().unwrap().clone(), [200, 30, 30]) && is(Some(program), [20, 40, 210])
    });
    let colours = |h: &Harness<'static, App>| {
        let colour = |o: &TitleObject| match o {
            TitleObject::Text { color, .. } => *color,
            _ => unreachable!(),
        };
        designed(h, 50).iter().map(colour).collect::<Vec<_>>()
    };
    let window = |h: &mut Harness<'static, App>, label: &str| {
        let button = h.get_all_by_label(label).last().unwrap();
        button.click();
        h.run_steps(3);
    };
    click(&mut h, "Pipette");
    click_shown(&mut h, "Image de la pipette");
    assert_eq!(colours(&h), [[255; 3], [200, 30, 30]], "only the object chosen");
    assert!(h.query_by_label("Image de la pipette").is_none(), "one colour, then it is put away");
    click(&mut h, "Choisir 1. Un");
    click(&mut h, "Pipette");
    window(&mut h, "Sortie");
    click_shown(&mut h, "Image de la pipette");
    assert_eq!(colours(&h), [[20, 40, 210]; 2]);
    end(h);
}

/// An object made a mask cuts the title that is really drawn, and only what is
/// under it: brought behind the others, it cuts nothing.
#[test]
fn a_title_object_becomes_a_mask_and_changes_places() {
    let mut cut = shape_object(0.0, 0.0, [0, 0, 255]);
    if let TitleObject::Rect { h, alpha, .. } = &mut cut {
        (*h, *alpha) = (1.0, 255);
    }
    let mut full = cut.clone();
    if let TitleObject::Rect { w, .. } = &mut full {
        *w = 1.0;
    }
    let mut h = designing(vec![full, cut]);
    let opaque = |h: &Harness<'static, App>, at: f32| {
        let f = h.state().engine.rt(50).and_then(|rt| rt.latest())?;
        Some(f.data[((f.h / 2) * f.w + (at * f.w as f32) as usize) * 4 + 3] == 255)
    };
    let shows = |left: bool, right: bool| {
        move |h: &Harness<'static, App>| (opaque(h, 0.25), opaque(h, 0.75)) == (Some(left), Some(right))
    };
    settle(&mut h, "both shapes are drawn", shows(true, true));
    click_shown(&mut h, "Oui");
    settle(&mut h, "the left half is kept", shows(true, false));
    click_shown(&mut h, "Inversé");
    settle(&mut h, "the right half is kept", shows(false, true));
    click_shown(&mut h, "Reculer");
    assert_eq!(designed(&h, 50)[0].mask(), TitleMask::Outside);
    settle(&mut h, "nothing under it to cut", shows(true, true));
    click_shown(&mut h, "Avancer");
    settle(&mut h, "over the other again", shows(false, true));
    end(h);
}

/// Values no slider reaches, from a file written by hand, are left alone until
/// moved; and a small window still reaches the last setting.
#[test]
fn the_designer_leaves_odd_values_alone_and_scrolls_on_a_small_window() {
    let mut start: Vec<_> =
        (0..12).map(|n| text_object(&format!("Ligne {n}"), 0.1, 0.05 * n as f32, 0.05, [9; 3])).collect();
    start[0] = text_object("Hors cadre", -0.2, 1.3, 0.6, [255; 3]);
    let mut h = designing(start.clone());
    h.set_size(vec2(1100.0, 640.0));
    h.run_steps(4);
    click_shown(&mut h, "1. Hors cadre");
    click_holding(&mut h, egui::Modifiers::SHIFT, "3. Ligne 2");
    h.run_steps(3);
    assert_eq!(designed(&h, 50), start);
    click_shown(&mut h, "Pipette");
    settle(&mut h, "the preview is shown", |h| h.query_by_label("Image de la pipette").is_some());
    let last = h.get_by_label("Inversé").rect();
    assert!(last.bottom() > 640.0, "nothing to scroll to: {last:?}");
    click_shown(&mut h, "Inversé");
    let shown = h.get_by_label("Inversé").rect();
    assert!(shown.bottom() < 640.0 && shown.right() < 1100.0, "{shown:?}");
    assert_eq!(designed(&h, 50)[2].mask(), TitleMask::Outside);
    end(h);
}

/// A moment clicked in the replay window is the one the functions act on, and
/// the cameras ticked there are those a control surface records.
#[test]
fn the_replay_window_shares_its_choices_with_the_functions() {
    let mut h = desk(small_project());
    h.state_mut().replay_open = true;
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "CAM 2").click();
    h.run_steps(3);
    let engine = h.state().engine.clone();
    assert_eq!(engine.replay.lock().unwrap().chosen, [2]);
    {
        let mut r = engine.replay.lock().unwrap();
        let event =
            |start_s: f64| crate::replay::Event { start_s, end_s: start_s + 5.0, ..Default::default() };
        r.events = vec![event(10.0), event(70.0)];
        r.started = Some(Instant::now());
    }
    h.run_steps(3);
    click(&mut h, "00:10 (5.0 s)");
    assert_eq!(engine.replay.lock().unwrap().selected, Some(0));
    engine.call("ReplaySelectNextEvent", &Args::new()).unwrap();
    assert_eq!(engine.replay.lock().unwrap().selected, Some(1));
    engine.replay.lock().unwrap().started = None;
    end(h);
}

/// Sixteen cameras are ticked, some given an offset and one a place among the
/// angles shown together, a moment is set on the last; saved and opened again,
/// a camera keeps its offset wherever it now is in the list.
#[test]
fn the_replay_window_takes_sixteen_angles_and_keeps_their_offsets() {
    use egui::accesskit::Role;
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (160, 90);
    let solid = |id: u64| Input::new(id, format!("Cam {id}"), Kind::Solid { color: [id as u8; 3] });
    p.inputs = (1..=17).map(solid).collect();
    let mut h = desk(p);
    let engine = h.state().engine.clone();
    h.state_mut().replay_open = true;
    h.run_steps(3);
    for n in 1..=17 {
        h.get_by_role_and_label(Role::CheckBox, &format!("Cam {n}")).click();
        h.run_steps(3);
    }
    assert_eq!(engine.replay.lock().unwrap().chosen, (1..=16).collect::<Vec<u64>>(), "and no seventeenth");
    assert!(h.query_by_label("Encodeurs du processeur au démarrage : 16, un par caméra").is_some());

    let set = |h: &mut Harness<'static, App>, name: &str, by: &str| {
        click(h, &format!("Décalage {name}"));
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text(by.into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
    };
    set(&mut h, "Cam 5", "7");
    set(&mut h, "Cam 16", "-4");
    set(&mut h, "Cam 3", "9999");
    {
        let r = engine.replay.lock().unwrap();
        assert_eq!((r.offset(5), r.offset(16), r.offset(3)), (7, -4, crate::replay::MAX_OFFSET));
    }

    let event = crate::replay::Event {
        end_s: 5.0,
        files: (1..=16).map(|n| format!("cam{n}.ts")).collect(),
        inputs: (1..=16).collect(),
        ..Default::default()
    };
    engine.replay.lock().unwrap().events.push(event);
    h.run_steps(3);
    click(&mut h, "Quatre angles");
    click(&mut h, "Angle montré à la place 2");
    click(&mut h, "12. Cam 12");
    let inputs: Vec<u64> = (1..=16).collect();
    assert_eq!(engine.replay.lock().unwrap().shown_together(&inputs, 16), [0, 11, 2, 3]);
    click(&mut h, "Quatre angles");
    let list = |h: &Harness<'static, App>| h.get_by_role(Role::ComboBox).rect().center();
    let at = list(&h);
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(4);
    h.get_by_label("16. Cam 16").scroll_to_me();
    h.run_steps(5);
    click(&mut h, "16. Cam 16");
    assert_eq!(engine.replay.lock().unwrap().events[0].camera, 15);

    let dir = std::env::temp_dir().join(format!("livecraft-ui-replay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("angles.livecraft").to_string_lossy().into_owned();
    h.state_mut().current_file = Some(file.clone());
    // The window lies over the top bar's buttons.
    h.state_mut().replay_open = false;
    h.run_steps(3);
    h.get_all_by_label("Enregistrer")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    h.run_steps(3);
    let mut saved: Project = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    saved.inputs.reverse();
    std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    engine.load_project(Project::blank());
    assert_eq!(engine.replay.lock().unwrap().offset(5), 0, "another project has none of them");
    h.state_mut().open_path(file);
    h.run_steps(3);
    {
        let r = engine.replay.lock().unwrap();
        assert_eq!((r.offset(5), r.offset(16)), (7, -4), "with the cameras in another order");
        assert_eq!(r.shown_together(&inputs, 16), [0, 11, 2, 3]);
    }
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The settings say what composes the picture, and unticking the card really
/// moves the work to the processor without the output stopping.
#[test]
fn the_settings_show_and_switch_what_composes_the_picture() {
    let mut h = desk(small_project());
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 0;
    let engine = h.state().engine.clone();
    let deadline = Instant::now() + LIMIT;
    while *engine.compositor.lock().unwrap() == Compositor::Starting {
        assert!(Instant::now() < deadline, "the mixer never chose");
        wait(&mut h, 20);
    }
    h.run_steps(2);
    assert!(
        h.query_by_label_contains("Sur la carte graphique").is_some()
            || h.query_by_label_contains("Sur le processeur").is_some()
    );

    click(&mut h, "Composer sur la carte graphique");
    assert!(!engine.use_gpu.load(Ordering::Relaxed));
    let deadline = Instant::now() + LIMIT;
    while *engine.compositor.lock().unwrap() != Compositor::Cpu("choisi dans les réglages".into()) {
        assert!(Instant::now() < deadline, "still {:?}", engine.compositor.lock().unwrap());
        wait(&mut h, 20);
    }
    h.run_steps(2);
    assert!(h.query_by_label_contains("Sur le processeur : choisi dans les réglages").is_some());
    assert!(h.query_by_label_contains("restent toujours à la taille du projet").is_some());
    let seq = engine.program_seq.load(Ordering::Acquire);
    click(&mut h, "Coupe");
    let deadline = Instant::now() + LIMIT;
    while engine.program_seq.load(Ordering::Acquire) == seq {
        assert!(Instant::now() < deadline, "no output after the switch");
        wait(&mut h, 20);
    }

    click(&mut h, "Composer sur la carte graphique");
    let deadline = Instant::now() + LIMIT;
    while *engine.compositor.lock().unwrap() == Compositor::Cpu("choisi dans les réglages".into()) {
        assert!(Instant::now() < deadline, "ticking it again changes nothing");
        wait(&mut h, 20);
    }
    // The card again, or why not.
    let deadline = Instant::now() + LIMIT;
    while *engine.compositor.lock().unwrap() == Compositor::Starting {
        assert!(Instant::now() < deadline, "the card never opened again");
        wait(&mut h, 20);
    }
    end(h);
}

/// Each script picks its own language in the settings, and a Rhai script that
/// does not compile says where, under its editor.
#[test]
fn a_script_is_switched_to_rhai_in_the_settings_and_shows_its_error() {
    use crate::model::{Script, ScriptLanguage};
    let mut p = small_project();
    let lines = |name: &str, code: &str| Script {
        name: name.into(),
        code: code.into(),
        language: ScriptLanguage::LineFormat,
    };
    p.scripts = vec![lines("Premier", "let b = ;"), lines("Second", "Cut")];
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = settings::TAB_SCRIPTS;
    h.run_steps(3);
    assert_eq!(
        h.query_all_by_label_contains("colonne 9").count(),
        0,
        "the line format is not checked as Rhai"
    );
    h.get_all_by_role(egui::accesskit::Role::ComboBox).next().unwrap().click();
    h.run_steps(3);
    click(&mut h, "Rhai");
    let scripts = project(&h).scripts;
    assert_eq!(scripts[0].language, ScriptLanguage::Rhai);
    assert_eq!(scripts[1].language, ScriptLanguage::LineFormat, "each script has its own choice");
    assert_eq!(
        h.query_all_by_label_contains("ligne 1, colonne 9").count(),
        1,
        "the error shows under the editor"
    );
    end(h);
}

/// A recording profile for editing is chosen from the recording settings,
/// and hides the bitrate and container it sets itself.
#[test]
fn a_recording_profile_for_editing_is_chosen_in_the_settings() {
    let mut h = desk(small_project());
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 3;
    h.run_steps(3);
    let bitrates = h.query_all_by_label_contains("Vidéo (kb/s)").count();
    assert!(bitrates > 0);
    let containers = h.query_all_by_label("mkv").count();
    assert!(containers > 0);
    h.get_all_by_role(egui::accesskit::Role::ComboBox).next().unwrap().click();
    h.run_steps(3);
    click(&mut h, "AVI MagicYUV (sans perte)");
    assert_eq!(project(&h).records[0].profile, "magicyuv");
    assert_eq!(project(&h).records[0].extension(), "avi");
    assert_eq!(h.query_all_by_label_contains("Pour le montage").count(), 1);
    assert_eq!(
        h.query_all_by_label_contains("Vidéo (kb/s)").count(),
        bitrates / 2,
        "only the other recorder has a bitrate"
    );
    assert_eq!(h.query_all_by_label("mkv").count(), containers / 2, "no container choice either");
    // Back to the standard choice brings them all back.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).next().unwrap().click();
    h.run_steps(3);
    h.get_all_by_label("Standard (conteneur et codec au choix)").last().unwrap().click();
    h.run_steps(3);
    assert_eq!(project(&h).records[0].profile, "");
    assert_eq!(h.query_all_by_label_contains("Vidéo (kb/s)").count(), bitrates);
    assert_eq!(h.query_all_by_label("mkv").count(), containers);
    end(h);
}

/// A recording can be set by quality: choosing it shows the slider in place of
/// the bitrate and saves the mode. An editing profile has no such choice.
#[test]
fn a_recording_is_set_by_quality_from_the_settings() {
    let mut p = small_project();
    p.records[0].codec = "libx264".into();
    p.records[1].codec = "libx264".into();
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 3;
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Qualité (0 à 100)").count(), 0);
    let bitrates = h.query_all_by_label_contains("Vidéo (kb/s)").count();
    assert!(bitrates > 0);
    // The first "Qualité" button belongs to recorder 1.
    h.get_all_by_label("Qualité").next().unwrap().click();
    h.run_steps(3);
    assert_eq!(project(&h).records[0].rate_mode, RateMode::Quality);
    assert_eq!(project(&h).records[1].rate_mode, RateMode::Bitrate, "the other recorder is left alone");
    assert!(h.query_all_by_label_contains("Qualité (0 à 100)").count() > 0, "the slider shows");
    assert_eq!(
        h.query_all_by_label_contains("Vidéo (kb/s)").count(),
        bitrates / 2,
        "in place of the bitrate"
    );
    // An editing profile sets its own rate: no choice, and nothing to act on.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).next().unwrap().click();
    h.run_steps(3);
    click(&mut h, "AVI MagicYUV (sans perte)");
    assert_eq!(h.query_all_by_label_contains("Qualité (0 à 100)").count(), 0);
    assert_eq!(project(&h).records[0].quality(), None);
    end(h);
}

/// The recorder's codec list starts with "Automatic", which is kept in the
/// project when chosen, and a saved codec is left as it was.
#[test]
fn the_automatic_codec_is_offered_and_saved() {
    let mut p = small_project();
    p.records[0].codec = "libx264".into();
    p.records[1].codec = "libx264".into();
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 3;
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Automatique").count(), 0, "a saved libx264 is not changed");
    // Each recorder has its profile list, then its codec list.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(1).unwrap().click();
    h.run_steps(3);
    let entry = h.get_all_by_label_contains("Automatique").next().expect("an Automatic entry");
    assert!(
        egui_kittest::kittest::NodeT::accesskit_node(&entry)
            .label()
            .is_some_and(|l| l.starts_with("Automatique (") && !l.contains("))")),
        "its label says what it comes to, or that it is being checked"
    );
    entry.click();
    h.run_steps(3);
    assert_eq!(project(&h).records[0].codec, "auto");
    assert_eq!(project(&h).records[1].codec, "libx264", "the other recorder is left alone");
    let saved = serde_json::to_string(&project(&h)).unwrap();
    let reopened: Project = serde_json::from_str(&saved).unwrap();
    assert_eq!(reopened.records[0].codec, "auto");
    end(h);
}

/// Each recorder and stream destination picks its own size and rate, within
/// the project's: its height at the project's shape, and the project's rate
/// or a division of it.
#[test]
fn an_output_picks_its_own_size_and_rate_in_the_settings() {
    let mut p = small_project();
    // Sizes are offered up to the project's height, never above.
    (p.out_w, p.out_h) = (1280, 720);
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 3;
    h.run_steps(3);
    assert_eq!(project(&h).records[0].size, "");
    // The first recorder's combo boxes: profile, encoder, size, rate.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(2).unwrap().click();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("540p (960x540)").count(), 1);
    assert_eq!(h.query_all_by_label("1080p (1920x1080)").count(), 0, "no upscaling offered");
    click(&mut h, "360p (640x360)");
    assert_eq!(project(&h).records[0].size, "360p");
    // The project is at 30 pictures a second: half and a third are offered.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(3).unwrap().click();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("1/3 de la cadence du projet (10 i/s)").count(), 1);
    click(&mut h, "1/2 de la cadence du projet (15 i/s)");
    assert_eq!(project(&h).records[0].rate_div, 2);
    // The other recorder is left as it was.
    assert_eq!((project(&h).records[1].size.as_str(), project(&h).records[1].rate_div), ("", 1));
    end(h);
}

/// A recording with an editing profile is not scaled by the card, so it offers
/// no size: it stays at the project's.
#[test]
fn a_recording_with_an_editing_profile_offers_no_size() {
    let sizes = |profile: &str| {
        let mut p = small_project();
        (p.out_w, p.out_h) = (1280, 720);
        p.records[0].profile = profile.into();
        let mut h = desk(p);
        h.state_mut().settings_open = true;
        h.state_mut().settings_tab = 3;
        h.run_steps(3);
        let n = h.query_all_by_label("Taille").count();
        end(h);
        n
    };
    let plain = sizes("");
    assert!(plain > 0);
    assert!(sizes(crate::model::EDITING_PROFILES[0].id) < plain);
}

/// The same pickers on the streaming tab: a destination of its own quality
/// has them, and what it picks is its own.
#[test]
fn a_stream_destination_picks_its_own_size_and_rate() {
    let mut p = small_project();
    (p.out_w, p.out_h) = (1280, 720);
    p.streams[1].shared = false;
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 4;
    h.run_steps(3);
    // Destination 1: codec, size, rate; then destination 2: codec, size, rate.
    let boxes = h.get_all_by_role(egui::accesskit::Role::ComboBox).count();
    assert!(boxes >= 6, "{boxes} combo boxes");
    h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(4).unwrap().click();
    h.run_steps(3);
    click(&mut h, "360p (640x360)");
    assert_eq!(project(&h).streams[1].size, "360p");
    h.get_all_by_role(egui::accesskit::Role::ComboBox).nth(5).unwrap().click();
    h.run_steps(3);
    click(&mut h, "1/3 de la cadence du projet (10 i/s)");
    assert_eq!(project(&h).streams[1].rate_div, 3);
    assert_eq!((project(&h).streams[0].size.as_str(), project(&h).streams[0].rate_div), ("", 1));
    end(h);
}

/// An srt:// address pasted whole gives its stream id and passphrase to their
/// own hidden fields at once, and nothing on screen says them.
#[test]
fn an_srt_address_pasted_into_a_destination_hides_its_secrets() {
    let mut p = small_project();
    p.streams[0].url = "srt://".into();
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 4;
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Phrase secrète").count(), 1, "only for SRT");
    h.get_all_by_role(egui::accesskit::Role::TextInput)
        .find(|n| egui_kittest::kittest::NodeT::accesskit_node(n).value().as_deref() == Some("srt://"))
        .unwrap()
        .focus();
    h.run_steps(2);
    let rest = "h:9000?streamid=publish:studio&latency=200&passphrase=hunter2hunter2";
    h.event(egui::Event::Paste(rest.into()));
    h.run_steps(2);
    let s = project(&h).streams[0].clone();
    assert_eq!(
        (s.url.as_str(), s.key.as_str(), s.passphrase.as_str()),
        ("srt://h:9000?latency=200", "publish:studio", "hunter2hunter2")
    );
    h.get_by_label("ID du flux");
    let screen = format!("{:?}", h.root());
    assert!(screen.contains("srt://h:9000?latency=200"), "{screen}");
    assert!(!screen.contains("hunter2") && !screen.contains("publish:studio"), "{screen}");
    end(h);
}

/// The session holds neither the stream id nor the passphrase in clear,
/// wherever they were written, and gives them back.
#[test]
fn the_session_seals_the_secrets_of_an_srt_destination() {
    let dir = std::env::temp_dir().join(format!("livecraft-srt-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session.json");
    let mut p = small_project();
    p.streams[0].url = "srt://h:9000?StreamID=publish%3Astudio&PassPhrase=hunter2hunter2".into();
    p.streams[1].url = "srt://h:9001".into();
    p.streams[1].passphrase = "hunter2hunter2".into();
    saved(p).store(&session).unwrap();
    let text = std::fs::read_to_string(&session).unwrap().to_lowercase();
    assert!(!text.contains("hunter2") && !text.contains("studio"), "{text}");
    let streams = Saved::load_from(&session).0.project.streams;
    // Elsewhere than on Windows a secret may be left out, never written.
    if cfg!(windows) {
        assert_eq!(streams[0].address(), "srt://h:9000?streamid=publish%3Astudio&passphrase=hunter2hunter2");
        assert_eq!(streams[1].address(), "srt://h:9001?passphrase=hunter2hunter2");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The compact row of an SRT output offers only the rate: the card does not
/// scale it, so it stays at the project's size.
#[test]
fn an_srt_output_picks_its_own_rate_but_not_its_size() {
    let mut p = small_project();
    (p.out_w, p.out_h) = (1280, 720);
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 2;
    h.run_steps(3);
    // Four rows, each with a rate (named when hovered, the words the
    // interface speaks), in the translated unit, and no size.
    assert_eq!(h.query_all_by_label("Taille").count(), 0);
    assert_eq!(h.query_all_by_label("Cadence").count(), 4);
    let shown = |h: &Harness<'static, App>, name: &str| -> Vec<String> {
        h.get_all_by_label(name)
            .map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).value().unwrap_or_default().to_string())
            .collect()
    };
    assert_eq!(shown(&h, "Cadence"), ["30 i/s"; 4], "the translated unit, not a fixed English one");
    h.get_all_by_label("Cadence").next().unwrap().click();
    h.run_steps(3);
    click(&mut h, "1/2 de la cadence du projet (15 i/s)");
    assert_eq!(project(&h).srt[0].rate_div, 2);
    assert_eq!(shown(&h, "Cadence")[..2], ["15 i/s", "30 i/s"]);
    assert_eq!((project(&h).srt[1].size.as_str(), project(&h).srt[1].rate_div), ("", 1));
    end(h);
}

#[test]
fn a_settings_change_does_not_undo_what_the_desk_just_did() {
    let mut h = desk(small_project());
    click(&mut h, "Entrée CAM 3");
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 1;
    h.run_steps(3);
    // A cut landing in the same frame as an edit must survive it.
    let program = project(&h).program;
    click(&mut h, "Coupe");
    assert_ne!(project(&h).program, program);
    let air = project(&h).program;
    h.run_steps(3);
    assert_eq!(project(&h).program, air);
    end(h);
}

#[test]
fn an_empty_desk_shows_its_hint_and_buttons_are_safe() {
    let mut h = desk(Project::blank());
    for button in ["Passer au direct", "Coupe", "Fondu", "Canal 1", "Fondu au noir"] {
        click(&mut h, button);
    }
    wait(&mut h, 200);
    click(&mut h, "Fondu au noir");
    assert!(project(&h).inputs.is_empty());
    end(h);
}

#[test]
fn an_ndi_or_omt_input_comes_from_the_menu_and_asks_for_its_source() {
    let mut h = desk(small_project());
    let before = project(&h).inputs.len();
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "OMT");
    // The list of sources arrives from another thread and moves the button
    // below it: click once it has.
    settle(&mut h, "la recherche des sources doit finir", |h| {
        h.query_by_label("Recherche des sources…").is_none()
            && h.query_by_label("Autre source OMT…").is_some()
    });
    click(&mut h, "Autre source OMT…");
    let p = project(&h);
    assert_eq!(p.inputs.len(), before + 1);
    let added = p.inputs.last().unwrap().clone();
    assert_eq!(added.kind, Kind::Omt { source: String::new() });
    assert_eq!(h.state().editing, Some(added.id), "ses réglages s'ouvrent pour choisir la source");
    h.get_by_label("Nom exact");
    let rt = h.state().engine.rt(added.id).unwrap();
    let deadline = Instant::now() + LIMIT;
    while !rt.status().is_some_and(|s| s.contains("Choisissez une source OMT")) {
        assert!(Instant::now() < deadline, "la carte doit dire quoi faire : {:?}", rt.status());
        wait(&mut h, 20);
    }
    end(h);
}

#[test]
fn network_outputs_start_and_stop_from_the_settings() {
    let mut h = desk(project_with_unique_net_names());
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 2;
    h.run_steps(3);
    let engine = h.state().engine.clone();
    click_shown(&mut h, "Démarrer NDI / OMT");
    assert!(!engine.is_net());
    let said =
        |h: &Harness<'static, App>| h.state().message.as_ref().map(|(m, _)| m.clone()).unwrap_or_default();
    assert!(said(&h).contains("Cochez"), "rien de coché doit le dire : {}", said(&h));
    click_shown(&mut h, "Sortie NDI / OMT 1");
    assert!(project(&h).net_outs[0].enabled, "la case cochée doit rester dans le projet");
    click_shown(&mut h, "Démarrer NDI / OMT");
    match crate::netvideo::Net::Ndi.available() {
        Ok(()) => {
            assert!(engine.is_net(), "{}", said(&h));
            let name = project(&h).net_outs[0].name.clone();
            assert!(name.starts_with("LiveCraft test "));
            assert_eq!(engine.net.lock().unwrap()[0].name, name);
            click_shown(&mut h, "Arrêter NDI / OMT");
            assert!(!engine.is_net());
        }
        // Without the runtime, nothing starts and the reason is on screen.
        Err(missing) => {
            assert!(!engine.is_net());
            assert_eq!(said(&h), missing);
        }
    }
    end(h);
}

/// Added, named, pointed at a camera with its own sound, started beside the
/// one already sending, and removed, all by clicks.
#[test]
fn a_network_output_is_added_set_and_removed_from_the_settings() {
    let mut p = project_with_unique_net_names();
    let sound = Input::new(30, "Clip", Kind::VideoDelay { source: None, ms: 0 });
    p.inputs.push(sound);
    let mut h = desk(p);
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 2;
    h.run_steps(3);
    click_shown(&mut h, "Ajouter une sortie NDI / OMT");
    let added = project(&h).net_outs[2].clone();
    assert_eq!(added, NetOutCfg::new(Net::Ndi, "LiveCraft"), "the program with Master, off");
    let first = project(&h).net_outs[0].name.clone();

    // The name of output 1 is refused in words, on screen and at the start.
    let rename = |h: &mut Harness<'static, App>, name: &str| {
        h.get_by_label("Nom de la sortie 3").scroll_to_me();
        h.run_steps(3);
        click(h, "Nom de la sortie 3");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run_steps(2);
        h.get_by_label("Nom de la sortie 3").type_text(name);
        h.run_steps(3);
        assert_eq!(project(h).net_outs[2].name, name);
    };
    rename(&mut h, &first);
    h.get_by_label("Les sorties 1 et 3 portent le même nom : changez l'un des deux pour envoyer les deux");
    let name = format!("{first} caméra");
    rename(&mut h, &name);
    assert!(h.query_by_label_contains("portent le même nom").is_none());

    // The input's own sound is offered only where there is one.
    click_shown(&mut h, "Son de la sortie 3");
    assert!(h.query_by_label("De l'entrée").is_none());
    click(&mut h, "Général");
    let pick = |h: &mut Harness<'static, App>, list: &str, item: &str| {
        click_shown(h, list);
        // Titles and cards may say the same: the choices are buttons.
        let role = egui::accesskit::Role::Button;
        h.get_by_role_and_label(role, item).scroll_to_me();
        h.run_steps(3);
        h.get_by_role_and_label(role, item).click();
        h.run_steps(3);
    };
    pick(&mut h, "Image de la sortie 3", "Clip");
    assert_eq!(project(&h).net_outs[2].route, Route::Input(30));
    pick(&mut h, "Son de la sortie 3", "De l'entrée");
    assert_eq!(project(&h).net_outs[2].sound, NetSound::Input);
    pick(&mut h, "Son de la sortie 1", "B");
    assert_eq!(project(&h).net_outs[0].sound, NetSound::Bus(2));
    pick(&mut h, "Image de la sortie 3", "CAM 2");
    assert_eq!(project(&h).net_outs[2].route, Route::Input(2));
    assert_eq!(project(&h).net_outs[2].sound, NetSound::Master, "that camera has no sound of its own");
    pick(&mut h, "Protocole de la sortie 2", "NDI");
    pick(&mut h, "Protocole de la sortie 2", "OMT");
    assert_eq!(project(&h).net_outs[1].net, Net::Omt);

    let engine = h.state().engine.clone();
    if Net::Ndi.available().is_ok() {
        let sending = |engine: &Engine| engine.net_routes();
        click_shown(&mut h, "Démarrer la sortie 1");
        let alone = sending(&engine);
        assert_eq!(alone.len(), 1, "{}", said(&h));
        click_shown(&mut h, "Démarrer la sortie 3");
        let both = sending(&engine);
        assert_eq!((both.len(), both[0], both[1].1), (2, alone[0], Route::Input(2)), "{}", said(&h));
        // Another picture while it sends goes out at once.
        pick(&mut h, "Image de la sortie 3", "MultiView");
        assert_eq!(sending(&engine), [both[0], (both[1].0, Route::MultiView)]);
        // The padlock guards what is on the network.
        h.state().with(|s| s.padlock = true);
        click_shown(&mut h, "Arrêter la sortie 1");
        click_shown(&mut h, "Retirer la sortie 3");
        assert_eq!((sending(&engine).len(), project(&h).net_outs.len()), (2, 3));
        h.state().with(|s| s.padlock = false);
        click_shown(&mut h, "Arrêter la sortie 1");
        assert_eq!(sending(&engine).len(), 1);
    }
    click_shown(&mut h, "Retirer la sortie 3");
    assert!(engine.net_routes().is_empty(), "removed, it no longer sends");
    let left: Vec<Net> = project(&h).net_outs.iter().map(|o| o.net).collect();
    assert_eq!(left, [Net::Ndi, Net::Omt]);
    for _ in 0..6 {
        click_shown(&mut h, "Ajouter une sortie NDI / OMT");
    }
    assert_eq!(project(&h).net_outs.len(), 8);
    assert!(h.query_by_label("Ajouter une sortie NDI / OMT").is_none(), "eight at most");
    end(h);
}

/// A project whose NDI and OMT senders carry a name no other test run on this
/// machine uses (process id and counter), as a name is taken machine-wide.
fn project_with_unique_net_names() -> Project {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut p = small_project();
    for o in p.net_outs.iter_mut() {
        o.name = format!("LiveCraft test {} {n}", std::process::id());
    }
    p
}

/// Stop then Start at once: the sender just stopped is still being torn down,
/// and the new one must not fail on its name ("nom déjà pris").
#[test]
fn a_network_output_starts_again_right_after_it_stops() {
    let mut h = desk(project_with_unique_net_names());
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 2;
    h.run_steps(3);
    let engine = h.state().engine.clone();
    let (ndi, omt) =
        (crate::netvideo::Net::Ndi.available().is_ok(), crate::netvideo::Net::Omt.available().is_ok());
    if !ndi && !omt {
        end(h);
        return;
    }
    if ndi {
        click_shown(&mut h, "Sortie NDI / OMT 1");
    }
    if omt {
        click_shown(&mut h, "Sortie NDI / OMT 2");
    }
    for round in 0..4 {
        click_shown(&mut h, "Démarrer NDI / OMT");
        assert!(
            engine.is_net(),
            "tour {round} : le démarrage doit réussir juste après l'arrêt : {}",
            said(&h)
        );
        click_shown(&mut h, "Arrêter NDI / OMT");
        assert!(!engine.is_net());
    }
    end(h);
}

/// Files from when the program was called Regie keep working.
#[test]
fn the_old_name_still_opens_old_files() {
    let dir = std::env::temp_dir().join(format!("livecraft-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (current, older) = (dir.join("nouvelle.json"), dir.join("ancienne.json"));
    assert_eq!(session_to_read(current.clone(), older.clone()), current, "nothing saved yet");
    std::fs::write(&older, "{}").unwrap();
    assert_eq!(session_to_read(current.clone(), older.clone()), older, "first start after the rename");
    std::fs::write(&current, "{}").unwrap();
    assert_eq!(session_to_read(current.clone(), older), current, "the new one wins from then on");
    let _ = std::fs::remove_dir_all(&dir);

    // A real project file: a file that cannot be read is reported, not asked about.
    let elsewhere = std::env::temp_dir().join(format!("livecraft-ailleurs-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let old = elsewhere.join("ancienne.regie");
    std::fs::write(&old, serde_json::to_vec(&small_project()).unwrap()).unwrap();
    let mut h = desk(small_project());
    h.state_mut().add_file(&old);
    assert!(h.state().confirm_open.is_some(), "still recognised as a project");
    end(h);
    let _ = std::fs::remove_dir_all(&elsewhere);
}

/// The reported bug: running the tests replaced the person's desk with a
/// test project, as a test desk saved itself where a real run does.
#[test]
fn a_test_desk_never_writes_the_persons_session() {
    let mut h = desk(small_project());
    assert!(h.state().session_file.is_none(), "a test desk keeps no session");
    let file = std::env::temp_dir().join(format!("livecraft-session-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    // Given a place, the same desk saves there once its autosave is due.
    h.state_mut().session_file = Some(file.clone());
    h.state_mut().last_autosave = Instant::now().checked_sub(Duration::from_secs(31)).unwrap();
    h.run_steps(2);
    let deadline = Instant::now() + LIMIT;
    while !file.exists() {
        assert!(Instant::now() < deadline, "the autosave writes where it is told");
        sleep(Duration::from_millis(20));
    }
    end(h);
    let _ = std::fs::remove_file(&file);
}

/// What a double-clicked .livecraft file does: the installer's file type
/// starts LiveCraft with `--project <file>`.
/// Opening a project by name replaces the desk, which the session file held:
/// one copy is kept, and saving a project never leaves it half written.
#[test]
fn opening_a_project_keeps_the_session_and_saving_swaps_atomically() {
    let dir = std::env::temp_dir().join(format!("livecraft-backup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session.json");
    assert!(!super::back_up_session(&session), "nothing to keep");
    std::fs::write(&session, b"first").unwrap();
    assert!(super::back_up_session(&session));
    std::fs::write(&session, b"second").unwrap();
    assert!(super::back_up_session(&session));
    assert_eq!(std::fs::read(dir.join("session.prev.json")).unwrap(), b"second", "the last one is kept");

    let file = dir.join("show.livecraft");
    std::fs::write(&file, b"old").unwrap();
    super::bars::write_beside_then_swap(&file, b"new").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert!(!dir.join("show.livecraft.tmp").exists(), "no leftover");
    let missing = dir.join("no").join("show.livecraft");
    assert!(super::bars::write_beside_then_swap(&missing, b"x").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The session another window saved last is copied beside it before this
/// one saves over it; a copy that fails can be made again later.
#[test]
fn the_other_windows_session_is_set_aside_or_tried_again() {
    let dir = std::env::temp_dir().join(format!("livecraft-aside-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session.json");
    std::fs::write(&session, b"theirs").unwrap();
    let in_the_way = dir.join("session.20261113-180000.json");
    std::fs::create_dir_all(&in_the_way).unwrap();
    assert!(super::set_aside(&session, "20261113-180000").is_err(), "something in the way");
    std::fs::remove_dir(&in_the_way).unwrap();
    let aside = super::set_aside(&session, "20261113-180000").unwrap();
    assert_eq!(aside, in_the_way);
    assert_eq!(std::fs::read(&aside).unwrap(), b"theirs");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_project_opened_from_explorer_saves_back_to_its_own_file() {
    let dir = std::env::temp_dir().join(format!("livecraft-start-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("emission.livecraft");
    let mut on_disk = small_project();
    on_disk.inputs.iter_mut().find(|i| i.id == 1).unwrap().name = "Caméra du public".into();
    std::fs::write(&file, serde_json::to_vec(&on_disk).unwrap()).unwrap();
    let start = |path: std::path::PathBuf| {
        let path = path.to_string_lossy().into_owned();
        let mut h = Harness::builder()
            .with_size(vec2(2200.0, 1100.0))
            .with_accessibility_check(false)
            .build_eframe(move |cc| App::start(cc, saved(Project::blank()), None, "", Some(path), false));
        h.run_steps(4);
        h
    };

    let mut h = start(file.clone());
    assert!(project(&h).inputs.iter().any(|i| i.name == "Caméra du public"), "the file, not the session");
    h.get_by_label("emission");
    click(&mut h, "Entrée CAM 2");
    // The output bar's record button has the same name; this is the top bar's.
    h.get_all_by_label("Enregistrer")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(!h.state().engine.is_recording());
    let back: Project = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(back.preview, Some(2), "saved into the file it came from, without asking where");
    end(h);

    let h = start(dir.join("absente.livecraft"));
    assert!(project(&h).inputs.is_empty(), "the session's desk stays");
    let said = h.state().message.as_ref().map(|(m, _)| m.clone()).unwrap_or_default();
    assert!(said.starts_with("Projet non ouvert"), "{said}");
    assert!(said.contains("absente.livecraft") && said.contains("dernière session"), "{said}");
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_project_that_cannot_be_read_names_the_file_and_the_reason() {
    let dir = std::env::temp_dir().join(format!("livecraft-unreadable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let broken = dir.join("casse.livecraft");
    std::fs::write(&broken, br#"{"inputs": ["#).unwrap();
    let good = dir.join("bon.livecraft");
    std::fs::write(&good, serde_json::to_vec(&small_project()).unwrap()).unwrap();
    let broken_path = broken.to_string_lossy().into_owned();

    // The reader keeps serde's message, with its line and column.
    let err = bars::read_project(&broken_path).unwrap_err();
    assert!(err.contains("line 1") && err.contains("column"), "{err}");
    let msg = bars::unreadable(&broken_path, &err);
    assert!(msg.contains("casse.livecraft") && msg.contains(&err), "{msg}");
    let missing = dir.join("absente.livecraft").to_string_lossy().into_owned();
    let err = bars::read_project(&missing).unwrap_err();
    assert!(bars::unreadable(&missing, &err).contains("absente.livecraft"));
    assert!(bars::read_project(&good.to_string_lossy()).is_ok(), "a valid file still loads");

    // At start, the window says so and keeps the session's desk, as before.
    let mut h = Harness::builder()
        .with_size(vec2(2200.0, 1100.0))
        .with_accessibility_check(false)
        .build_eframe(move |cc| App::start(cc, saved(small_project()), None, "", Some(broken_path), false));
    h.run_steps(4);
    assert!(!project(&h).inputs.is_empty(), "the session's desk stays");
    let said = said(&h);
    assert!(said.contains("casse.livecraft") && said.contains("line 1"), "{said}");
    assert!(said.contains("dernière session"), "{said}");
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dragged_card_lands_just_before_its_target() {
    let mut h = desk(small_project());
    let order = |h: &Harness<'static, App>| -> Vec<u64> { project(h).inputs.iter().map(|i| i.id).collect() };
    let start = order(&h);
    let (a, c) = (start[0], start[2]);
    h.state_mut().move_input(a, c);
    let moved = order(&h);
    assert_eq!(moved[..2], [start[1], a], "forwards");
    h.state_mut().move_input(c, moved[0]);
    assert_eq!(order(&h)[0], c, "backwards");
    end(h);
}

#[test]
fn a_double_click_opens_settings_only_when_the_click_is_harmless() {
    let mut p = small_project();
    p.inputs.iter_mut().find(|i| i.id == 2).unwrap().click = ClickAction::Overlay(0);
    let mut h = desk(p);
    for _ in 0..2 {
        h.get_by_label("Entrée CAM 2").click();
        h.step();
    }
    assert_eq!(h.state().editing, None, "an action on air stays an action");
    assert_eq!(project(&h).overlays[0], None, "on, then off again");
    h.run_steps(12);
    for _ in 0..2 {
        h.get_by_label("Entrée CAM 1").click();
        h.step();
    }
    assert_eq!(h.state().editing, Some(1));
    end(h);
}

#[test]
fn a_dropped_project_asks_first_and_respects_the_padlock() {
    let elsewhere = std::env::temp_dir().join(format!("livecraft-drop-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let dropped = elsewhere.join("emission.livecraft");
    std::fs::write(&dropped, serde_json::to_vec(&small_project()).unwrap()).unwrap();
    let mut h = desk(small_project());
    h.state_mut().add_file(&dropped);
    assert!(h.state().confirm_open.is_some());
    h.run_steps(2);
    click(&mut h, "Annuler");
    assert!(h.state().confirm_open.is_none());
    assert!(!project(&h).inputs.is_empty(), "the desk is still there");
    h.state().with(|s| s.padlock = true);
    h.state_mut().add_file(std::path::Path::new("C:/ailleurs/emission.vmix"));
    assert!(h.state().confirm_open.is_none());
    h.run_steps(2);
    h.get_by_label("Nouveau").click();
    h.run_steps(2);
    assert!(!h.state().confirm_new, "locked");
    end(h);
    let _ = std::fs::remove_dir_all(&elsewhere);
}

/// Long enough for a window under test to take what it is handed.
const PATIENT: instance::Timing = instance::Timing { window: LIMIT, patience: LIMIT, startup: LIMIT };

/// Starts LiveCraft again while `h` is the window open, as a double-click
/// does: true once that start handed its request over and ended.
fn start_again(h: &mut Harness<'static, App>, name: &str, request: instance::Request) -> bool {
    let name = name.to_string();
    let later = std::thread::spawn(move || instance::settle(&name, &request, PATIENT).is_none());
    while !later.is_finished() {
        wait(h, 10);
    }
    h.run_steps(3);
    later.join().unwrap()
}

fn project_file(dir: &std::path::Path, file: &str, camera: &str) -> String {
    let mut p = small_project();
    p.inputs.iter_mut().find(|i| i.id == 1).unwrap().name = camera.into();
    let path = dir.join(file);
    std::fs::write(&path, serde_json::to_vec(&p).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

fn shows(h: &Harness<'static, App>, camera: &str) -> bool {
    project(h).inputs.iter().any(|i| i.name == camera)
}

/// A project double-clicked while LiveCraft runs opens in the window already
/// open, with the same care as a project dropped on it.
#[test]
fn a_later_start_opens_its_project_in_the_window_already_open() {
    let dir = std::env::temp_dir().join(format!("livecraft-later-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let public = project_file(&dir, "public.livecraft", "Caméra du public");
    let balcony = project_file(&dir, "balcon.livecraft", "Caméra du balcon");
    // Its own name: neither another test nor a LiveCraft running here answers.
    let name = format!("lc-ui-{}-later", std::process::id());
    let mut h = desk(Project::blank());
    let role = instance::settle(&name, &instance::Request::Show, PATIENT).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().take_role(&ctx, role);
    assert!(h.state().first.is_some(), "the first window answers later starts");

    assert!(start_again(&mut h, &name, instance::Request::Open(public.clone())));
    assert!(shows(&h, "Caméra du public"), "an empty desk takes it at once");
    assert_eq!(h.state().current_file.as_deref(), Some(public.as_str()), "and saves back to it");

    assert!(start_again(&mut h, &name, instance::Request::Open(balcony.clone())));
    assert_eq!(h.state().confirm_open.as_deref(), Some(balcony.as_str()), "a desk in use asks first");
    assert!(shows(&h, "Caméra du public"), "nothing replaced before the answer");
    // The top bar's menu has the same name; this is the question's button.
    h.get_all_by_label("Ouvrir").max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    h.run_steps(3);
    assert!(shows(&h, "Caméra du balcon"));

    h.state().with(|s| s.padlock = true);
    assert!(start_again(&mut h, &name, instance::Request::Open(public)));
    assert!(h.state().confirm_open.is_none(), "never past the padlock");
    let said = h.state().message.as_ref().map(|(m, _)| m.clone()).unwrap_or_default();
    assert!(said.starts_with("Verrouillé"), "{said}");
    assert!(
        start_again(&mut h, &name, instance::Request::Show),
        "a start without a project only brings it forward"
    );
    assert!(shows(&h, "Caméra du balcon"));
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A window started while another one holds the session: it does not save
/// over that session and says so. The other one's session, saved as it
/// closed, is set up here.
fn second_window(tag: &str) -> (Harness<'static, App>, instance::First, std::path::PathBuf) {
    let name = format!("lc-ui-{}-{tag}", std::process::id());
    let frozen = instance::Timing { window: Duration::from_millis(300), ..PATIENT };
    let first = instance::First::claim(&name, frozen).unwrap();
    // Free to take requests, yet taking none: frozen.
    first.set_ready();
    let Some(role @ instance::Role::Second(_)) = instance::settle(&name, &instance::Request::Show, frozen)
    else {
        panic!("runs on its own");
    };
    let dir = std::env::temp_dir().join(format!("livecraft-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let session = dir.join("session.json");
    let mut theirs = small_project();
    theirs.inputs.iter_mut().find(|i| i.id == 1).unwrap().name = "Caméra de l'autre".into();
    saved(theirs).store(&session).unwrap();

    let mut h = desk(small_project());
    h.state_mut().session_file = Some(session.clone());
    let ctx = h.ctx.clone();
    h.state_mut().take_role(&ctx, role);
    h.run_steps(2);
    assert!(h.state().session_file.is_none(), "neither saved as it goes nor on closing");
    h.get_by_label("Session non enregistrée");
    (h, first, session)
}

/// The other window closes: this one takes the session back. It asks every
/// few seconds, as the name can take a moment to go free; here at once, again
/// and again.
fn other_window_closes(h: &mut Harness<'static, App>, first: instance::First) {
    drop(first);
    let deadline = Instant::now() + LIMIT;
    while h.state().first.is_none() && Instant::now() < deadline {
        h.state_mut().second.as_mut().unwrap().second.ask_now();
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(1);
    assert!(h.state().first.is_some(), "later starts come here now");
    assert!(h.query_by_label("Session non enregistrée").is_none());
}

fn said(h: &Harness<'static, App>) -> String {
    h.state().message.as_ref().map(|(m, _)| m.clone()).unwrap_or_default()
}

/// This desk stays, worked on or not: it may be on air. The other window's
/// last save is copied aside first, never silently overwritten.
#[test]
fn a_second_window_keeps_its_desk_and_sets_the_other_ones_session_aside() {
    let (mut h, first, session) = second_window("second-aside");
    click(&mut h, "Entrée CAM 2");
    other_window_closes(&mut h, first);
    assert!(!shows(&h, "Caméra de l'autre"), "never replaced by the other one's");
    assert_eq!(h.state().session_file.as_ref(), Some(&session));
    assert_eq!(project(&h).preview, Some(2), "this desk stays");
    let aside: Vec<_> = std::fs::read_dir(session.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p != &session && p.extension().is_some_and(|e| e == "json"))
        .collect();
    assert_eq!(aside.len(), 1, "{aside:?}");
    // The window may be saving the session as it is read (written beside it,
    // then swapped in): look again until the file is there.
    let deadline = Instant::now() + LIMIT;
    let saved_now = loop {
        match std::fs::read(&session) {
            Ok(bytes) => break bytes,
            Err(e) => {
                assert!(Instant::now() < deadline, "the session is not readable: {e}");
                sleep(Duration::from_millis(20));
            }
        }
    };
    assert_eq!(std::fs::read(&aside[0]).unwrap(), saved_now, "a copy of what it saved");
    let name = aside[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(said(&h).contains(&name), "says where: {}", said(&h));
    end(h);
    let _ = std::fs::remove_dir_all(session.parent().unwrap());
}

/// Closing saves the session, then lets the name go before the outputs
/// stop, which can take a while: a start meanwhile becomes the first and
/// finds the session saved, instead of waiting on a window that will not
/// answer.
#[test]
fn a_closing_window_lets_a_later_start_take_over_at_once() {
    let name = format!("lc-ui-{}-closing", std::process::id());
    let mut h = desk(small_project());
    let role = instance::settle(&name, &instance::Request::Show, PATIENT).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().take_role(&ctx, role);
    assert!(h.state().first.is_some());
    eframe::App::on_exit(h.state_mut(), None);
    assert!(h.state().first.is_none(), "let go on closing");
    let started = Instant::now();
    assert!(matches!(
        instance::settle(&name, &instance::Request::Show, PATIENT),
        Some(instance::Role::First(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn simple_mode_shows_inputs_whatever_tab_was_chosen() {
    let mut h = desk(small_project());
    h.state_mut().tab = Some(21);
    h.run_steps(3);
    assert!(h.query_by_label("Entrée CAM 1").is_none());
    click(&mut h, "Simple");
    assert!(h.query_by_label("Entrée CAM 1").is_some());
    end(h);
}

#[test]
fn a_moving_setting_restarts_its_source_once_it_settles() {
    let mut h = desk(small_project());
    let first = h.state().engine.rt(1).unwrap();
    for _ in 0..5 {
        h.state_mut().queue_restart(1, true);
        h.run_steps(1);
    }
    assert!(Arc::ptr_eq(&first, &h.state().engine.rt(1).unwrap()), "still moving");
    wait(&mut h, 300);
    assert!(!Arc::ptr_eq(&first, &h.state().engine.rt(1).unwrap()), "settled");
    assert!(h.state().pending_restart.is_none());
    end(h);
}

// Hardware decoding exists on Windows only.
#[cfg(windows)]
#[test]
fn turning_off_the_card_moves_running_streams_to_software_only() {
    // A listening stream waits for a sender, so its decoder stays as started.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let url = format!("tcp://127.0.0.1:{port}?listen=1");
    let mut p = small_project();
    p.inputs.push(Input::new(40, "Flux", Kind::Network { url, buffer_ms: 0 }));
    let mut h = desk(p);
    let engine = h.state().engine.clone();
    let on_card = |e: &Engine| e.rt(40).unwrap().hardware();
    let deadline = Instant::now() + LIMIT;
    while !on_card(&engine) {
        assert!(Instant::now() < deadline, "a stream starts on the card");
        wait(&mut h, 20);
    }
    let clock = engine.rt(14).unwrap();
    h.state_mut().settings_open = true;
    h.state_mut().settings_tab = 1;
    h.run_steps(3);

    click(&mut h, "Décodage par la carte graphique");
    assert!(!project(&h).hardware_decoding, "saved with the project");
    let deadline = Instant::now() + LIMIT;
    while on_card(&engine) {
        assert!(Instant::now() < deadline, "the running stream must restart in software");
        wait(&mut h, 20);
    }
    assert!(Arc::ptr_eq(&clock, &engine.rt(14).unwrap()), "a clock has nothing to decode and must not blink");

    click(&mut h, "Décodage par la carte graphique");
    assert!(project(&h).hardware_decoding);
    let deadline = Instant::now() + LIMIT;
    while !on_card(&engine) {
        assert!(Instant::now() < deadline, "back on the card");
        wait(&mut h, 20);
    }
    end(h);
}

#[test]
fn loading_a_project_leaves_nothing_of_the_last_one() {
    let mut h = desk(small_project());
    {
        let app = h.state_mut();
        app.editing = Some(2);
        app.tab = Some(1);
        app.multi_ids.push(2);
        app.external_route = Route::Input(2);
        app.engine.load_project(Project::blank());
        app.after_load(None, None);
    }
    h.run_steps(3);
    let app = h.state();
    assert_eq!((app.editing, app.tab), (None, None));
    assert!(app.multi_ids.is_empty());
    assert_eq!(app.external_route, Route::Output);
    end(h);
}

/// A scene added from the menu used to flash its settings and close them at
/// once, as that frame's copy of the project did not have it yet.
#[test]
fn an_input_added_from_the_menu_keeps_its_settings_open() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Scène (couches)");
    let added = project(&h).inputs.last().map(|i| i.id);
    assert!(added.is_some_and(|id| id > 16), "a scene was added");
    h.run_steps(3);
    assert_eq!(h.state().editing, added);
    end(h);
}

/// Made from the menu, pointed at a camera and given its time in the settings
/// that open with it: the delay then shows that camera. Its list of sources
/// never offers the delay itself.
#[test]
fn a_video_delay_is_added_from_the_menu_and_shows_its_source() {
    let mut h = desk(small_project());
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Retard vidéo");
    let added = project(&h).inputs.iter().find(|i| matches!(i.kind, Kind::VideoDelay { .. })).map(|i| i.id);
    let delay = added.expect("the menu adds a video delay");
    h.run_steps(3);
    assert_eq!(h.state().editing, Some(delay), "its settings open at once");
    let named_delay = |h: &Harness<'static, App>| h.query_all_by_label("Retard vidéo").count();
    let before = named_delay(&h);
    click(&mut h, "Source du retard");
    assert_eq!(named_delay(&h), before, "not offered as its own source");
    click(&mut h, "CAM 2");
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "Retard").set_value_accesskit(250.0);
    h.run_steps(3);
    let kind = project(&h).inputs.iter().find(|i| i.id == delay).unwrap().kind.clone();
    assert_eq!(kind, Kind::VideoDelay { source: Some(2), ms: 250 });
    let (engine, camera) = (h.state().engine.clone(), h.state().engine.rt(2).unwrap());
    // As generous as the other media tests (see `until`): the mixer shares
    // the machine with every other test, and with builds.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let rt = engine.rt(delay).expect("the delay keeps its place on the desk");
        // Some(true): a picture the camera showed earlier, not its live one.
        let late = rt.latest().map(|f| camera.latest().is_none_or(|live| !Arc::ptr_eq(&f, &live)));
        if late == Some(true) && rt.seq() > 10 {
            break;
        }
        let shown = match late {
            None => "nothing",
            Some(false) => "the camera's live picture",
            Some(true) => "a late picture",
        };
        assert!(
            Instant::now() < deadline,
            "after 30 s the delay of camera 2 shows {shown}, having changed {} times (11 wanted)",
            rt.seq()
        );
        wait(&mut h, 30);
    }
    end(h);
}

/// Every function by name, on the real engine. What needs an output or writes
/// files is left to the end-to-end run.
#[test]
fn every_named_function_is_known_and_leaves_the_desk_working() {
    use crate::functions::Function;
    let h = desk(small_project());
    let engine = h.state().engine.clone();
    let writes = [
        "StartRecording",
        "StartStopRecording",
        "StartMultiCorder",
        "StartStopMultiCorder",
        "StartSRTOutput",
        "StartNetOutput",
        "StartStopNetOutput",
        "ReplayStartRecording",
        "ReplayStartStopRecording",
    ];
    for (name, _) in Function::NAMED.iter().filter(|(n, _)| !writes.contains(n) && *n != "RemoveInput") {
        for value in ["1", "50", "A", ""] {
            let a = Args::new().input("2").value(value);
            if let Err(e) = engine.call(name, &a) {
                assert!(!e.contains("Fonction inconnue"), "{name} : {e}");
            }
        }
    }
    for name in
        ["CUT", "fade", "overlayinput1last", "OVERLAYINPUTALLOFF", "transition1", "stinger1", "quickplay"]
    {
        let a = Args::new().input("2");
        if let Err(e) = engine.call(name, &a) {
            assert!(!e.contains("Fonction inconnue"), "{name} : {e}");
        }
    }
    assert!(engine.call("PasUneFonction", &Args::new()).is_err());
    assert!(engine.call("OverlayInput9", &Args::new().input("2")).is_err());
    engine.call("RemoveInput", &Args::new().input("2")).unwrap();
    assert!(engine.state.lock().unwrap().input(2).is_none());
    end(h);
}

/// A presentation dropped on the desk becomes a PowerPoint input, and the
/// card's buttons walk through its slides without going past either end.
/// Needs PowerPoint or LibreOffice; skipped where neither is installed.
#[test]
fn a_presentation_is_added_and_its_card_buttons_turn_the_slides() {
    if crate::slides::Converter::find().is_none() {
        eprintln!("ni PowerPoint ni LibreOffice : essai sauté");
        return;
    }
    const COLOURS: [[u8; 3]; 3] = [[230, 20, 20], [20, 200, 40], [30, 40, 220]];
    let dir = std::env::temp_dir().join(format!("livecraft-ui-deck-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("Conférence.pptx");
    crate::slides::write_test_deck(&deck, &COLOURS);
    let mut p = Project::blank();
    p.out_w = 320;
    p.out_h = 180;
    let mut h = desk(p);
    h.state_mut().add_file(&deck);
    h.run_steps(2);
    let input = project(&h).inputs.last().cloned().unwrap();
    assert!(matches!(&input.kind, Kind::PowerPoint { path } if path.ends_with("Conférence.pptx")));
    let rt = h.state().engine.rt(input.id).unwrap();
    let on_screen = |want: usize| {
        let f = rt.latest()?;
        let at = (f.h / 2 * f.w + f.w / 2) * 4;
        let near = f.data[at..at + 3].iter().zip(COLOURS[want]).all(|(a, b)| a.abs_diff(b) < 12);
        Some(near && rt.item() as usize == want)
    };
    let until = |h: &mut Harness<'static, App>, what: &str, secs: u64, want: usize| {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while on_screen(want) != Some(true) || rt.items() != 3 {
            let failed = rt.status().filter(|s| s.contains("illisible") || s.contains("arrêté"));
            assert!(failed.is_none(), "{what} : {failed:?}");
            assert!(Instant::now() < deadline, "{what} : {:?}", rt.status());
            wait(h, 50);
        }
    };
    // A first start of the converter can take a while.
    until(&mut h, "première diapositive", 180, 0);
    assert!(h.query_by_label("1/3").is_some(), "the card counts the slides");
    click(&mut h, "Diapositive suivante Conférence");
    until(&mut h, "deuxième diapositive", 5, 1);
    click(&mut h, "Diapositive suivante Conférence");
    until(&mut h, "troisième diapositive", 5, 2);
    click(&mut h, "Diapositive suivante Conférence");
    wait(&mut h, 200);
    until(&mut h, "toujours la dernière", 1, 2);
    click(&mut h, "Diapositive précédente Conférence");
    until(&mut h, "retour à la deuxième", 5, 1);
    assert!(h.query_by_label("2/3").is_some());
    end(h);
    let _ = std::fs::remove_dir_all(dir);
}

/// A presentation shows the slide going on air next beside the one on air,
/// on its card and in its settings; any slide can be chosen as the next one,
/// and sending it puts that slide on air. Needs PowerPoint or LibreOffice.
#[test]
fn a_presentation_shows_the_next_slide_and_sends_the_one_chosen() {
    if crate::slides::Converter::find().is_none() {
        eprintln!("ni PowerPoint ni LibreOffice : essai sauté");
        return;
    }
    const COLOURS: [[u8; 3]; 5] =
        [[230, 20, 20], [20, 200, 40], [30, 40, 220], [230, 200, 20], [200, 30, 200]];
    let dir = std::env::temp_dir().join(format!("livecraft-ui-next-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("Culte.pptx");
    crate::slides::write_test_deck(&deck, &COLOURS);
    let mut p = Project::blank();
    p.out_w = 320;
    p.out_h = 180;
    let mut h = desk(p);
    h.state_mut().add_file(&deck);
    h.run_steps(2);
    let id = project(&h).inputs.last().unwrap().id;
    let rt = h.state().engine.rt(id).unwrap();
    let centre_is = |f: Option<Arc<crate::frame::Frame>>, want: usize| {
        f.is_some_and(|f| {
            let at = (f.h / 2 * f.w + f.w / 2) * 4;
            f.data[at..at + 3].iter().zip(COLOURS[want]).all(|(a, b)| a.abs_diff(b) < 12)
        })
    };
    let until = |h: &mut Harness<'static, App>, what: &str, secs: u64, ok: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !ok() {
            let failed = rt.status().filter(|s| s.contains("illisible") || s.contains("arrêté"));
            assert!(failed.is_none(), "{what} : {failed:?}");
            assert!(Instant::now() < deadline, "{what} : {:?}", rt.status());
            wait(h, 50);
        }
    };
    let on_air = |want: usize| rt.item() as usize == want && centre_is(rt.latest(), want);
    let up_next = |want: usize| centre_is(rt.next_picture().1, want);
    until(&mut h, "première diapositive et la suivante", 180, &|| {
        on_air(0) && up_next(1) && rt.items() == 5
    });
    wait(&mut h, 100);
    assert!(h.query_by_label("À suivre Culte").is_some(), "the card shows the next slide");
    h.state_mut().editing = Some(id);
    h.run_steps(3);
    assert!(h.query_by_label("Diapositive à l'antenne").is_some());
    assert!(h.query_by_label("Diapositive à suivre").is_some(), "the settings show the next slide");

    click(&mut h, "Suivante : diapositive 1");
    assert_eq!(rt.chosen_next(), None, "the slide on air cannot be the next one");
    click(&mut h, "Suivante : diapositive 4");
    assert_eq!(rt.chosen_next(), Some(3));
    until(&mut h, "la 4 à suivre", 5, &|| up_next(3));
    assert!(on_air(0), "choosing the next slide leaves the one on air");
    click(&mut h, "Envoyer la suivante");
    until(&mut h, "la 4 à l'antenne", 5, &|| on_air(3));
    until(&mut h, "la 5 à suivre ensuite", 5, &|| up_next(4));
    assert_eq!(rt.chosen_next(), None, "the choice is spent once on air");

    click(&mut h, "Envoyer la suivante");
    until(&mut h, "la dernière", 5, &|| on_air(4));
    until(&mut h, "plus rien à suivre", 5, &|| rt.next_picture().1.is_none());
    end(h);
    let _ = std::fs::remove_dir_all(dir);
}

fn preview_red_at(h: &Harness<'static, App>, x: f32, y: f32) -> Option<bool> {
    let f = h.state().engine.preview.lock().unwrap().clone()?;
    let i = (((y * f.h as f32) as usize) * f.w + (x * f.w as f32) as usize) * 4;
    Some(f.data[i] > 150 && f.data[i + 1] < 80 && f.data[i + 2] < 80)
}

/// Made from the menu, given a presenter from its settings, then sent from
/// the wide shot to the close-up with the card's button: the camera must
/// move there over time, not cut, and the preview must show it.
#[test]
fn a_virtual_set_is_made_from_the_menu_and_its_camera_glides_between_presets() {
    let mut p = Project::blank();
    p.out_w = 320;
    p.out_h = 180;
    p.inputs = vec![Input::new(1, "Présentatrice", Kind::Solid { color: [200, 30, 30] })];
    let mut h = desk(p);
    click(&mut h, "Ajouter une entrée");
    click(&mut h, "Plateau virtuel");
    let set = project(&h).inputs.iter().find(|i| matches!(i.kind, Kind::VirtualSet { .. })).map(|i| i.id);
    let set = set.expect("the menu adds a virtual set");
    assert_eq!(h.state().editing, Some(set), "its settings open at once");
    click(&mut h, "Ajouter un présentateur");
    let layers = project(&h).inputs.iter().find(|i| i.id == set).unwrap().layers.clone();
    assert_eq!(layers.iter().map(|l| l.input).collect::<Vec<_>>(), vec![1]);
    h.state_mut().editing = None;
    h.run_steps(2);

    click(&mut h, "Entrée Plateau virtuel");
    let deadline = Instant::now() + LIMIT;
    // Wide shot: the presenter stands in the middle, the decor beside her.
    while preview_red_at(&h, 0.5, 0.5) != Some(true) {
        assert!(Instant::now() < deadline, "the set never reached the preview");
        wait(&mut h, 20);
    }
    assert_eq!(preview_red_at(&h, 0.1, 0.5), Some(false));

    click(&mut h, "Caméra 3 Plateau virtuel");
    let moving = h.state().with(|s| s.set_moves.contains_key(&set));
    assert!(moving, "the camera moves rather than cuts");
    let kind = project(&h).inputs.iter().find(|i| i.id == set).unwrap().kind.clone();
    assert!(matches!(kind, Kind::VirtualSet { camera: 2, .. }));
    let deadline = Instant::now() + LIMIT;
    while h.state().with(|s| s.set_moves.contains_key(&set)) || preview_red_at(&h, 0.1, 0.5) != Some(true) {
        assert!(Instant::now() < deadline, "the close-up never arrived");
        wait(&mut h, 20);
    }
    end(h);
}

/// Generous: other tests and builds share the machine, and a DVD title takes a moment to open.
fn until(h: &mut Harness<'static, App>, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "attendu sans succès : {what}");
        wait(h, 30);
    }
}

/// Dropping a disc's VIDEO_TS folder makes a DVD input, whose card and
/// settings step through chapters and switch titles.
#[test]
fn a_dropped_dvd_folder_plays_and_steps_through_chapters() {
    use crate::playtest::{BLUE, GREEN, RED, centre, near};
    let dir = std::env::temp_dir().join(format!("livecraft-dvd-ui-{}", std::process::id()));
    let Some(disc) = crate::playtest::dvd_fixture(&dir.to_string_lossy()).unwrap() else {
        eprintln!("ignoré : dvdauthor ou le démultiplexeur dvdvideo manque");
        return;
    };
    // An empty desk, so the new card is on screen to be clicked.
    let mut p = Project::blank();
    p.out_w = 320;
    p.out_h = 180;
    let mut h = desk(p);
    h.state_mut().add_file(&std::path::Path::new(&disc).join("VIDEO_TS"));
    h.run_steps(3);
    let input = project(&h).inputs.last().cloned().unwrap();
    assert_eq!(input.kind, Kind::Dvd { path: disc.clone(), title: 1 }, "the disc, not the VIDEO_TS folder");
    assert_eq!(input.name, "disque");
    let rt = h.state().engine.rt(input.id).unwrap();
    until(&mut h, "trois chapitres en rouge", || rt.items() == 3 && near(centre(&rt), RED));
    let on = |rt: &crate::sources::InputRt, n: u64, colour| rt.item() == n && near(centre(rt), colour);
    click(&mut h, "Chapitre suivant disque");
    until(&mut h, "chapitre 2 en vert", || on(&rt, 1, GREEN));
    click(&mut h, "Chapitre précédent disque");
    until(&mut h, "retour au chapitre 1", || on(&rt, 0, RED));
    h.state_mut().editing = Some(input.id);
    h.state_mut().edit_tab = 0;
    h.run_steps(3);
    click(&mut h, "Chapitre 3");
    until(&mut h, "chapitre 3 en bleu", || on(&rt, 2, BLUE));
    click(&mut h, "Titre du DVD");
    click(&mut h, "Titre 2 : 1 chapitre(s), 00:02");
    let engine = h.state().engine.clone();
    until(&mut h, "le titre 2 en blanc", || {
        engine.rt(input.id).is_some_and(|rt| near(centre(&rt), [255, 255, 255]))
    });
    assert_eq!(project(&h).inputs.last().unwrap().kind, Kind::Dvd { path: disc, title: 2 });
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Text on screen that only the French catalog holds: after a switch to English, any of it
/// still showing was kept from before the switch.
fn french_left(h: &Harness<'static, App>) -> Vec<String> {
    use crate::i18n::{Lang, entries};
    let english: std::collections::HashSet<&str> = entries(Lang::En).map(|(_, text)| text).collect();
    let english_of: HashMap<&str, &str> = entries(Lang::En).collect();
    let french_only: std::collections::HashSet<&str> = entries(Lang::Fr)
        // Language names stay in their own language on purpose.
        .filter(|(key, _)| !key.starts_with("language."))
        .filter(|(key, text)| english_of.get(key) != Some(text) && !english.contains(text))
        .map(|(_, text)| text)
        .collect();
    let found = std::cell::RefCell::new(Vec::new());
    let _ = h
        .query_all_by(|node| {
            let shown = if node.role() == egui::accesskit::Role::Label { node.value() } else { node.label() };
            if let Some(text) = shown.filter(|t| french_only.contains(t.as_str())) {
                found.borrow_mut().push(text);
            }
            false
        })
        .count();
    found.into_inner()
}

/// The language is picked in the settings and changes the whole window at once; the window
/// that was open stays open on its tab, and the choice is what gets saved.
#[test]
fn choosing_english_in_the_settings_changes_the_window_at_once() {
    // Demo names follow the language they were created in; English ones keep the search
    // below about what the window itself says.
    crate::i18n::set_language(crate::i18n::Lang::En);
    let mut h = desk(small_project());
    click(&mut h, "Réglages");
    click(&mut h, "Options");
    assert!(h.query_by_label("Coupe").is_some());
    click(&mut h, "English");
    assert!(h.state().settings_open, "the settings window is still open");
    assert_eq!(h.state().settings_tab, 1, "on the same tab");
    assert_eq!(h.state().saved.language, "en");
    assert_eq!(french_left(&h), Vec::<String>::new(), "French left on screen");
    assert!(h.query_by_label("Coupe").is_none());
    click(&mut h, "Input CAM 3");
    click(&mut h, "Cut");
    assert_eq!(project(&h).program, Some(3), "the English buttons work");
    click(&mut h, "Français");
    assert_eq!(h.state().saved.language, "fr");
    assert!(h.query_by_label("Coupe").is_some(), "and back");
    end(h);
}

/// Sessions saved before the choice existed open in the system's language.
#[test]
fn an_older_session_without_a_language_still_opens() {
    let saved: Saved = serde_json::from_str(r#"{"record_dir":"D:/videos"}"#).unwrap();
    assert_eq!(saved.record_dir, "D:/videos");
    assert_eq!(saved.language, "");
    let again: Saved =
        serde_json::from_str(&serde_json::to_string(&Saved { language: "en".into(), ..saved }).unwrap())
            .unwrap();
    assert_eq!(again.language, "en");
}

/// A check that finds a newer version says so at the right of the status line; the
/// notice opens that version's page, and once put away it stays away for that version.
#[test]
fn a_newer_release_is_announced_until_put_away() {
    static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut h = desk(small_project());
    assert!(h.state().update_at.is_none(), "tests never ask GitHub");
    h.state_mut().open_in_browser = |url| OPENED.lock().unwrap().push(url.into());
    let notice = "LiveCraft 99.0.0 est disponible";
    h.state_mut().saved.updates.checked_by = crate::update::CURRENT.into();
    assert!(h.query_by_label(notice).is_none());

    // As the check's thread hands its answer over.
    let answer = r#"[{"tag_name": "v100.0.0", "draft": true}, {"tag_name": "v99.0.0", "prerelease": false}]"#;
    let newest = crate::update::newest(answer, crate::update::CURRENT);
    *h.state().update_answer.lock().unwrap() = Some(newest);
    h.run_steps(3);
    click(&mut h, notice);
    assert_eq!(*OPENED.lock().unwrap(), ["https://github.com/Wiibleyde/LiveCraft/releases/tag/v99.0.0"]);

    click(&mut h, "Masquer pour cette version");
    assert!(h.query_by_label(notice).is_none());
    assert_eq!(h.state().saved.updates.dismissed, "99.0.0");
    end(h);
}

/// Settings, About shows the running version and what the last check found, and
/// turns the check at start off.
#[test]
fn about_tells_the_version_and_turns_the_check_off() {
    let mut h = desk(small_project());
    let u = &mut h.state_mut().saved.updates;
    u.found = Some("99.0.0".into());
    u.checked_at = Some(1_800_000_000);
    u.checked_by = crate::update::CURRENT.into();
    u.dismissed = "99.0.0".into();
    click(&mut h, "Réglages");
    click(&mut h, "À propos");
    h.get_by_label(&format!("Version {}", crate::update::CURRENT));
    assert!(h.query_by_label_contains(" : LiveCraft 99.0.0 est disponible.").is_some(), "even put away");
    // The test app's browser does nothing and its check never reaches the network.
    click(&mut h, "Ouvrir la page de cette version");
    click(&mut h, "Vérifier maintenant");
    settle(&mut h, "the check ends", |h| h.state().update_checking == updates::Checking::Idle);
    assert_eq!(h.state().update_checking, updates::Checking::Idle);
    assert_eq!(h.state().saved.updates.found, None, "the stand-in found nothing");
    assert!(h.state().saved.updates.check);
    click(&mut h, "Rechercher les mises à jour au démarrage");
    assert!(!h.state().saved.updates.check);
    end(h);
}

/// Sessions saved before the update check existed have it on.
#[test]
fn an_older_session_checks_for_updates() {
    let saved: Saved = serde_json::from_str(r#"{"record_dir":"D:/videos","language":"fr"}"#).unwrap();
    assert!(saved.updates.check);
    assert_eq!(saved.updates.checked_at, None);
}

/// A desk that found 99.0.0 and can install it, with stand-ins for the
/// download (always checked) and for starting the installer.
fn installing_desk(launch: fn(&std::path::Path) -> Result<(), String>) -> Harness<'static, App> {
    let mut h = desk(small_project());
    let hooks = installing::Hooks {
        able: || Ok(()),
        download: |v, _| Ok(std::path::PathBuf::from(format!("setup-{v}.exe"))),
        check_again: |v| Ok(std::path::PathBuf::from(format!("kept-{v}.exe"))),
        launch,
        forget_older: |_| {},
    };
    h.state_mut().installer = installing::Installer::new(hooks, false);
    let u = &mut h.state_mut().saved.updates;
    u.found = Some("99.0.0".into());
    u.checked_by = crate::update::CURRENT.into();
    settle(&mut h, "it knows it can install", |h| h.state().can_install());
    h.run_steps(3);
    h
}

/// Install now: downloaded and checked, then the installer starts and LiveCraft closes.
#[test]
fn a_newer_release_installs_now() {
    static LAUNCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut h = installing_desk(|p| {
        LAUNCHED.lock().unwrap().push(p.display().to_string());
        Ok(())
    });
    click(&mut h, "Installer…");
    h.get_by_label_contains("LiveCraft 99.0.0 est disponible ; vous utilisez la version");
    click(&mut h, "Installer maintenant");
    settle(&mut h, "the installer starts", |_| !LAUNCHED.lock().unwrap().is_empty());
    assert_eq!(*LAUNCHED.lock().unwrap(), ["setup-99.0.0.exe"]);
    assert_eq!(h.state().saved.updates.pending, None);
    end(h);
}

/// At next start: kept in the session, then checked again and installed by the next real start.
#[test]
fn a_newer_release_installs_at_next_start() {
    static LAUNCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut h = installing_desk(|p| {
        LAUNCHED.lock().unwrap().push(p.display().to_string());
        Ok(())
    });
    click(&mut h, "Installer…");
    click(&mut h, "Au prochain démarrage");
    settle(&mut h, "kept for the next start", |h| h.state().saved.updates.pending.is_some());
    assert_eq!(h.state().saved.updates.pending.as_deref(), Some("99.0.0"));
    h.run_steps(3);
    assert!(h.query_by_label("Installer maintenant").is_none(), "the window closed");
    assert!(LAUNCHED.lock().unwrap().is_empty(), "nothing installs yet");

    // The next start, as a real one would begin.
    let hooks = h.state().installer.hooks;
    h.state_mut().installer = installing::Installer::new(hooks, true);
    settle(&mut h, "the kept installer starts", |_| !LAUNCHED.lock().unwrap().is_empty());
    assert_eq!(*LAUNCHED.lock().unwrap(), ["kept-99.0.0.exe"]);
    assert_eq!(h.state().saved.updates.pending, None);
    end(h);
}

/// Installing closes LiveCraft, so not while something goes out of it.
#[test]
fn nothing_installs_while_an_output_runs() {
    static LAUNCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut h = installing_desk(|p| {
        LAUNCHED.lock().unwrap().push(p.display().to_string());
        Ok(())
    });
    h.state_mut().windows_on[2] = true;
    click(&mut h, "Installer…");
    h.get_by_label_contains("Arrêtez d'abord l'enregistrement");
    click(&mut h, "Installer maintenant");
    h.run_steps(10);
    assert!(
        matches!(h.state().installer.state, installing::Installing::Idle),
        "the disabled button did nothing"
    );

    // Downloaded meanwhile (asked for at next start, say): still waits.
    h.state_mut().installer.state =
        installing::Installing::Ready { version: "99.0.0".into(), path: "setup-99.0.0.exe".into() };
    h.run_steps(3);
    click(&mut h, "Installer maintenant");
    h.run_steps(10);
    assert!(LAUNCHED.lock().unwrap().is_empty());
    h.state_mut().windows_on[2] = false;
    h.run_steps(3);
    click(&mut h, "Installer maintenant");
    settle(&mut h, "installs once the output stops", |_| !LAUNCHED.lock().unwrap().is_empty());
    end(h);
}

/// Not this version: the notice goes away for it, nothing is downloaded.
#[test]
fn a_skipped_version_is_not_offered_again() {
    let mut h = installing_desk(|_| Err("never".into()));
    click(&mut h, "Installer…");
    click(&mut h, "Pas cette version");
    assert_eq!(h.state().saved.updates.dismissed, "99.0.0");
    assert!(h.query_by_label("LiveCraft 99.0.0 est disponible").is_none());
    assert!(matches!(h.state().installer.state, installing::Installing::Idle));
    end(h);
}

/// A download that fails its checks says why, and offers the page instead.
#[test]
fn a_refused_download_says_why() {
    let mut h = installing_desk(|_| Err("never".into()));
    h.state_mut().installer.hooks.download = |_, _| Err(t!("install.unsigned").into());
    click(&mut h, "Installer…");
    click(&mut h, "Installer maintenant");
    let said = "L'installation n'a pas pu se faire : les sommes de contrôle de cette version ne sont pas signées : installez-la depuis sa page";
    settle(&mut h, "the failure is shown", |h| h.query_by_label(said).is_some());
    h.get_by_label("Ouvrir la page de cette version");
    click(&mut h, "Fermer");
    assert!(h.query_by_label(said).is_none());
    end(h);
}

/// A copy that cannot replace itself (portable, a test) only offers the page.
#[test]
fn a_copy_that_cannot_install_only_offers_the_page() {
    let mut h = desk(small_project());
    let u = &mut h.state_mut().saved.updates;
    u.found = Some("99.0.0".into());
    u.checked_by = crate::update::CURRENT.into();
    settle(&mut h, "it knows it cannot install", |h| h.state().installer.able().is_some());
    h.run_steps(3);
    h.get_by_label("LiveCraft 99.0.0 est disponible");
    assert!(h.query_by_label("Installer…").is_none());
    click(&mut h, "Réglages");
    click(&mut h, "À propos");
    h.get_by_label("Installation depuis LiveCraft indisponible : test");
    end(h);
}

/// For what sits low in a scrolled window: a click lands where it is shown.
fn click_shown(h: &mut Harness<'static, App>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run_steps(3);
    click(h, label);
}

fn settle(h: &mut Harness<'static, App>, what: &str, ok: impl Fn(&Harness<'static, App>) -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !ok(h) {
        assert!(Instant::now() < deadline, "{what}");
        wait(h, 40);
    }
}

/// A plug-in picked from the list joins the input's chain and really treats
/// its sound: turning its gain down turns the meter down by as much, and
/// bypassing or removing it gives the sound back.
#[test]
fn a_plugin_added_in_the_audio_settings_treats_the_sound() {
    use crate::plugins::{Owner, tests::test_plugin};
    const TONE: u64 = 16;
    let mut h = desk(small_project());
    h.state().engine.plugins.set_catalog(vec![test_plugin()]);
    let peak = |h: &Harness<'static, App>| h.state().engine.rt(TONE).unwrap().peak();
    let chain = |h: &Harness<'static, App>| {
        project(h).inputs.iter().find(|i| i.id == TONE).unwrap().audio.plugins.clone()
    };
    settle(&mut h, "the test tone plays", |h| peak(h) > 0.01);
    let untreated = peak(&h);

    h.state_mut().editing = Some(TONE);
    h.state_mut().edit_tab = 8;
    h.run_steps(3);
    click_shown(&mut h, "Ajouter un plug-in");
    click(&mut h, "LiveCraft Test Gain");
    let slots = chain(&h);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].id, "org.livecraft.test-gain");
    let key = slots[0].key;
    let view = move |h: &Harness<'static, App>| h.state().engine.plugins.view(Owner::Input(TONE), key);
    settle(&mut h, "the plug-in starts", |h| view(h).is_some_and(|v| v.running));
    h.run_steps(3);
    h.get_by_label("Latence : 32 échantillons (0.7 ms)");

    // As a screen reader or a typed value would set it.
    h.get_by_label("Gain").set_value_accesskit(-20.0);
    h.run_steps(3);
    let gain_db = |h: &Harness<'static, App>| view(h).unwrap().params[0].value as f32;
    settle(&mut h, "the plug-in takes the new gain", |h| (gain_db(h) + 20.0).abs() < 0.01);
    let expected = untreated * 0.1;
    settle(&mut h, "the meter follows the plug-in's gain", |h| (peak(h) - expected).abs() < expected * 0.1);
    settle(&mut h, "the state reaches the project", |h| !chain(h)[0].state.is_empty());

    click_shown(&mut h, "Actif LiveCraft Test Gain");
    assert!(chain(&h)[0].bypass);
    settle(&mut h, "bypass gives the sound back", |h| (peak(h) - untreated).abs() < untreated * 0.05);

    click_shown(&mut h, "Retirer LiveCraft Test Gain");
    assert!(chain(&h).is_empty());
    settle(&mut h, "the plug-in is let go", |h| view(h).is_none());
    end(h);
}

/// Noise suppression is ticked in an input's sound settings, and for a bus and
/// Master in the window of their FX button.
#[test]
fn noise_suppression_is_set_on_an_input_a_bus_and_master() {
    const TONE: u64 = 16;
    let mut p = small_project();
    // A bus shows once an input goes to it.
    p.inputs[0].audio.buses |= 0b10;
    let mut h = desk(p);
    h.state_mut().editing = Some(TONE);
    h.state_mut().edit_tab = 8;
    h.run_steps(3);
    click_shown(&mut h, "Réduction de bruit");
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "Dosage").set_value_accesskit(0.5);
    h.run_steps(3);
    let input =
        |h: &Harness<'static, App>| project(h).inputs.iter().find(|i| i.id == TONE).unwrap().audio.noise;
    assert_eq!((input(&h).enabled, input(&h).amount), (true, 0.5));
    h.state_mut().editing = None;
    h.run_steps(3);

    click(&mut h, "Réduction de bruit et plug-ins Bus A");
    click(&mut h, "Réduction de bruit");
    assert!(project(&h).buses[0].noise.enabled);
    assert!(!project(&h).master_noise.enabled);
    click(&mut h, "Réduction de bruit et plug-ins Général");
    click(&mut h, "Réduction de bruit");
    assert!(project(&h).master_noise.enabled);
    end(h);
}

/// A network input that stops sending pictures gets a red frame and a
/// counter on its card; a still image beside it stays as it was.
#[test]
fn a_card_shows_when_a_live_input_sends_no_pictures() {
    let mut p = small_project();
    p.inputs.clear();
    p.inputs.push(Input::new(1, "Réseau", Kind::Network { url: "udp://127.0.0.1:9".into(), buffer_ms: 0 }));
    p.inputs.push(Input::new(2, "Fixe", Kind::Bars));
    (p.program, p.preview) = (Some(2), Some(2));
    let mut h = desk(p);
    let net = h.state().engine.rt(1).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !net.signal_is_watched() {
        assert!(Instant::now() < deadline, "le mélangeur n'a pas surveillé l'entrée réseau");
        wait(&mut h, 20);
    }
    assert_eq!(net.no_signal_secs(), None, "nothing to say yet");
    net.age_picture(12_000);
    wait(&mut h, 50);
    assert_eq!(net.no_signal_secs(), Some(12));
    assert_eq!(h.state().engine.rt(2).unwrap().no_signal_secs(), None);
    // The card draws the frame and the counter, in the language of the desk.
    assert_eq!(t!("inputs.no_signal", secs = 12), "Aucun signal 12 s");
    net.publish(crate::frame::Frame::solid(2, 2, [5, 5, 5]));
    wait(&mut h, 50);
    assert_eq!(net.no_signal_secs(), None);
    end(h);
}

/// A camera's video mode is picked from the list its device gave, with real
/// clicks; the choice is saved with the input and the note says what was
/// opened. The list is put in the cache by hand: no device is asked.
#[cfg(windows)]
#[test]
fn a_camera_mode_is_picked_from_the_list_and_saved() {
    let device = "Caméra d'essai pour le mode";
    crate::capture_mode::seed(
        device,
        crate::capture_mode::parse_options(
            "[dshow @ 0] pixel_format=yuyv422  min s=1280x720 fps=30 max s=1280x720 fps=30\n\
             [dshow @ 0] pixel_format=yuyv422  min s=640x480 fps=30 max s=640x480 fps=30\n",
        ),
    );
    let mut p = small_project();
    p.inputs.push(Input::new(
        100,
        "Caméra",
        Kind::Camera { device: device.into(), ptz_host: String::new(), mode: String::new() },
    ));
    let mut h = desk(p);
    h.state_mut().editing = Some(100);
    h.run_steps(3);
    let mode = |h: &Harness<'static, App>| match project(h).inputs.iter().find(|i| i.id == 100).unwrap().kind
    {
        Kind::Camera { ref mode, .. } => mode.clone(),
        _ => unreachable!(),
    };
    assert_eq!(mode(&h), "", "automatic until one is picked");
    let picker = h
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|c| c.value().as_deref() == Some("Automatique"));
    picker.expect("the mode picker").click();
    h.run_steps(3);
    h.get_by_label("640x480@30").click();
    h.run_steps(3);
    assert_eq!(mode(&h), "640x480@30");

    // The input restarts on its choice and says what it opened; the show is
    // 320x180, so this mode differs from it. A device that is not there
    // refuses it, and then the note says the device's own mode was used.
    let rt = h.state().engine.rt(100).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let note = loop {
        if let Some(note) = rt.note() {
            break note;
        }
        assert!(Instant::now() < deadline, "no note about the mode");
        wait(&mut h, 20);
    };
    assert!(note.starts_with("Ouverte"), "{note}");
    assert!(
        note.contains("640x480 30 i/s") || note.contains("propre à l'appareil"),
        "the note names the mode opened, or says it was refused: {note}"
    );
    // Whichever it is by now, the window shows it under the picker.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        wait(&mut h, 20);
        let now = rt.note().unwrap_or_default();
        if h.query_by_label(&now).is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "the note is not shown under the picker: {now}");
    }
    end(h);
}

/// A stream that dropped says so once, in the status line: the Stream button
/// keeps its name.
#[test]
fn a_reconnecting_stream_is_said_once_not_on_the_button_too() {
    let mut h = desk(small_project());
    assert_eq!(h.query_all_by_label_contains("Reconnexion").count(), 0);
    h.state().engine.pretend_stream_reconnecting();
    h.run_steps(4);
    assert_eq!(h.query_all_by_label_contains("Reconnexion").count(), 1, "said more than once");
    assert!(h.query_all_by_label_contains("Diffuser").count() >= 1, "the button lost its name");
    end(h);
}

/// The Deinterlace choice of a camera, with real clicks: it shows what the
/// camera starts with (Off), a click on another choice is saved with the input
/// and reaches the source, which restarts on it; a source with no decoder of
/// its own has no such choice.
#[test]
fn the_deinterlace_choice_is_picked_saved_and_reaches_the_source() {
    let mut p = small_project();
    p.inputs.push(Input::new(
        100,
        "Caméra",
        Kind::Camera {
            device: "Caméra d'essai pour le désentrelacement".into(),
            ptz_host: String::new(),
            mode: String::new(),
        },
    ));
    let mut h = desk(p);
    h.state_mut().editing = Some(100);
    h.run_steps(3);
    let setting =
        |h: &Harness<'static, App>| project(h).inputs.iter().find(|i| i.id == 100).unwrap().deinterlace;
    assert_eq!(setting(&h), None, "nothing chosen yet");
    let picker = h
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|c| c.value().as_deref() == Some("Désactivé"));
    picker.expect("the deinterlace picker, showing that a camera starts Off").click();
    h.run_steps(3);
    h.get_by_label("Auto").click();
    h.run_steps(3);
    assert_eq!(setting(&h), Some(Deinterlace::Auto));

    // The source restarts on the choice, and reads it as it starts.
    let deadline = Instant::now() + LIMIT;
    loop {
        wait(&mut h, 20);
        if h.state().engine.rt(100).is_some_and(|rt| rt.deinterlace() == Deinterlace::Auto) {
            break;
        }
        assert!(Instant::now() < deadline, "the source never took the choice");
    }
    end(h);

    // A test pattern has no decoder of its own to deinterlace with.
    let mut h = desk(small_project());
    let bars =
        project(&h).inputs.iter().find(|i| i.kind == Kind::Bars).map(|i| i.id).expect("bars in the sample");
    h.state_mut().editing = Some(bars);
    h.run_steps(3);
    assert!(
        h.get_all_by_role(egui::accesskit::Role::ComboBox).all(|c| c.value().as_deref() != Some("Auto")),
        "no deinterlace picker on a source that cannot use it"
    );
    end(h);
}

/// The channels an input plays, with real clicks: nothing chosen at first, then
/// a pair, saved with the input and told to its running source, with how many
/// the source has beside it and a word on the ones it lacks.
#[test]
fn the_channels_of_a_source_are_picked_saved_and_reach_it() {
    let mut p = small_project();
    p.inputs.push(Input::new(100, "Pupitre", Kind::Ndi { source: String::new() }));
    let mut h = desk(p);
    h.state_mut().editing = Some(100);
    h.state_mut().edit_tab = 8;
    h.run_steps(3);
    let source =
        |h: &Harness<'static, App>| project(h).inputs.iter().find(|i| i.id == 100).unwrap().audio.source;
    let rt = h.state().engine.rt(100).unwrap();
    assert_eq!((source(&h), rt.pick()), (None, None), "nothing chosen yet");
    assert_eq!(h.query_all_by_label_contains("Canaux de la source").count(), 0, "not known yet");
    rt.set_channels(8);
    h.run_steps(3);
    assert!(h.query_by_label("Canaux de la source : 8").is_some());

    h.get_by_label("Choisir les canaux de la source").click();
    h.run_steps(3);
    assert_eq!(source(&h), Some(ChannelPick { left: 1, right: 2 }), "the first pair to begin with");
    for (now, then) in [("1", "5"), ("2", "9")] {
        let combo = h
            .get_all_by_role(egui::accesskit::Role::ComboBox)
            .find(|c| c.value().as_deref() == Some(now))
            .expect("a side's picker");
        combo.click();
        h.run_steps(3);
        h.get_by_label(then).click();
        h.run_steps(3);
    }
    assert_eq!(source(&h), Some(ChannelPick { left: 5, right: 9 }));
    assert_eq!(h.query_all_by_label_contains("reste muet").count(), 1, "the source has no channel 9");
    let deadline = Instant::now() + LIMIT;
    while rt.pick() != Some(ChannelPick { left: 5, right: 9 }) {
        assert!(Instant::now() < deadline, "the source never took the choice");
        wait(&mut h, 20);
    }
    assert!(Arc::ptr_eq(&rt, &h.state().engine.rt(100).unwrap()), "the source was not started again");

    h.get_by_label("Choisir les canaux de la source").click();
    h.run_steps(3);
    assert_eq!(source(&h), None);
    end(h);
}

/// The reported bug: an autosave that could not write said nothing, and the
/// person believed their desk was kept.
#[test]
fn an_autosave_that_cannot_write_says_so() {
    let dir = std::env::temp_dir().join(format!("livecraft-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A file where the session's folder should be: nothing can be written under it.
    let blocker = dir.join("not-a-folder");
    std::fs::write(&blocker, b"").unwrap();
    let session = blocker.join("session.json");
    assert!(saved(small_project()).store(&session).is_err());

    let mut h = desk(small_project());
    h.state_mut().session_file = Some(session);
    h.state_mut().last_autosave = Instant::now().checked_sub(Duration::from_secs(31)).unwrap();
    let deadline = Instant::now() + LIMIT;
    loop {
        wait(&mut h, 20);
        let said = h.state().message.as_ref().map(|(m, _)| m.clone()).unwrap_or_default();
        if said.starts_with("La session n'a pas pu être enregistrée") {
            break;
        }
        assert!(Instant::now() < deadline, "the failed autosave was never shown: {said:?}");
    }
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A session that can be neither read nor set aside is left alone, so that
/// the next autosave does not overwrite what could still be recovered.
#[test]
fn an_unreadable_session_that_cannot_be_set_aside_is_not_saved_over() {
    let dir = std::env::temp_dir().join(format!("livecraft-unreadable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let session = dir.join("session.json");
    // The place it would be set aside holds a folder that is not empty.
    std::fs::create_dir_all(session.with_extension("illisible.json").join("x")).unwrap();
    std::fs::write(&session, b"{ damaged").unwrap();
    let (_, kept) = Saved::load_from(&session);
    assert!(kept, "the window is told to leave it alone");
    assert_eq!(std::fs::read(&session).unwrap(), b"{ damaged");

    let mut h = desk(small_project());
    h.state_mut().session_file = Some(session.clone());
    h.state_mut().keep_off_unreadable_session();
    assert!(h.state().not_saving && h.state().session_file.is_none());
    end(h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn title_presets_are_renamed_moved_and_deleted() {
    let mut p = small_project();
    let names = ["Un", "Deux", "Trois", "Quatre"];
    if let Some(Kind::Title { presets, .. }) = p.inputs.iter_mut().find(|i| i.id == 11).map(|i| &mut i.kind) {
        *presets = names.iter().map(|n| TitlePreset { name: n.to_string(), ..Default::default() }).collect();
    }
    let mut h = desk(p);
    h.state_mut().editing = Some(11);
    h.state_mut().edit_tab = 0;
    h.run_steps(3);
    let shown = |h: &Harness<'static, App>| match &project(h).inputs.iter().find(|i| i.id == 11).unwrap().kind
    {
        Kind::Title { presets, .. } => presets.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
        _ => unreachable!(),
    };
    let field = h.get_by_label("Nom du préréglage 2");
    field.focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Nom du préréglage 2").type_text("Deuxième");
    h.run_steps(3);
    assert_eq!(shown(&h), ["Un", "Deuxième", "Trois", "Quatre"]);
    click(&mut h, "Descendre Un");
    assert_eq!(shown(&h), ["Deuxième", "Un", "Trois", "Quatre"]);
    click(&mut h, "Monter Quatre");
    assert_eq!(shown(&h), ["Deuxième", "Un", "Quatre", "Trois"]);
    click(&mut h, "Retirer Trois");
    assert_eq!(shown(&h), ["Deuxième", "Un", "Quatre"]);
    click(&mut h, "Choisir Deuxième");
    click(&mut h, "Choisir Quatre");
    click(&mut h, "Retirer les 2 choisis");
    assert_eq!(shown(&h), ["Un"]);
    end(h);
}
