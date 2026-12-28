//! What the saved data must keep doing as the program changes.

use crate::model::*;

/// A title's data binding is still saved and read as `[source, text, sub]`.
#[test]
fn a_title_data_binding_keeps_its_saved_shape() {
    let link: DataLink = serde_json::from_str("[2, 0, 3]").unwrap();
    assert_eq!(link, DataLink { source: 2, text: 0, sub: 3, ..Default::default() });
    assert_eq!(serde_json::to_string(&link).unwrap(), "[2,0,3]");
}

/// Formats and a colour column are saved beside the columns, and read back.
#[test]
fn a_title_data_binding_with_formats_comes_back_whole() {
    let link = DataLink {
        source: 1,
        text: 2,
        sub: 3,
        text_format: CellFormat::Duration { seconds: true, hours: false, tenths: true },
        sub_format: CellFormat::Text { case: TextCase::Upper, trim: true, max: 12 },
        colour: Some(4),
    };
    let saved = serde_json::to_string(&link).unwrap();
    assert!(saved.starts_with('{'), "{saved}");
    assert_eq!(serde_json::from_str::<DataLink>(&saved).unwrap(), link);
    let partial: DataLink = serde_json::from_str(r#"{"source":1,"text":2,"sub":3,"colour":4}"#).unwrap();
    assert_eq!((partial.text_format, partial.colour), (CellFormat::AsIs, Some(4)));
}

/// A file saved by an earlier version has fewer fields, and must still open.
#[test]
fn older_files_keep_opening() {
    let mut v = serde_json::to_value(Project::sample()).unwrap();
    let p = v.as_object_mut().unwrap();
    p.remove("overlay_last");
    p.remove("layer_templates");
    p.remove("multiviews");
    p.remove("hardware_decoding");
    p.remove("master_plugins");
    p.remove("master_noise");
    for bus in p["buses"].as_array_mut().unwrap() {
        bus.as_object_mut().unwrap().remove("plugins");
        bus.as_object_mut().unwrap().remove("noise");
    }
    p.remove("net_outs");
    p.remove("replay");
    p.remove("ndi_out");
    p.remove("omt_out");
    for overlay in p["overlay_cfg"].as_array_mut().unwrap() {
        overlay.as_object_mut().unwrap().remove("crop");
        overlay.as_object_mut().unwrap().remove("shape");
    }
    // Outputs saved before they had a size and rate of their own.
    for list in ["records", "streams", "srt"] {
        for output in p[list].as_array_mut().unwrap() {
            let o = output.as_object_mut().unwrap();
            o.remove("size");
            o.remove("rate_div");
            o.remove("passphrase");
        }
    }
    for input in p["inputs"].as_array_mut().unwrap() {
        let i = input.as_object_mut().unwrap();
        i.remove("auto_pause");
        i.remove("deinterlace");
        let audio = i["audio"].as_object_mut().unwrap();
        audio.remove("delay_ms");
        audio.remove("plugins");
        audio.remove("noise");
        audio.remove("source");
        if let Some(title) = i["kind"].get_mut("Title").and_then(|t| t.as_object_mut()) {
            title.remove("font");
            title.remove("size");
        }
    }
    let back: Project = serde_json::from_value(v).unwrap();
    assert_eq!(back.inputs.len(), Project::sample().inputs.len());
    assert!(back.hardware_decoding, "the card helps unless someone turned it off");
    assert_eq!(back.net_outs, NetOuts::default(), "les sorties réseau restent éteintes");
    let noise = back.inputs.iter().map(|i| i.audio.noise).chain(back.buses.iter().map(|b| b.noise));
    assert!(noise.chain([back.master_noise]).all(|n| !n.enabled), "the sound is left as it was");
    assert!(back.overlay_cfg.iter().all(|c| c.crop == [0.0; 4]), "overlays keep their whole picture");
    assert!(back.inputs.iter().all(|i| i.audio.source.is_none()), "each input keeps the sound it had");
    assert_eq!(back.replay, Default::default(), "no angle is moved");
    let [first, second] = &back.multiviews;
    assert_eq!(
        (first.on_top, first.size(), second.on_top, second.size()),
        (true, 8, false, 16),
        "the two layouts of before"
    );
    assert!(!first.chosen && !second.chosen);
    assert!(
        back.inputs.iter().all(|i| i.deinterlace.is_none()),
        "a file saved before the setting chose nothing"
    );
    // Such outputs are made at the project's size and rate, as they were.
    let own = |size: &str, div: u32| (size.is_empty(), div);
    assert!(back.records.iter().all(|r| own(&r.size, r.rate_div) == (true, 1)));
    assert!(back.streams.iter().all(|s| own(&s.size, s.rate_div) == (true, 1)));
    assert!(back.streams.iter().all(|s| s.passphrase.is_empty()));
    assert!(back.srt.iter().all(|s| own(&s.size, s.rate_div) == (true, 1)));
}

/// Layers, overlays and masks saved before there were shapes stay as they were.
#[test]
fn older_layers_and_masks_have_no_shape() {
    let layer = r#"{"input":1,"visible":true,"placement":{"x":0.1,"y":0.1,"scale":0.5},
        "crop":[0.0,0.0,0.0,0.0],"border":{"color":[1,2,3],"thickness":4.0,"radius":5.0}}"#;
    let layer: Layer = serde_json::from_str(layer).unwrap();
    assert_eq!((layer.shape, layer.border.radius), (Shape::default(), 5.0));
    let mask =
        r#"{"kind":"AlphaMask","enabled":true,"strength":0.4,"path":"m.png","crop":[0.0,0.0,0.0,0.0]}"#;
    let mask: Effect = serde_json::from_str(mask).unwrap();
    assert!(!mask.shape.is_on() && mask.path == "m.png");
    assert!(!OverlayCfg::default().shape.is_on());
}

/// A camera's pictures carry no flag, so Auto looks at every one of them and
/// costs about a quarter of a core per 1080 camera. A show saved before there
/// was a choice must not start paying that: its cameras come up Off, and what
/// is flagged by the file or the stream itself is Auto as the setting intends.
#[test]
fn a_project_saved_before_deinterlacing_opens_with_its_cameras_off() {
    let old = r#"{"inputs":[
        {"id":1,"name":"Cam","kind":{"Camera":{"device":"x","ptz_host":""}}},
        {"id":2,"name":"Net","kind":{"Network":{"url":"srt://x","buffer_ms":0}}},
        {"id":3,"name":"Clip","kind":{"Video":{"path":"a.mp4","looped":false,"mark_in":0,"mark_out":0,"rate":1.0}}},
        {"id":4,"name":"Bars","kind":"Bars"}]}"#;
    let p: Project = serde_json::from_str(old).unwrap();
    let setting = |n: usize| p.inputs[n].deinterlacing();
    assert_eq!(setting(0), Deinterlace::Off, "an old camera pays nothing new");
    assert_eq!(setting(1), Deinterlace::Auto, "the stream says itself if it is interlaced");
    assert_eq!(setting(2), Deinterlace::Auto, "the file says itself if it is interlaced");
    // Opening and saving again changes nothing, until someone chooses.
    let json = serde_json::to_string(&p).unwrap();
    assert!(!json.contains("deinterlace"), "nothing written for a choice nobody made");
    let back: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(back.inputs[0].deinterlacing(), Deinterlace::Off);
    // A camera someone set to Auto stays Auto.
    let chosen = r#"{"inputs":[{"id":1,"name":"Cam","kind":{"Camera":{"device":"x","ptz_host":""}},"deinterlace":"Auto"}]}"#;
    let p: Project = serde_json::from_str(chosen).unwrap();
    assert_eq!(p.inputs[0].deinterlacing(), Deinterlace::Auto);
}

/// Channels are written only once chosen, and kept in range whatever a file
/// edited by hand says.
#[test]
fn the_channels_chosen_are_saved_and_nothing_is_written_until_then() {
    let old = r#"{"inputs":[{"id":1,"name":"NDI","kind":{"Ndi":{"source":"x"}},"audio":{"volume":0.5,"channel":1}}]}"#;
    let mut p: Project = serde_json::from_str(old).unwrap();
    assert_eq!((p.inputs[0].audio.source, p.inputs[0].audio.channel), (None, 1));
    assert!(!serde_json::to_string(&p).unwrap().contains(r#""source":null"#));
    p.inputs[0].audio.source = Some(ChannelPick { left: 5, right: 6 });
    let back: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back.inputs[0].audio.source, Some(ChannelPick { left: 5, right: 6 }));
    let odd = old.replace(r#""channel":1"#, r#""source":{"left":0,"right":99}"#);
    let p: Project = serde_json::from_str(&odd).unwrap();
    assert_eq!(p.inputs[0].audio.source.unwrap().sides(), [1, 16]);
    assert!(p.inputs[0].kind.has_channels());
    for k in [Kind::Tone, Kind::Bars, Kind::VideoDelay { source: None, ms: 0 }] {
        assert!(!k.has_channels(), "{k:?}");
    }
}

#[test]
fn deinterlacing_is_saved_and_only_sources_that_have_it_offer_it() {
    let json = r#"{"inputs":[{"id":1,"name":"Cam","kind":{"Camera":{"device":"x","ptz_host":""}},"deinterlace":"On"}]}"#;
    let p: Project = serde_json::from_str(json).unwrap();
    assert_eq!(p.inputs[0].deinterlacing(), Deinterlace::On);
    let back: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(back.inputs[0].deinterlacing(), Deinterlace::On);
    let kind = Kind::Camera { device: "x".into(), ptz_host: String::new(), mode: String::new() };
    let before = Input::new(1, "A", kind);
    assert_eq!(
        before.deinterlacing(),
        Deinterlace::Off,
        "a new camera starts Off: Auto costs it a quarter core"
    );
    let mut after = before.clone();
    after.deinterlace = Some(Deinterlace::Auto);
    // An editor writes it back.
    let mut current = before.clone();
    current.merge_changes(&before, after);
    assert_eq!(current.deinterlacing(), Deinterlace::Auto);
    assert!(before.kind.can_deinterlace());
    for k in [Kind::Bars, Kind::Screen, Kind::Clock, Kind::Ndi { source: String::new() }] {
        assert!(!k.can_deinterlace(), "{k:?}");
    }
}

#[test]
fn an_editor_only_writes_what_it_changed() {
    let before = Input::new(1, "A", Kind::Bars);
    let mut after = before.clone();
    after.name = "B".into();
    let mut live = before.clone();
    live.audio.muted = true;
    live.merge_changes(&before, after);
    assert_eq!(live.name, "B");
    assert!(live.audio.muted, "changed elsewhere meanwhile, must stay");
}

#[test]
fn a_project_file_leaves_its_secrets_behind() {
    let mut p = Project::blank();
    p.streams[0].key = "cle".into();
    p.streams[1].url = "srt://h:9000?StreamID=abc&latency=200&passphrase=abc".into();
    p.streams[2].passphrase = "abc".into();
    p.srt[0].url = "srt://h:9000?mode=caller&passphrase=abc&latency=200".into();
    let url = "srt://h:1?passphrase=abc".to_string();
    p.inputs.push(Input::new(1, "N", Kind::Network { url, buffer_ms: 0 }));
    let p = p.without_secrets();
    assert_eq!(p.streams[0].key, "");
    assert_eq!(p.streams[1].url, "srt://h:9000?latency=200");
    assert!(p.streams.iter().all(|s| s.key.is_empty() && s.passphrase.is_empty()));
    assert_eq!(p.srt[0].url, "srt://h:9000?mode=caller&latency=200");
    assert_eq!(p.inputs[0].kind, Kind::Network { url: "srt://h:1".into(), buffer_ms: 0 });
}

/// The key and passphrase of an srt:// destination are put in its address in
/// place, wherever they were typed, and those of the address win: it was
/// pasted whole.
#[test]
fn an_srt_destination_is_addressed_with_its_key_and_passphrase() {
    let dest = |url: &str, key: &str, passphrase: &str| StreamCfg {
        url: url.into(),
        key: key.into(),
        passphrase: passphrase.into(),
        ..StreamCfg::default()
    };
    let whole = "srt://h:9000?latency=200&streamid=publish%3Aa%20b&passphrase=0123%2F56789";
    assert_eq!(dest(" SRT://h:9000?latency=200 ", " publish:a b ", "0123/56789").address(), whole);
    let pasted = "srt://h:9000?passphrase=0123%2f56789&latency=200&streamid=publish:a%20b";
    let mut c = dest(pasted, "old", "");
    assert_eq!(c.address(), whole);
    assert_eq!(c.secrets(), ["old", "publish:a b", "0123/56789"]);
    c.take_secrets();
    assert_eq!(c, dest("srt://h:9000?latency=200", "publish:a b", "0123/56789"));
    // One that holds none is left as it is being typed.
    let mut typed = dest("SRT://h:9000?", "k", "");
    typed.take_secrets();
    assert_eq!(typed.url, "SRT://h:9000?");
    assert_eq!(dest("rtmp://h/app/", " k ", "unused").address(), "rtmp://h/app/k");
}

#[test]
fn a_new_setting_is_not_a_new_source() {
    let video =
        |path: &str, rate| Kind::Video { path: path.into(), looped: false, mark_in: 0, mark_out: 0, rate };
    assert!(video("a", 1.0).same_source(&video("a", 2.0)));
    assert!(!video("a", 1.0).same_source(&video("b", 1.0)));
    assert!(!Kind::Bars.same_source(&Kind::Clock));
    // Another presentation starts at its first slide, not where the last one was.
    let deck = |path: &str| Kind::PowerPoint { path: path.into() };
    assert!(!deck("a.pptx").same_source(&deck("b.pptx")));
}

fn call(token: &str, turn_password: &str) -> Kind {
    Kind::VideoCall {
        token: token.into(),
        address: "studio.example".into(),
        stun: "stun:s:3478".into(),
        turn: "turn:t:3478".into(),
        turn_user: "u".into(),
        turn_password: turn_password.into(),
        return_sound: ReturnSound::Bus(2),
    }
}

#[test]
fn a_project_file_leaves_the_guest_link_behind() {
    let mut p = Project::blank();
    p.inputs.push(Input::new(1, "Invité", call("0123456789abcdef", "mdp")));
    let p = p.without_secrets();
    assert_eq!(p.inputs[0].kind, call("", ""), "the link and the TURN password stay on this computer");
}

#[test]
fn a_call_saved_with_fewer_settings_still_opens() {
    let json = r#"{"inputs":[{"id":1,"name":"Invité","kind":{"VideoCall":{"token":"ab"}}}]}"#;
    let p: Project = serde_json::from_str(json).unwrap();
    let Kind::VideoCall { token, return_sound, stun, .. } = &p.inputs[0].kind else { panic!() };
    assert_eq!((token.as_str(), *return_sound, stun.as_str()), ("ab", ReturnSound::MasterMinusGuest, ""));
}

#[test]
fn changing_what_a_guest_hears_keeps_them_connected() {
    let before = call("a", "p");
    let mut after = before.clone();
    if let Kind::VideoCall { return_sound, address, .. } = &mut after {
        *return_sound = ReturnSound::Off;
        address.clear();
    }
    assert!(!after.restarts_source(&before));
    assert!(call("b", "p").restarts_source(&before), "a new link drops the old guest");
    assert!(call("a", "q").restarts_source(&before), "new TURN settings need a new call");
    assert!(Kind::Clock.restarts_source(&Kind::Bars));
}

/// Renaming, moving or deleting a title's presets leaves what it shows alone.
#[test]
fn editing_a_titles_presets_does_not_restart_it() {
    let before = Project::sample().inputs.into_iter().find(|i| i.id == 11).unwrap().kind;
    let mut after = before.clone();
    if let Kind::Title { presets, .. } = &mut after {
        presets.push(TitlePreset { name: "Un".into(), ..Default::default() });
    }
    assert!(!after.restarts_source(&before));
    if let Kind::Title { text, .. } = &mut after {
        text.push('!');
    }
    assert!(after.restarts_source(&before), "a new text is shown");
}

/// Later versions will add to sets too: what is missing takes its default.
#[test]
fn a_virtual_set_with_missing_fields_still_opens() {
    let kind: Kind = serde_json::from_str(r#"{"VirtualSet":{"cameras":[{"name":"Large"}]}}"#).unwrap();
    let Kind::VirtualSet { look, background, cameras, camera, .. } = kind else { panic!("{kind:?}") };
    assert_eq!((look, background, camera), (SetLook::Studio, None, 0));
    assert_eq!(cameras[0].view, SetView::default());
}

/// Nothing runs for a delay: a new source or time is followed at once, and
/// what it already holds keeps playing.
#[test]
fn a_video_delay_saved_without_its_settings_still_opens() {
    let kind: Kind = serde_json::from_str(r#"{"VideoDelay":{}}"#).unwrap();
    assert_eq!(kind, Kind::VideoDelay { source: None, ms: 0 });
    let a = Kind::VideoDelay { source: Some(1), ms: 500 };
    let b = Kind::VideoDelay { source: Some(2), ms: 900 };
    assert!(!b.restarts_source(&a));
    assert!(b.same_source(&a));
    assert!(b.restarts_source(&Kind::Scene));
}

/// A camera saved before it had a video mode opens in automatic, and a new
/// pick opens the device again.
#[test]
fn a_camera_saved_without_a_mode_opens_in_automatic() {
    let kind: Kind = serde_json::from_str(r#"{"Camera":{"device":"DeckLink","ptz_host":""}}"#).unwrap();
    let Kind::Camera { ref device, ref ptz_host, ref mode } = kind else { panic!("not a camera") };
    assert_eq!((device.as_str(), ptz_host.as_str(), mode.as_str()), ("DeckLink", "", ""));
    let picked: Kind =
        serde_json::from_str(r#"{"Camera":{"device":"DeckLink","ptz_host":"","mode":"1920x1080@25"}}"#)
            .unwrap();
    assert!(matches!(&picked, Kind::Camera { mode, .. } if mode == "1920x1080@25"));
    assert!(picked.restarts_source(&kind));
}
