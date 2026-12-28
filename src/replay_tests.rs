//! The replay on real recordings, played through its input: pictures that carry
//! their number, and a whole session of sixteen cameras.

use crate::engine::Engine;
use crate::functions::Args;
use crate::model::{Input, Kind, Project};
use crate::replay::{Event, FrameLog, MAX_CAMERAS, ReplayState};
use crate::replay_export::Which;
use crate::replay_export::tests::{greys, level, record};
use crate::sources::{self, InputRt};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const FPS: u32 = 30;

/// A limit for a failure on a busy machine, not an expected time.
const LIMIT: Duration = Duration::from_secs(60);

fn until(what: &str, ok: impl Fn() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !ok() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("livecraft-replay-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The number, up to 49, of the numbered picture shown now.
fn number_shown(rt: &InputRt) -> Option<u64> {
    let f = rt.latest()?;
    let grey = f.data[(f.h / 2 * f.w + f.w / 2) * 4] as f64;
    // Pictures are in limited range, 16 to 235, and shown in full range.
    let luma = grey * 219.0 / 255.0 + 16.0;
    (0..50).find(|n| (luma - level(*n) as f64).abs() < 1.6)
}

/// Plays a moment to its end and gives the numbers it showed.
fn watch(rt: &InputRt, r: &ReplayState) -> Vec<u64> {
    let (ends, from) = (rt.completions(), rt.seq());
    rt.play_replay(r.clip_of(0).unwrap());
    let mut seen = Vec::new();
    let deadline = Instant::now() + LIMIT;
    while rt.completions() == ends {
        assert!(Instant::now() < deadline, "the moment does not end");
        if rt.seq() > from
            && let Some(n) = number_shown(rt)
            && seen.last() != Some(&n)
        {
            seen.push(n);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    seen
}

/// An angle moved by N pictures shows, and exports, the pictures N further.
#[test]
fn an_offset_moves_the_picture_shown_by_exactly_as_many() {
    let dir = scratch("offset");
    let path = dir.join("cam2.ts");
    if !record(&path) {
        eprintln!("ignoré : pas de ffmpeg");
        return;
    }
    let file = path.to_string_lossy().into_owned();
    let (beat, t0) = (Duration::from_secs_f64(1.0 / FPS as f64), Instant::now());
    let mut log = FrameLog::new(FPS);
    (0..180).for_each(|n| log.push(t0 + beat * n));

    let engine = Engine::start(Project::blank());
    let rt = sources::start(&Input::new(1, "Ralenti", Kind::Replay), 64, 36, FPS, false);
    until("the player is ready", || rt.seq() > 0);
    let half = 0.5 / FPS as f64;
    let (first, last) = (70u64, 78u64);
    let secs = |n: u64| n as f64 / FPS as f64 + half;
    {
        let mut r = engine.replay.lock().unwrap();
        r.note_recording(&file, log);
        r.events.push(Event {
            start_s: secs(first),
            end_s: secs(last),
            // Slow enough that a busy machine misses none of the pictures.
            speed: 0.2,
            files: vec![file],
            inputs: vec![2],
            ..Event::default()
        });
    }
    for by in [0i64, 7, -7, 1] {
        let mut r = engine.replay.lock().unwrap();
        r.set_offset(2, by as i32);
        let expected: Vec<u64> = (first..=last).map(|n| n.strict_add_signed(by) % 50).collect();
        assert_eq!(watch(&rt, &r), expected, "played {by} pictures away");
        drop(r);
        let out = dir.join(format!("sortie{by}"));
        let files = engine.replay_export(Which::All, out).unwrap().recv().unwrap();
        let written = greys(&files[0]);
        assert_eq!(written.len(), expected.len());
        for (grey, n) in written.iter().zip(&expected) {
            assert!(grey.abs_diff(level(*n)) <= 1, "exported {by} pictures away: {written:?}");
        }
    }
    rt.shutdown();
    engine.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sixteen inputs recorded at once, each played alone by its number, then the
/// four chosen together.
#[test]
fn a_session_of_sixteen_cameras_plays_each_of_them() {
    if crate::ffmpeg::located().is_none() {
        eprintln!("ignoré : pas de ffmpeg");
        return;
    }
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (160, 90);
    let color = |id: u64| [(id * 14) as u8, 255 - (id * 14) as u8, 60];
    p.inputs =
        (1..=17).map(|id| Input::new(id, format!("Cam {id}"), Kind::Solid { color: color(id) })).collect();
    p.inputs.push(Input::new(18, "Ralenti", Kind::Replay));
    p.replay.offsets.insert(16, 2);
    let engine = Engine::start(p);
    let call = |name: &str, value: &str| engine.call(name, &Args::new().value(value));
    let list = |n: u64| (1..=n).map(|id| id.to_string()).collect::<Vec<_>>().join(",");
    assert!(call("ReplayStartRecording", &list(17)).is_err(), "one too many");
    call("ReplayStartRecording", &list(16)).unwrap();
    let files: Vec<String> = engine.replay.lock().unwrap().cams.iter().map(|c| c.path.clone()).collect();
    assert_eq!(files.len(), MAX_CAMERAS);
    until("every camera records", || {
        let r = engine.replay.lock().unwrap();
        r.cams.iter().all(|c| c.encoder.video_written.load(Ordering::Relaxed) > 45)
    });
    call("ReplayMarkInOut", "1").unwrap();
    assert_eq!(engine.replay.lock().unwrap().health(Instant::now()).running, MAX_CAMERAS);
    call("ReplayStopRecording", "").unwrap();
    call("ReplaySelectLastEvent", "").unwrap();
    call("ReplayUpdateSelectedSpeedFromValue", "0.5").unwrap();

    let rt = engine.rt(18).unwrap();
    let shows = |x: usize, y: usize, id: u64| {
        rt.latest().is_some_and(|f| {
            let at = (y * f.w + x) * 4;
            f.data[at..at + 3].iter().zip(color(id)).all(|(a, b)| a.abs_diff(b) < 8)
        })
    };
    // Sixteen files being closed at once can take a moment to hold the last
    // second: a moment played too soon is played again.
    let play_until = |what: &str, shown: &dyn Fn() -> bool| {
        until(what, || {
            call("ReplayPlaySelectedEvent", "").unwrap();
            let asked = Instant::now();
            while !shown() && asked.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            shown()
        });
    };
    for camera in 1..=16u64 {
        call("ReplaySelectedEventSingleCameraOn", &camera.to_string()).unwrap();
        play_until(&format!("angle {camera} is shown"), &|| shows(80, 45, camera));
    }
    assert!(call("ReplaySelectedEventSingleCameraOn", "17").is_err());

    call("ReplayQuadModeOn", "").unwrap();
    {
        let mut r = engine.replay.lock().unwrap();
        let inputs = r.events[0].inputs.clone();
        r.show_together(&inputs, 1, 15);
    }
    play_until("the four chosen angles", &|| {
        shows(40, 22, 1) && shows(120, 22, 16) && shows(40, 67, 3) && shows(120, 67, 4)
    });
    let saved = engine.project_to_save().replay;
    assert_eq!((saved.offsets.get(&16), saved.together.as_slice()), (Some(&2), &[1, 16, 3, 4][..]));
    engine.shutdown();
    files.iter().for_each(|f| {
        let _ = std::fs::remove_file(f);
    });
}
