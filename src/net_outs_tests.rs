use super::*;
use crate::functions::Args;
use crate::model::{Input, Kind, Project};
use crate::netvideo::Sender;
use std::time::Instant;

/// What the last picture and block of sound sent were.
#[derive(Default, Clone, Copy)]
struct Sent {
    colour: [u8; 3],
    peak: f32,
    pictures: usize,
}

/// A network that only remembers, for computers without a runtime.
#[derive(Default, Clone)]
struct Fake(Arc<Mutex<HashMap<String, Sent>>>);

struct FakeSender(Fake, String);

impl Sender for FakeSender {
    fn video(&mut self, f: &Frame, _: u32) {
        let mut all = self.0.0.lock().unwrap();
        let sent = all.entry(self.1.clone()).or_default();
        sent.colour.copy_from_slice(&f.data[..3]);
        sent.pictures += 1;
    }

    fn audio(&mut self, stereo: &[f32]) {
        let peak = stereo.iter().fold(0f32, |m, v| m.max(v.abs()));
        self.0.0.lock().unwrap().entry(self.1.clone()).or_default().peak = peak;
    }

    fn connections(&self) -> u32 {
        1
    }
}

impl Fake {
    fn open(&self, net: Net, name: &str, fps: u32) -> Result<NetOut, String> {
        Ok(NetOut::through(Box::new(FakeSender(self.clone(), name.into())), net, name, fps))
    }

    fn start(&self, engine: &Engine, value: Option<&str>) -> Result<usize, String> {
        engine.start_net_as(value, |net, name, fps| self.open(net, name, fps))
    }

    /// Waits until what is sent as `name` is as `right` wants it.
    fn until(&self, name: &str, right: impl Fn(Sent) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let sent = self.0.lock().unwrap().get(name).copied().unwrap_or_default();
            if sent.pictures > 0 && right(sent) {
                return;
            }
            assert!(Instant::now() < deadline, "{name}: {:?}, peak {}", sent.colour, sent.peak);
            thread::sleep(Duration::from_millis(10));
        }
    }
}

const RED: [u8; 3] = [220, 30, 30];
const BLUE: [u8; 3] = [30, 30, 220];
const BLACK: [u8; 3] = [0; 3];

fn plain(net: Net, name: &str) -> NetOutCfg {
    NetOutCfg::new(net, name)
}

fn out(net: Net, name: &str, route: Route, sound: NetSound) -> NetOutCfg {
    NetOutCfg { route, sound, ..plain(net, name) }
}

/// Red on air, blue (2) and a muted tone (3) off air.
fn engine_with(list: Vec<NetOutCfg>) -> Arc<Engine> {
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (64, 36);
    p.inputs = vec![
        Input::new(1, "Rouge", Kind::Solid { color: RED }),
        Input::new(2, "Bleu", Kind::Solid { color: BLUE }),
        Input::new(3, "Son", Kind::Tone),
    ];
    p.inputs[2].audio.muted = true;
    p.program = Some(1);
    p.net_outs.0 = list;
    Engine::start(p)
}

fn ticked(engine: &Engine) -> Vec<bool> {
    engine.state.lock().unwrap().project.net_outs.iter().map(|o| o.enabled).collect()
}

/// The places in the list that send, each with the number of its sender.
fn sending(engine: &Engine) -> Vec<(Option<usize>, u64)> {
    engine.net.lock().unwrap().iter().map(|o| (o.entry, o.id)).collect()
}

fn places(engine: &Engine) -> Vec<Option<usize>> {
    sending(engine).into_iter().map(|(entry, _)| entry).collect()
}

#[test]
fn a_value_names_kinds_numbers_or_names() {
    let list = ["LiveCraft", "Salle, retour", "4"].map(|name| plain(Net::Ndi, name));
    let list = [&[plain(Net::Omt, "")], &list[..]].concat();
    let read = |v: &str| read_named(v, &list).map(|n| (n.kinds, n.outs));
    assert_eq!(read("NDI"), Some((vec![Net::Ndi], vec![])));
    assert_eq!(read("omt"), Some((vec![Net::Omt], vec![])));
    assert_eq!(read("NDI,OMT"), Some((vec![Net::Ndi, Net::Omt], vec![])));
    assert_eq!(read(" ndi + omt "), Some((vec![Net::Ndi, Net::Omt], vec![])));
    assert_eq!(read(""), Some((vec![], vec![])), "nothing named");
    assert_eq!(read("3"), Some((vec![], vec![2])));
    assert_eq!(read("1, 3"), Some((vec![], vec![0, 2])));
    assert_eq!(read("salle, RETOUR"), Some((vec![], vec![2])), "a name with a comma, in any case");
    assert_eq!(read("LiveCraft"), Some((vec![], vec![0, 1])), "an NDI and an OMT output share a name");
    assert_eq!(read("LiveCraft 3"), None, "not output 3 beside LiveCraft");
    for unknown in ["NDI,SRT", "0", "5", "1,9", "Salle"] {
        assert_eq!(read(unknown), None, "{unknown}");
    }
}

/// A kind acts as it did with one output of each: it ticks, all that is
/// ticked starts, and all stops.
#[test]
fn a_kind_starts_all_that_is_ticked_and_ticks_one_when_none_is() {
    let engine = engine_with(vec![plain(Net::Ndi, "a"), plain(Net::Omt, "a"), plain(Net::Ndi, "b")]);
    let fake = Fake::default();
    assert!(fake.start(&engine, None).is_err(), "nothing ticked");
    assert!(fake.start(&engine, Some("NDI,FOO")).is_err());
    assert_eq!(ticked(&engine), [false; 3], "an unknown name ticks nothing");
    fake.start(&engine, Some("NDI")).unwrap();
    assert_eq!(ticked(&engine), [true, false, false], "one NDI output, not every one");
    assert_eq!(places(&engine), [Some(0)]);
    engine.stop_net_named(None).unwrap();

    let tick = |n: usize, on| engine.state.lock().unwrap().project.net_outs[n].enabled = on;
    tick(0, false);
    tick(2, true);
    fake.start(&engine, Some("NDI,OMT")).unwrap();
    assert_eq!(ticked(&engine), [false, true, true], "the NDI output already ticked is the one meant");
    assert_eq!(places(&engine), [Some(1), Some(2)]);
    engine.stop_net_named(Some("NDI")).unwrap();
    assert!(!engine.is_net(), "a kind stops all, as it always did");

    engine.state.lock().unwrap().project.net_outs.retain(|o| o.net == Net::Ndi);
    assert!(fake.start(&engine, Some("OMT")).is_err(), "none in the list");
    engine.shutdown();
}

/// A number or a name starts and stops one output, and the others keep the
/// very senders they had.
#[test]
fn one_output_starts_and_stops_beside_the_others() {
    let engine = engine_with(["a", "b", "c"].map(|name| plain(Net::Ndi, name)).into());
    engine.state.lock().unwrap().project.net_outs[0].enabled = true;
    let fake = Fake::default();
    let call = |name, value| engine.call(name, &Args::new().value(value));
    assert_eq!(fake.start(&engine, Some("c")), Ok(1));
    assert_eq!(places(&engine), [Some(2)], "alone, though another is ticked");
    let third = sending(&engine)[0];
    assert_eq!(fake.start(&engine, None), Ok(1), "only the ticked one not sending yet");
    assert_eq!(places(&engine), [Some(0), Some(2)]);
    assert_eq!(sending(&engine)[1], third, "still the same sender");
    assert_eq!(fake.start(&engine, None), Ok(0), "nothing left to start is no error");
    call("StartStopNetOutput", "1").unwrap();
    assert_eq!(sending(&engine), [third]);
    call("StopNetOutput", "b").unwrap();
    assert_eq!(sending(&engine), [third], "it was not sending");
    assert!(call("StopNetOutput", "d").is_err());
    assert_eq!(sending(&engine), [third], "an unknown name stops nothing");
    call("StopNetOutput", "3").unwrap();
    assert!(!engine.is_net());
    engine.shutdown();
}

#[test]
fn two_outputs_of_a_kind_with_one_name_are_refused() {
    let list = vec![plain(Net::Ndi, "Régie"), plain(Net::Omt, "Régie"), plain(Net::Ndi, " RÉGIE ")];
    let engine = engine_with(list);
    let fake = Fake::default();
    fake.start(&engine, Some("1,2")).unwrap();
    let before = sending(&engine);
    let said = fake.start(&engine, Some("3")).unwrap_err();
    assert!(said.contains("RÉGIE"), "{said}");
    assert_eq!(sending(&engine), before, "those sending go on");
    let list = engine.state.lock().unwrap().project.net_outs.clone();
    assert_eq!((list.clash(0), list.clash(1), list.clash(2)), (Some(2), None, Some(0)));
    engine.shutdown();

    let mut list = NetOuts::default();
    while list.len() < NET_OUTS {
        list.add();
    }
    assert!((0..NET_OUTS).all(|n| list.clash(n).is_none()), "each added has a name of its own");
    list.add();
    assert_eq!(list.len(), NET_OUTS);
}

/// A start that fails closes what it had opened, and nothing else.
#[test]
fn a_failed_start_leaves_the_running_outputs_alone() {
    let engine = engine_with(["a", "b", "c"].map(|name| plain(Net::Ndi, name)).into());
    let fake = Fake::default();
    fake.start(&engine, Some("1")).unwrap();
    let before = sending(&engine);
    let failed = engine.start_net_as(Some("2,3"), |net, name, fps| {
        if name == "c" { Err("non".into()) } else { fake.open(net, name, fps) }
    });
    assert_eq!(failed, Err("non".into()));
    assert_eq!(sending(&engine), before);
    engine.shutdown();
}

/// Each output sends its own route and its own sound, follows its settings
/// while it sends, and falls back on the program when its input closes.
#[test]
fn each_output_sends_its_own_picture_and_sound() {
    let engine = engine_with(vec![
        out(Net::Ndi, "programme", Route::Output, NetSound::Master),
        out(Net::Ndi, "caméra", Route::Input(2), NetSound::Bus(1)),
        out(Net::Ndi, "son", Route::Input(3), NetSound::Input),
        out(Net::Omt, "aperçu", Route::Preview, NetSound::Master),
    ]);
    let fake = Fake::default();
    fake.start(&engine, Some("1,2,3,4")).unwrap();
    let silent = |s: Sent| s.peak == 0.0;
    fake.until("programme", |s| s.colour == RED && silent(s));
    fake.until("caméra", |s| s.colour == BLUE && silent(s));
    fake.until("son", |s| s.colour == BLACK && s.peak > 0.05);
    fake.until("aperçu", |s| s.colour == BLACK && silent(s));

    // The tone on bus A alone reaches the output of that bus alone.
    {
        let mut s = engine.state.lock().unwrap();
        let tone = s.input_mut(3).unwrap();
        (tone.audio.muted, tone.audio.follow, tone.audio.buses) = (false, false, 0b10);
        s.project.preview = Some(2);
    }
    fake.until("caméra", |s| s.peak > 0.05);
    fake.until("programme", silent);
    fake.until("aperçu", |s| s.colour == BLUE);

    engine.state.lock().unwrap().project.net_outs[3].route = Route::Output;
    engine.follow_net_settings();
    fake.until("aperçu", |s| s.colour == RED);

    engine.close_input(2);
    engine.close_input(3);
    fake.until("caméra", |s| s.colour == RED);
    fake.until("son", |s| s.colour == RED && silent(s));
    let list = engine.state.lock().unwrap().project.net_outs.clone();
    assert!(list.iter().all(|o| o.route == Route::Output), "{list:?}");
    assert_eq!(list[1].sound, NetSound::Bus(1), "a bus goes on");
    assert_eq!(list[2].sound, NetSound::Master, "there is no input left to hear");
    engine.shutdown();
}

/// Removing an output stops it, and the numbers of the others follow.
#[test]
fn removing_an_output_stops_it_alone() {
    let blue = out(Net::Ndi, "c", Route::Input(2), NetSound::Master);
    let engine = engine_with(vec![plain(Net::Ndi, "a"), plain(Net::Ndi, "b"), blue]);
    let fake = Fake::default();
    fake.start(&engine, Some("1,2,3")).unwrap();
    let before = sending(&engine);
    engine.remove_net_out(1);
    assert_eq!(sending(&engine), [before[0], (Some(1), before[2].1)]);
    engine.follow_net_settings();
    fake.until("c", |s| s.colour == BLUE);
    engine.call("StopNetOutput", &Args::new().value("2")).unwrap();
    assert_eq!(sending(&engine), [before[0]]);
    engine.remove_net_out(9);
    assert_eq!(ticked(&engine).len(), 2);
    engine.shutdown();
}

/// Opening a project stops what showed an input, whose number may be another
/// one's there. The rest goes on, with the settings of its name there.
#[test]
fn another_project_takes_over_the_outputs_of_its_names() {
    let blue = |name, id| out(Net::Ndi, name, Route::Input(id), NetSound::Master);
    let engine = engine_with(vec![plain(Net::Ndi, "a"), blue("b", 2), plain(Net::Ndi, "c")]);
    let fake = Fake::default();
    fake.start(&engine, Some("1,2,3")).unwrap();
    let before = sending(&engine);
    let mut next = Project::blank();
    (next.out_w, next.out_h) = (64, 36);
    next.inputs = vec![Input::new(7, "Bleu", Kind::Solid { color: BLUE })];
    next.net_outs.0 = vec![plain(Net::Omt, "a"), blue("a", 7)];
    engine.load_project(next);
    assert_eq!(sending(&engine), [(Some(1), before[0].1), (None, before[2].1)]);
    fake.until("a", |s| s.colour == BLUE);
    engine.call("StopNetOutput", &Args::new()).unwrap();
    assert!(!engine.is_net(), "one no longer in the list stops with the rest");
    engine.shutdown();
}

/// A project file from before the list, as the version before wrote it.
fn older(ndi: (bool, &str), omt: (bool, &str)) -> serde_json::Value {
    let mut v = serde_json::to_value(Project::sample()).unwrap();
    let p = v.as_object_mut().unwrap();
    p.remove("net_outs").expect("the list is written");
    for (key, (enabled, name)) in [("ndi_out", ndi), ("omt_out", omt)] {
        p.insert(key.into(), serde_json::json!({ "enabled": enabled, "name": name }));
    }
    v
}

#[test]
fn the_two_outputs_of_an_older_project_become_the_first_two() {
    for (ndi, omt) in [
        ((false, "LiveCraft"), (false, "LiveCraft")),
        ((true, "LiveCraft"), (false, "LiveCraft")),
        ((false, "Salle"), (true, "Régie 2")),
        ((true, "Salle"), (true, "Salle")),
    ] {
        let opened: Project = serde_json::from_value(older(ndi, omt)).unwrap();
        let first = |net, (enabled, name): (bool, &str)| NetOutCfg { enabled, ..plain(net, name) };
        assert_eq!(opened.net_outs.0, [first(Net::Ndi, ndi), first(Net::Omt, omt)]);
        let mut again = opened.clone();
        for _ in 0..2 {
            again = serde_json::from_str(&serde_json::to_string_pretty(&again).unwrap()).unwrap();
        }
        assert!(again == opened, "saved and opened twice, nothing is doubled nor lost");
    }
    let mut oldest = older((true, "x"), (true, "x"));
    oldest.as_object_mut().unwrap().retain(|k, _| k != "ndi_out" && k != "omt_out");
    let opened: Project = serde_json::from_value(oldest).unwrap();
    assert_eq!(opened.net_outs, NetOuts::default(), "from before there were any: one of each, off");
}

/// What an earlier LiveCraft reads of a newer project: the first output of
/// each kind that sends the program with Master, all it could make.
#[test]
fn an_older_version_finds_the_outputs_it_can_make() {
    let mut p = Project::blank();
    p.net_outs.0 = vec![
        out(Net::Ndi, "Caméra", Route::Input(1), NetSound::Input),
        out(Net::Ndi, "Bus A", Route::Output, NetSound::Bus(1)),
        NetOutCfg { enabled: true, ..plain(Net::Ndi, "Salle") },
        out(Net::Omt, "Aperçu", Route::Preview, NetSound::Master),
    ];
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["ndi_out"], serde_json::json!({ "enabled": true, "name": "Salle" }));
    assert_eq!(v["omt_out"], serde_json::json!({ "enabled": false, "name": "LiveCraft" }));
    let reopened = |p: &Project| -> NetOuts {
        serde_json::from_value::<Project>(serde_json::to_value(p).unwrap()).unwrap().net_outs
    };
    assert_eq!(reopened(&p), p.net_outs, "the list alone counts here");
    p.net_outs.clear();
    assert!(reopened(&p).is_empty(), "an emptied list stays empty");
    p.net_outs.0 = vec![plain(Net::Ndi, "x"); NET_OUTS + 3];
    assert_eq!(reopened(&p).len(), NET_OUTS);
    let partial: NetOutCfg = serde_json::from_str(r#"{"net":"Omt","name":"y"}"#).unwrap();
    assert_eq!(partial, plain(Net::Omt, "y"));
}

/// A start waits for a sender of its own name to be gone, and for no other.
#[test]
fn a_start_waits_only_for_the_names_it_takes() {
    struct Slow(std::sync::mpsc::Receiver<()>);
    impl Drop for Slow {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }
    static HELD: Teardowns = Teardowns::new();
    let (first, wait_first) = std::sync::mpsc::channel();
    let (second, wait_second) = std::sync::mpsc::channel();
    HELD.take(Net::Ndi, "a".into(), Slow(wait_first));
    HELD.take(Net::Ndi, "b".into(), Slow(wait_second));
    let waited = |wanted: &[(Net, &str)], limit| {
        let started = Instant::now();
        HELD.wait_for(wanted, limit);
        started.elapsed()
    };
    let (long, short) = (Duration::from_secs(20), Duration::from_millis(100));
    assert!(waited(&[(Net::Ndi, "c"), (Net::Omt, "a")], long) < long / 2, "neither is held");
    assert!(waited(&[(Net::Ndi, "c"), (Net::Ndi, "A")], short) >= short, "one is still held");
    first.send(()).unwrap();
    assert!(waited(&[(Net::Ndi, "a")], long) < long / 2, "gone, whatever the other does");
    assert!(waited(&[(Net::Ndi, "b")], short) >= short);
    second.send(()).unwrap();
    assert!(waited(&[(Net::Ndi, "b")], long) < long / 2);
}

#[test]
fn the_xml_state_lists_the_outputs() {
    let camera = out(Net::Omt, "b & c", Route::Input(2), NetSound::Bus(2));
    let engine = engine_with(vec![plain(Net::Ndi, "a"), camera]);
    Fake::default().start(&engine, Some("2")).unwrap();
    let xml = engine.xml_state();
    for part in [
        r#"<netOutput ndi="False" omt="True">True</netOutput><netOutputs><netOut number="1" type="NDI" name="a""#,
        r#" enabled="False" route="Output" input="0" sound="Master" connections="0">False</netOut>"#,
        r#"<netOut number="2" type="OMT" name="b &amp; c" enabled="True" route="Input" input="2" sound="B" "#,
    ] {
        assert!(xml.contains(part), "{part} in {xml}");
    }
    engine.shutdown();
}

/// Through the real runtime and by the functions alone, in a project where
/// nothing is ticked.
#[test]
fn the_network_output_starts_and_stops_through_the_api() {
    let mut project = Project::blank();
    project.net_outs[0].name = format!("LiveCraft api test {}", std::process::id());
    let engine = Engine::start(project);
    // Nothing ticked and nothing named: it says what to do.
    assert!(engine.call("StartNetOutput", &Args::new()).is_err());
    let off = r#"<netOutput ndi="False" omt="False">False</netOutput>"#;
    assert!(engine.xml_state().contains(off));
    if Net::Ndi.available().is_err() {
        eprintln!("skipped the start: no NDI runtime on this computer");
        engine.shutdown();
        return;
    }
    engine.call("StartNetOutput", &Args::new().value("NDI")).unwrap();
    assert_eq!(ticked(&engine), [true, false], "ticked by the function, OMT left as it was");
    assert!(engine.is_net());
    assert!(engine.xml_state().contains(r#"<netOutput ndi="True" omt="False">True</netOutput>"#));
    engine.call("StopNetOutput", &Args::new()).unwrap();
    assert!(!engine.is_net());
    assert!(engine.xml_state().contains(off));
    // The toggle starts what is now ticked, then stops it.
    engine.call("StartStopNetOutput", &Args::new()).unwrap();
    assert!(engine.is_net());
    engine.call("StartStopNetOutput", &Args::new()).unwrap();
    assert!(!engine.is_net());
    engine.shutdown();
}
