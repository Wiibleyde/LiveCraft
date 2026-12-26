//! The instant replay's named functions and its part of the XML state, for
//! control surfaces, triggers and scripts.

use crate::engine::Engine;
use crate::functions::{Args, Function, default_record_dir, resolve};
use crate::replay::{MAX_CAMERAS, MIN_SPEED, Pick, ReplayState};
use crate::replay_export::Which;
use crate::sources::Transport;
use std::fmt::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Moments are numbered from the bottom of the list, as in the published
/// reference: 0 is the latest.
fn from_bottom(len: usize, n: usize) -> Option<usize> {
    len.checked_sub(1)?.checked_sub(n)
}

/// Where the cameras record, away from the operator's own files.
pub fn recording_dir() -> PathBuf {
    std::env::temp_dir().join("LiveCraft-ralenti")
}

/// Where recordings go, or a folder in it. Other machines may call functions,
/// so a value never leads out of there.
fn export_dir(value: Option<&str>) -> Result<PathBuf, String> {
    let folder = value.unwrap_or_default().trim();
    let inside = Path::new(folder).components().all(|c| matches!(c, Component::Normal(_)));
    if !inside || folder.contains(':') {
        return Err(t!("replay.export_folder", value = folder));
    }
    Ok(PathBuf::from(default_record_dir()).join(folder))
}

fn number(a: &Args) -> Result<f32, String> {
    let n = a.number()?;
    if n.is_finite() {
        return Ok(n);
    }
    Err(t!("functions.unreadable_value", value = a.value.as_deref().unwrap_or_default()))
}

/// A count or a rank: a whole number, never negative.
fn rank(a: &Args) -> Result<usize, String> {
    let v = a.value.as_deref().ok_or(t!("functions.missing_value"))?;
    v.trim().parse().map_err(|_| t!("functions.unreadable_value", value = v))
}

/// The replay in the XML state. Times are in milliseconds, as an input's.
pub(crate) fn xml(r: &ReplayState, esc: impl Fn(&str) -> String) -> String {
    let flag = |b: bool| if b { "True" } else { "False" };
    let ms = |s: f64| (s.max(0.0) * 1000.0).round() as u64;
    let speed = |v: f32| (v as f64 * 1000.0).round() / 1000.0;
    let mut x = String::new();
    let _ = write!(
        x,
        "<replay recording=\"{}\" cameras=\"{}\" markedIn=\"{}\" speed=\"{}\" quad=\"{}\">",
        flag(r.started.is_some()),
        r.cams.len(),
        flag(r.mark_in.is_some()),
        speed(r.speed),
        flag(r.quad),
    );
    for (n, e) in r.events.iter().enumerate() {
        let _ = write!(
            x,
            "<event index=\"{}\" selected=\"{}\" start=\"{}\" length=\"{}\" camera=\"{}\" speed=\"{}\" \
             tags=\"{}\">{}</event>",
            r.events.len() - 1 - n,
            flag(r.selected == Some(n)),
            ms(e.start_s),
            ms(e.end_s - e.start_s),
            e.camera + 1,
            speed(e.speed),
            esc(&e.tags.join(", ")),
            esc(&e.text),
        );
    }
    x.push_str("</replay>");
    x
}

impl Engine {
    pub(crate) fn replay_function(self: &Arc<Self>, function: Function, a: &Args) -> Result<(), String> {
        use Function as F;
        match function {
            F::ReplayStartRecording => self.replay_record(a)?,
            F::ReplayStopRecording => self.replay_stop(),
            F::ReplayStartStopRecording => {
                if self.is_replay() {
                    self.replay_stop();
                } else {
                    self.replay_record(a)?;
                }
            }
            F::ReplayMarkIn => self.replay_mark_in()?,
            F::ReplayMarkOut => self.replay_mark_out()?,
            F::ReplayMarkCancel => self.replay.lock().unwrap().mark_in = None,
            F::ReplayMarkInOut => {
                let seconds = number(a)?;
                if seconds <= 0.0 {
                    return Err(t!("functions.unreadable_value", value = seconds));
                }
                self.replay_mark_last(seconds as f64)?;
            }
            F::ReplayPlayEvent => {
                let n = rank(a)?;
                self.replay_play_found(|r| from_bottom(r.events.len(), n))?;
            }
            F::ReplayPlayLastEvent => self.replay_play_found(|r| from_bottom(r.events.len(), 0))?,
            F::ReplayPlaySelectedEvent => self.replay_play_found(|r| r.selected)?,
            // With no clip under way, there is only the selected moment to play.
            F::ReplayPlay | F::ReplayPlayPause => match self.replay_rt().filter(|rt| rt.replay_loaded()) {
                Some(rt) if function == F::ReplayPlay => rt.control(Transport::Play),
                Some(rt) => rt.control(Transport::Toggle),
                None => self.replay_play_found(|r| r.selected)?,
            },
            F::ReplayPause => {
                if let Some(rt) = self.replay_rt() {
                    rt.control(Transport::Pause);
                }
            }
            F::ReplayStopEvents => {
                if let Some(rt) = self.replay_rt() {
                    rt.stop_replay();
                }
            }
            F::ReplaySetSpeed => self.replay_set_speed(number(a)?),
            F::ReplayChangeSpeed => {
                let by = number(a)?;
                let now = self.replay.lock().unwrap().speed;
                self.replay_set_speed(now + by);
            }
            F::ReplayUpdateSelectedSpeedFromValue => {
                let speed = number(a)?.clamp(MIN_SPEED, 1.0);
                let mut r = self.replay.lock().unwrap();
                let n = r.selected.ok_or(t!("replay.no_event"))?;
                r.events.get_mut(n).ok_or(t!("replay.no_event"))?.speed = speed;
            }
            F::ReplaySelectFirstEvent
            | F::ReplaySelectLastEvent
            | F::ReplaySelectNextEvent
            | F::ReplaySelectPreviousEvent => {
                let to = match function {
                    F::ReplaySelectFirstEvent => Pick::First,
                    F::ReplaySelectNextEvent => Pick::Next,
                    F::ReplaySelectPreviousEvent => Pick::Previous,
                    _ => Pick::Last,
                };
                if !self.replay.lock().unwrap().pick(to) {
                    return Err(t!("replay.no_event").into());
                }
            }
            F::ReplaySelectedEventSingleCameraOn | F::ReplayLastEventSingleCameraOn => {
                let camera = rank(a)?;
                let mut r = self.replay.lock().unwrap();
                let last = from_bottom(r.events.len(), 0);
                let n = if function == F::ReplayLastEventSingleCameraOn { last } else { r.selected };
                let n = n.filter(|n| *n < r.events.len()).ok_or(t!("replay.no_event"))?;
                if !(1..=r.files_of(&r.events[n]).len()).contains(&camera) {
                    return Err(t!("functions.camera_not_found", name = camera));
                }
                r.events[n].camera = camera - 1;
            }
            F::ReplayQuadModeOn => self.replay.lock().unwrap().quad = true,
            F::ReplayQuadModeOff => self.replay.lock().unwrap().quad = false,
            F::ReplayToggleQuadMode => {
                let mut r = self.replay.lock().unwrap();
                r.quad = !r.quad;
            }
            F::ReplayExportSelectedEvents => self.replay_export_to(Which::Selected, a)?,
            F::ReplayExportLastEvent => self.replay_export_to(Which::Last, a)?,
            F::ReplayExportAllEvents => self.replay_export_to(Which::All, a)?,
            other => return Err(t!("functions.unknown_function", name = other)),
        }
        Ok(())
    }

    /// Records the inputs given in Value, by number, name or key and separated
    /// by commas, or those chosen in the window.
    fn replay_record(&self, a: &Args) -> Result<(), String> {
        let ids = match a.value.as_deref().map(str::trim) {
            None | Some("") => self.replay.lock().unwrap().chosen.clone(),
            Some(list) => {
                let s = self.state.lock().unwrap();
                let find = |v: &str| {
                    resolve(&s, Some(v)).ok_or_else(|| t!("functions.camera_not_found", name = v.trim()))
                };
                list.split(',').map(find).collect::<Result<Vec<u64>, String>>()?
            }
        };
        if ids.len() > MAX_CAMERAS {
            return Err(t!("replay.too_many", max = MAX_CAMERAS));
        }
        self.replay_start(&ids, recording_dir()).map(|_| ())
    }

    fn replay_play_found(&self, find: impl Fn(&ReplayState) -> Option<usize>) -> Result<(), String> {
        let n = find(&self.replay.lock().unwrap()).ok_or(t!("replay.no_event"))?;
        self.replay_input().ok_or(t!("replay.no_input"))?;
        self.replay_play(n).map(|_| ()).ok_or_else(|| t!("replay.no_event").to_string())
    }

    fn replay_export_to(self: &Arc<Self>, which: Which, a: &Args) -> Result<(), String> {
        self.replay_export(which, export_dir(a.value.as_deref())?).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Input, Kind, Project};
    use crate::replay::Event;
    use std::time::{Duration, Instant};

    fn desk() -> Arc<Engine> {
        let mut p = Project::blank();
        (p.out_w, p.out_h) = (320, 180);
        p.inputs = vec![
            Input::new(1, "Caméra", Kind::Bars),
            Input::new(2, "But", Kind::Bars),
            Input::new(3, "Ralenti", Kind::Replay),
        ];
        Engine::start(p)
    }

    fn event(text: &str, start_s: f64) -> Event {
        Event {
            start_s,
            end_s: start_s + 2.5,
            text: text.into(),
            speed: 0.5,
            files: vec!["absent-1.ts".into(), "absent-2.ts".into()],
            ..Event::default()
        }
    }

    fn until(what: &str, ok: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ok() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn moments_are_selected_and_set_by_function() {
        let engine = desk();
        let call = |name: &str, value: &str| engine.call(name, &Args::new().value(value));
        for name in [
            "ReplaySelectLastEvent",
            "ReplaySelectedEventSingleCameraOn",
            "ReplayPlayLastEvent",
            "ReplayPlay",
            "ReplayExportAllEvents",
            "ReplayMarkIn",
            "ReplayMarkOut",
            "ReplayMarkInOut",
        ] {
            assert!(call(name, "1").is_err(), "{name}: no session and no moment");
        }
        {
            let mut r = engine.replay.lock().unwrap();
            r.events = vec![event("Un", 0.0), event("Deux", 5.0), event("Trois", 9.0)];
        }
        let selected = || engine.replay.lock().unwrap().selected;
        call("replayselectlastevent", "").unwrap();
        assert_eq!(selected(), Some(2));
        call("ReplaySelectPreviousEvent", "").unwrap();
        assert_eq!(selected(), Some(1));
        call("ReplaySelectFirstEvent", "").unwrap();
        call("ReplaySelectNextEvent", "").unwrap();
        assert_eq!(selected(), Some(1));

        call("ReplaySelectedEventSingleCameraOn", "2").unwrap();
        call("ReplayUpdateSelectedSpeedFromValue", "0.25").unwrap();
        for wrong in ["3", "0", "-1", "x", ""] {
            assert!(call("ReplayLastEventSingleCameraOn", wrong).is_err(), "angle {wrong:?} of two");
        }
        {
            let r = engine.replay.lock().unwrap();
            assert_eq!((r.events[1].camera, r.events[1].speed), (1, 0.25));
            assert_eq!((r.events[2].camera, r.events[2].speed), (0, 0.5), "the others stay");
        }

        call("ReplaySetSpeed", "0.4").unwrap();
        call("ReplayChangeSpeed", "0.2").unwrap();
        let speed = || engine.replay.lock().unwrap().speed;
        assert!((speed() - 0.6).abs() < 1e-6, "{}", speed());
        call("ReplayChangeSpeed", "-5").unwrap();
        assert_eq!(speed(), MIN_SPEED);
        assert!(call("ReplaySetSpeed", "NaN").is_err());

        call("ReplayQuadModeOn", "").unwrap();
        assert!(engine.replay.lock().unwrap().quad);
        call("ReplayToggleQuadMode", "").unwrap();
        assert!(!engine.replay.lock().unwrap().quad);
        assert!(call("ReplayPlayEvent", "3").is_err(), "there is no fourth moment");
        engine.shutdown();
    }

    #[test]
    fn the_state_lists_the_moments_from_the_bottom() {
        let engine = desk();
        {
            let mut r = engine.replay.lock().unwrap();
            r.speed = 0.35;
            r.events = vec![event("Un & demi", 1.5), event("Deux", 5.0)];
            r.events[0].tags = vec!["A".into(), "B".into()];
            r.events[0].camera = 1;
            r.selected = Some(0);
        }
        let x = engine.xml_state();
        let expected = "<replay recording=\"False\" cameras=\"0\" markedIn=\"False\" speed=\"0.35\" \
                        quad=\"False\"><event index=\"1\" selected=\"True\" start=\"1500\" length=\"2500\" \
                        camera=\"2\" speed=\"0.5\" tags=\"A, B\">Un &amp; demi</event><event index=\"0\" ";
        assert!(x.contains(expected), "{x}");
        engine.shutdown();
    }

    #[test]
    fn a_named_folder_goes_under_the_usual_one() {
        let usual = PathBuf::from(default_record_dir());
        assert_eq!(export_dir(None).unwrap(), usual);
        assert_eq!(export_dir(Some(" Match 3 ")).unwrap(), usual.join("Match 3"));
        assert_eq!(export_dir(Some("Match 3/But")).unwrap(), usual.join("Match 3/But"));
        for out in ["..", "a/../../b", "/tmp", "C:/x", "C:x", "//pc/share/x", "a:b"] {
            assert!(export_dir(Some(out)).is_err(), "{out}");
        }
    }

    /// Another project gives the Replay input's number to another input.
    #[test]
    fn another_project_keeps_the_replay_off_its_inputs() {
        let engine = desk();
        {
            let mut r = engine.replay.lock().unwrap();
            r.events = vec![event("Un", 0.0)];
            r.selected = Some(0);
            r.chosen = vec![1];
        }
        let mut p = Project::blank();
        p.inputs = vec![Input::new(3, "Mire", Kind::Bars)];
        engine.load_project(p);
        let rt = engine.rt(3).unwrap();
        let before = rt.is_playing();
        for name in ["ReplayPause", "ReplayStopEvents"] {
            engine.call(name, &Args::new()).unwrap();
        }
        assert!(engine.call("ReplayPlay", &Args::new()).is_err(), "there is no Replay input");
        assert_eq!((rt.is_playing(), rt.replay_loaded()), (before, false));
        assert!(engine.replay.lock().unwrap().chosen.is_empty());
        engine.shutdown();
    }

    /// A whole session by function, on real recordings.
    #[test]
    fn a_session_is_recorded_marked_and_played_by_function() {
        if crate::ffmpeg::command().arg("-version").output().is_err() {
            eprintln!("ignoré : pas de ffmpeg");
            return;
        }
        let engine = desk();
        let call = |name: &str, value: &str| engine.call(name, &Args::new().value(value));
        assert!(call("ReplayStartRecording", "").is_err(), "no camera chosen");
        assert!(call("ReplayStartRecording", "1,Personne").is_err());
        call("ReplayStartRecording", "1,But").unwrap();
        let files: Vec<String> = engine.replay.lock().unwrap().cams.iter().map(|c| c.path.clone()).collect();
        assert_eq!(files.len(), 2);
        assert!(call("ReplayMarkOut", "").is_err(), "no mark in");
        until("the cameras record", || engine.replay.lock().unwrap().recorded_s() > 0.5);
        call("ReplayMarkIn", "").unwrap();
        call("ReplayMarkCancel", "").unwrap();
        assert!(call("ReplayMarkOut", "").is_err(), "the mark was cancelled");
        call("ReplayMarkIn", "").unwrap();
        std::thread::sleep(Duration::from_secs(1));
        call("ReplayMarkOut", "").unwrap();
        std::thread::sleep(Duration::from_secs(1));
        call("ReplayMarkInOut", "1").unwrap();
        assert_eq!(engine.replay.lock().unwrap().events.len(), 2);

        let rt = engine.rt(3).unwrap();
        // Slow enough to be stopped long before its end.
        call("ReplaySelectFirstEvent", "").unwrap();
        call("ReplayUpdateSelectedSpeedFromValue", "0.05").unwrap();
        // A pause right after the press is not lost.
        call("ReplayPlayEvent", "1").unwrap();
        call("ReplayPause", "").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(!rt.is_playing() && rt.replay_loaded());
        let ends = rt.completions();
        call("ReplayPlayEvent", "1").unwrap();
        until("the moment plays", || rt.pos_ms() > 0 && rt.is_playing());
        call("ReplayPlayPause", "").unwrap();
        assert!(!rt.is_playing() && rt.replay_loaded(), "paused, not over");
        call("ReplayPlay", "").unwrap();
        assert!(rt.is_playing());
        call("ReplayStopEvents", "").unwrap();
        until("the moment stops", || !rt.replay_loaded());
        assert_eq!(rt.completions(), ends, "replaced or stopped, a clip did not reach its end");

        call("ReplayPlay", "").unwrap();
        until("the selected moment plays again", || rt.pos_ms() > 0 && rt.is_playing());
        call("ReplaySetSpeed", "1").unwrap();
        // One second at 0.05 would take twenty.
        let sped_up = Instant::now();
        until("the clip ends", || rt.completions() > ends);
        assert!(sped_up.elapsed() < Duration::from_secs(12), "the playing clip took the new speed");

        call("ReplayStartStopRecording", "").unwrap();
        assert!(!engine.is_replay());
        assert_eq!(engine.replay_input(), Some(3), "no second Replay input");
        engine.shutdown();
        files.iter().for_each(|f| {
            let _ = std::fs::remove_file(f);
        });
    }
}
