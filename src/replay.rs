//! Instant replay: each chosen input records to its own growing file while the
//! show runs; marked moments play back from those files at any speed, on one
//! camera or four at a time.
//!
//! Cameras reach the desk with different delays. Each may be given an offset
//! in pictures, kept by input, which moves every moment on that angle.
//!
//! Marks are moments of the show, not positions in a file: a file loses
//! pictures when its encoder falls behind or the mixer runs late, and from then
//! on lags the clock. Each file's [`FrameLog`] says when its pictures were
//! taken, which turns a moment back into the right picture on every camera.

use crate::engine::Engine;
use crate::model::{AudioPick, Input, Kind};
use crate::output::{Encoder, Spec, Target};
use crate::sources::{InputRt, ReplayClip, ReplayPlay};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MAX_CAMERAS: usize = 16;
/// The most angles shown at once.
pub const TOGETHER: usize = 4;
/// The most an angle is moved either way, in pictures.
pub const MAX_OFFSET: i32 = 150;
pub const MIN_SPEED: f32 = 0.05;

pub struct Camera {
    pub input: u64,
    pub name: String,
    pub path: String,
    pub encoder: Encoder,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Event {
    /// Seconds of the session, counted from the first picture of its first
    /// camera, which is also where that camera's file begins.
    pub start_s: f64,
    pub end_s: f64,
    pub camera: usize,
    pub text: String,
    pub tags: Vec<String>,
    pub speed: f32,
    /// The recordings it was marked on: a later session records to new files,
    /// and this moment must keep pointing at the old ones.
    pub files: Vec<String>,
    /// The input each of `files` recorded.
    pub inputs: Vec<u64>,
    /// The tags as typed, so a comma can be typed before the next tag.
    #[serde(skip)]
    pub tag_text: Option<String>,
}

/// What a project keeps of the replay.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct SavedReplay {
    /// How many pictures later each input shows a moment, below 0 for earlier.
    pub offsets: BTreeMap<u64, i32>,
    /// The inputs shown together, in their places.
    pub together: Vec<u64>,
}

impl SavedReplay {
    /// The highest input number it holds, so that a new input never takes the
    /// settings of one closed before.
    pub fn highest_input(&self) -> u64 {
        self.offsets.keys().chain(&self.together).copied().max().unwrap_or(0)
    }
}

/// When each picture of a recording was taken. Pictures normally follow at
/// the frame rate, so only breaks in that beat are kept: a steady hour is one
/// entry, and each lost or late picture adds one. The copies the mixer makes
/// to fill a late tick share its instant and are counted on one entry.
#[derive(Clone, Debug)]
pub struct FrameLog {
    period: Duration,
    count: u64,
    breaks: Vec<Break>,
}

/// `same` pictures from pictures `first`, all taken at `at`, then one per period.
#[derive(Clone, Copy, Debug)]
struct Break {
    first: u64,
    at: Instant,
    same: u64,
}

impl Break {
    /// The last picture taken at `at`: the beat goes on from it.
    fn anchor(&self) -> u64 {
        self.first + self.same - 1
    }
}

fn apart(a: Instant, b: Instant) -> Duration {
    a.max(b) - a.min(b)
}

impl FrameLog {
    pub fn new(fps: u32) -> Self {
        // Rounded as the mixer rounds its beat, so a steady hour stays on it.
        Self { period: Duration::from_secs_f64(1.0 / fps.max(1) as f64), count: 0, breaks: Vec::new() }
    }

    /// Notes the next picture written to the file.
    pub fn push(&mut self, taken: Instant) {
        let n = self.count;
        self.count += 1;
        if let Some(last) = self.breaks.last_mut()
            && last.anchor() == n - 1
            && last.at == taken
        {
            last.same += 1;
            return;
        }
        // An eighth of a period absorbs the scheduler's jitter. More would let
        // a small phase shift after a late tick stay unnoticed, and every later
        // picture would be taken to be that much off.
        if self.taken(n).is_none_or(|beat| apart(beat, taken) > self.period / 8) {
            self.breaks.push(Break { first: n, at: taken, same: 1 });
        }
    }

    /// Where the file begins on the show's clock.
    pub fn first(&self) -> Option<Instant> {
        self.breaks.first().map(|b| b.at)
    }

    /// When picture `n` was taken. Pictures still on their way to the file are
    /// expected on the beat.
    pub fn taken(&self, n: u64) -> Option<Instant> {
        let k = self.breaks.partition_point(|b| b.first <= n).checked_sub(1)?;
        let b = self.breaks[k];
        Some(b.at + self.period * n.saturating_sub(b.anchor()) as u32)
    }

    /// The picture on screen at `at`: the last one taken by then.
    pub fn picture_at(&self, at: Instant) -> u64 {
        let k = self.breaks.partition_point(|b| b.at <= at);
        let Some(b) = k.checked_sub(1).and_then(|k| self.breaks.get(k)) else { return 0 };
        let beats = (at - b.at).as_nanos() / self.period.as_nanos().max(1);
        let n = b.anchor() + beats as u64;
        // A run of pictures ends where the next break begins.
        self.breaks.get(k).map_or(n, |next| n.min(next.first - 1))
    }

    /// `at`, `offset` pictures later, or earlier when it is below 0.
    fn moved(&self, at: Instant, offset: i32) -> Instant {
        let by = self.period * offset.unsigned_abs();
        if offset < 0 { at.checked_sub(by).unwrap_or(at) } else { at + by }
    }

    /// The first and last pictures of a moment moved by `offset`, kept inside
    /// the file. While it is `growing`, later pictures are on their way.
    fn pictures(&self, from: Instant, to: Instant, offset: i32, growing: bool) -> (u64, u64) {
        let end = if growing { u64::MAX } else { self.count.saturating_sub(1) };
        let at = |at| self.picture_at(self.moved(at, offset)).min(end);
        let first = at(from);
        (first, at(to).max(first))
    }

    /// Where picture `n` is in the file, in seconds from its first picture.
    fn position_s(&self, n: u64) -> f64 {
        n as f64 * self.period.as_secs_f64()
    }
}

/// Whether an encoder still holds this log to write in it.
fn growing(log: &Arc<Mutex<FrameLog>>) -> bool {
    Arc::strong_count(log) > 1
}

fn duration(s: f64) -> Duration {
    Duration::try_from_secs_f64(s.max(0.0)).unwrap_or_default()
}

pub struct ReplayState {
    pub cams: Vec<Camera>,
    pub started: Option<Instant>,
    /// When the session now opening its cameras was asked for.
    starting: Option<Instant>,
    pub events: Vec<Event>,
    pub mark_in: Option<Instant>,
    pub selected: Option<usize>,
    pub speed: f32,
    pub quad: bool,
    /// See [`SavedReplay`].
    offsets: BTreeMap<u64, i32>,
    together: Vec<u64>,
    pub folder: Option<PathBuf>,
    /// The inputs the next session records, chosen in the window.
    pub chosen: Vec<u64>,
    /// The show's frame rate while recording, 0 before any session.
    fps: u32,
    /// Pictures missing when last looked at, and when more last were.
    missing: (u64, Option<Instant>),
    /// Picture logs by file, kept after a session ends for the events on it.
    logs: HashMap<String, Arc<Mutex<FrameLog>>>,
}

impl Default for ReplayState {
    fn default() -> Self {
        Self {
            cams: Vec::new(),
            started: None,
            starting: None,
            events: Vec::new(),
            mark_in: None,
            selected: None,
            speed: 0.5,
            quad: false,
            offsets: BTreeMap::new(),
            together: Vec::new(),
            folder: None,
            chosen: Vec::new(),
            fps: 0,
            missing: (0, None),
            logs: HashMap::new(),
        }
    }
}

/// How a session's encoders are doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    pub running: usize,
    pub started: usize,
    /// The cameras whose recording misses pictures, and how many.
    pub missing: Vec<(String, u64)>,
    /// More went missing in the last few seconds.
    pub losing: bool,
}

/// How long the loss of a picture is said to be happening now.
const LOSING_FOR: Duration = Duration::from_secs(5);

/// One angle of a moment, as pictures of its recording.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cut {
    pub file: String,
    /// The first picture, and how many follow with it.
    pub first: u64,
    pub count: u64,
    pub fps: f64,
}

/// Which way a selection moves in the list of moments, oldest first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    First,
    Last,
    Next,
    Previous,
}

#[cfg(test)]
impl ReplayState {
    /// Knows a recording as if a session had made it.
    pub(crate) fn note_recording(&mut self, file: &str, log: FrameLog) {
        self.logs.insert(file.into(), Arc::new(Mutex::new(log)));
    }
}

impl ReplayState {
    /// Takes over what a project just opened keeps of the replay.
    pub(crate) fn open(&mut self, saved: SavedReplay) {
        self.chosen.clear();
        self.offsets.clear();
        saved.offsets.into_iter().for_each(|(input, by)| self.set_offset(input, by));
        self.together = saved.together;
        // Another project gives the same numbers to other inputs: moments
        // marked before keep their files, but no longer an input's settings.
        self.events.iter_mut().for_each(|e| e.inputs.clear());
    }

    pub(crate) fn to_save(&self) -> SavedReplay {
        SavedReplay { offsets: self.offsets.clone(), together: self.together.clone() }
    }

    /// How many pictures later than the show this input's angle is read.
    pub fn offset(&self, input: u64) -> i32 {
        self.offsets.get(&input).copied().unwrap_or(0)
    }

    pub fn set_offset(&mut self, input: u64, by: i32) {
        match by.clamp(-MAX_OFFSET, MAX_OFFSET) {
            0 => self.offsets.remove(&input),
            by => self.offsets.insert(input, by),
        };
    }

    /// Takes over a new session's cameras.
    pub(crate) fn begin(&mut self, cams: Vec<Camera>) {
        for c in &cams {
            self.logs.insert(c.path.clone(), c.encoder.pictures());
        }
        self.cams = cams;
        self.started = Some(Instant::now());
        // A mark left open was taken while other files were recording.
        self.mark_in = None;
        self.missing = (0, None);
    }

    /// Looks at the encoders of the session running.
    pub fn health(&mut self, now: Instant) -> Health {
        // A picture refused by a full queue is counted at once, and written as
        // a copy of the one before like one the mixer was too late for.
        let count = |e: &Encoder| e.dropped.load(Ordering::Relaxed).max(e.repeated.load(Ordering::Relaxed));
        let missing: Vec<(String, u64)> = self
            .cams
            .iter()
            .map(|c| (c.name.clone(), count(&c.encoder)))
            .filter(|(_, missing)| *missing > 0)
            .collect();
        let losing = self.losing(missing.iter().map(|(_, n)| n).sum(), now);
        let running = self.cams.iter().filter(|c| c.encoder.failure().is_none()).count();
        Health { running, started: self.cams.len(), missing, losing }
    }

    fn losing(&mut self, missing: u64, now: Instant) -> bool {
        if missing > self.missing.0 {
            self.missing = (missing, Some(now));
        }
        self.missing.1.is_some_and(|at| now.saturating_duration_since(at) < LOSING_FOR)
    }

    /// Where a session begins: the first picture of its first camera.
    fn origin(&self, first_file: Option<&String>) -> Option<Instant> {
        self.logs.get(first_file?)?.lock().unwrap().first()
    }

    pub fn recorded_s(&self) -> f64 {
        self.origin(self.cams.first().map(|c| &c.path)).map_or(0.0, |o| o.elapsed().as_secs_f64())
    }

    /// Keeps the moment from `start` to `end` on the cameras recording now.
    pub(crate) fn mark(&mut self, start: Instant, end: Instant) {
        let files = self.cams.iter().map(|c| c.path.clone()).collect();
        let inputs = self.cams.iter().map(|c| c.input).collect();
        self.mark_on(files, inputs, start, end);
    }

    fn mark_on(&mut self, files: Vec<String>, inputs: Vec<u64>, start: Instant, end: Instant) {
        let origin = self.origin(files.first());
        let secs = |at: Instant| origin.map_or(0.0, |o| at.saturating_duration_since(o).as_secs_f64());
        let (start_s, end_s, speed) = (secs(start), secs(end), self.speed);
        self.events.push(Event { start_s, end_s, speed, files, inputs, ..Event::default() });
        self.selected = Some(self.events.len() - 1);
    }

    /// Moves the selection, stopping at either end of the list.
    pub(crate) fn pick(&mut self, to: Pick) -> bool {
        let Some(last) = self.events.len().checked_sub(1) else { return false };
        self.selected = Some(match (to, self.selected) {
            (Pick::First, _) => 0,
            (Pick::Last, _) | (_, None) => last,
            (Pick::Next, Some(n)) => (n + 1).min(last),
            (Pick::Previous, Some(n)) => n.saturating_sub(1).min(last),
        });
        true
    }

    /// The recordings an event shows, one per camera.
    pub(crate) fn files_of(&self, e: &Event) -> Vec<String> {
        if e.files.is_empty() { self.cams.iter().map(|c| c.path.clone()).collect() } else { e.files.clone() }
    }

    /// The input behind each of an event's recordings.
    pub fn inputs_of(&self, e: &Event) -> Vec<u64> {
        if e.files.is_empty() { self.cams.iter().map(|c| c.input).collect() } else { e.inputs.clone() }
    }

    /// How many angles an event has.
    pub fn angles_of(&self, e: &Event) -> usize {
        if e.files.is_empty() { self.cams.len() } else { e.files.len() }
    }

    /// Which of `count` angles, recorded from `inputs`, are shown together, in
    /// their places: those chosen that are there, then the first ones.
    pub fn shown_together(&self, inputs: &[u64], count: usize) -> Vec<usize> {
        let chosen = self.together.iter().filter_map(|id| inputs.iter().position(|i| i == id));
        let mut angles: Vec<usize> = Vec::new();
        for n in chosen.chain(0..count) {
            if angles.len() < TOGETHER && !angles.contains(&n) {
                angles.push(n);
            }
        }
        angles
    }

    /// Shows an angle in the given place when several are shown, trading
    /// places when it was in another.
    pub fn show_together(&mut self, inputs: &[u64], place: usize, angle: usize) {
        let mut angles = self.shown_together(inputs, inputs.len());
        if place >= angles.len() || angle >= inputs.len() {
            return;
        }
        match angles.iter().position(|a| *a == angle) {
            Some(other) => angles.swap(place, other),
            None => angles[place] = angle,
        }
        self.together = angles.iter().filter_map(|a| inputs.get(*a).copied()).collect();
    }

    /// Every angle of an event, for its files.
    pub(crate) fn cuts_of(&self, index: usize) -> Vec<Cut> {
        let Some(e) = self.events.get(index) else { return Vec::new() };
        let (all, inputs) = (self.files_of(e), self.inputs_of(e));
        let origin = self.origin(all.first());
        let cut = |(n, file): (usize, &String)| {
            let offset = inputs.get(n).map_or(0, |id| self.offset(*id));
            let (fps, first, last) = match (origin, self.logs.get(file)) {
                (Some(origin), Some(log)) => {
                    let growing = growing(log);
                    let log = log.lock().unwrap();
                    let (from, to) = (origin + duration(e.start_s), origin + duration(e.end_s));
                    let (first, last) = log.pictures(from, to, offset, growing);
                    (1.0 / log.period.as_secs_f64(), first, last)
                }
                // Without a log, marks are positions in the files.
                _ => {
                    let fps = if self.fps == 0 { 30 } else { self.fps } as f64;
                    let at = |s: f64| ((s * fps) as u64).saturating_add_signed(offset as i64);
                    (fps, at(e.start_s), at(e.end_s))
                }
            };
            Cut { file: file.clone(), first, count: last.max(first) - first + 1, fps }
        };
        all.iter().enumerate().map(cut).collect()
    }

    /// What playing an event shows: its camera, or several at once.
    pub(crate) fn clip_of(&self, index: usize) -> Option<ReplayPlay> {
        let e = self.events.get(index)?;
        let (all, inputs) = (self.files_of(e), self.inputs_of(e));
        let angles = if self.quad {
            self.shown_together(&inputs, all.len())
        } else {
            vec![if e.camera < all.len() { e.camera } else { 0 }]
        };
        let shown: Vec<(&String, i32)> = angles
            .iter()
            .filter_map(|n| Some((all.get(*n)?, inputs.get(*n).map_or(0, |id| self.offset(*id)))))
            .collect();
        if shown.is_empty() {
            return None;
        }
        let speed = if e.speed > 0.0 { e.speed } else { self.speed.max(0.05) };
        let origin = self.origin(all.first());
        let (from, to) = (duration(e.start_s), duration(e.end_s));
        // Every camera is timed from the picture the first one had at the
        // mark, so the angles stay together whatever each of them lost.
        let zero = origin.and_then(|origin| {
            let log = shown.iter().find_map(|(file, _)| self.logs.get(*file))?.lock().unwrap();
            log.taken(log.picture_at(origin + from))
        });
        let mut clips = Vec::new();
        for (file, offset) in shown {
            let (Some(origin), Some(log)) = (origin, self.logs.get(file)) else {
                // Without a log, marks are positions in the files, as they
                // were before logs.
                // Half a picture either side, as with a log, since the decoder
                // keeps the pictures stamped inside the bounds.
                let fps = if self.fps == 0 { 30 } else { self.fps } as f64;
                let (half, by) = (0.5 / fps, offset as f64 / fps);
                let to_s = (e.end_s + by).max(0.0) + half;
                // What an earlier angle lacks before its first picture is that
                // picture held.
                let lacking = -(e.start_s + by);
                let count = if lacking > half { (to_s * fps).ceil() as usize } else { 0 };
                let held = |n: usize| if n == 0 { 0.0 } else { n as f64 / fps + lacking };
                clips.push(ReplayClip {
                    file: file.clone(),
                    from_s: (e.start_s + by - half).max(0.0),
                    to_s,
                    times: (0..count).map(held).collect(),
                });
                continue;
            };
            let growing = growing(log);
            let log = log.lock().unwrap();
            let (first, last) = log.pictures(origin + from, origin + to, offset, growing);
            let zero = zero.unwrap_or(origin);
            // Half a picture either side: the cut falls between two pictures,
            // whatever rounding the file's clock does.
            let half = log.period.as_secs_f64() / 2.0;
            // The first picture stands from the start, also when the file
            // begins later than the moment.
            let since = |n| match log.taken(n) {
                Some(t) if n > first => log.moved(t, -offset).saturating_duration_since(zero).as_secs_f64(),
                _ => 0.0,
            };
            clips.push(ReplayClip {
                file: file.clone(),
                from_s: (log.position_s(first) - half).max(0.0),
                to_s: log.position_s(last) + half,
                times: (first..=last).map(since).collect(),
            });
        }
        let span_s = match (zero, origin) {
            (Some(zero), Some(origin)) => (origin + to).saturating_duration_since(zero).as_secs_f64(),
            _ => e.end_s - e.start_s,
        };
        Some(ReplayPlay { clips, span_s, speed })
    }
}

/// Text search over an event's note and tags.
pub fn matches(e: &Event, query: &str) -> bool {
    let q = query.to_lowercase();
    q.is_empty() || e.text.to_lowercase().contains(&q) || e.tags.iter().any(|t| t.to_lowercase().contains(&q))
}

fn finish_cameras(cams: Vec<Camera>) {
    for c in cams {
        thread::spawn(move || c.encoder.finish(Duration::from_secs(5)));
    }
}

impl Engine {
    /// Starts recording the chosen inputs, adding the Replay input if needed.
    /// Gives how many cameras record: none when a session already runs, or
    /// when this one was stopped before its cameras were open.
    pub fn replay_start(&self, ids: &[u64], folder: PathBuf) -> Result<usize, String> {
        let asked = Instant::now();
        {
            let mut r = self.replay.lock().unwrap();
            if r.started.is_some() || r.starting.is_some() {
                return Ok(0);
            }
            r.starting = Some(asked);
        }
        let opened = self.open_cameras(ids, &folder);
        let mut r = self.replay.lock().unwrap();
        let wanted = r.starting == Some(asked);
        if wanted {
            r.starting = None;
        }
        let (cams, fps) = opened?;
        if !wanted {
            finish_cameras(cams);
            return Ok(0);
        }
        let count = cams.len();
        r.begin(cams);
        r.fps = fps;
        r.folder = Some(folder);
        Ok(count)
    }

    /// Opens an encoder for each chosen input, and gives the show's frame rate.
    fn open_cameras(&self, ids: &[u64], folder: &Path) -> Result<(Vec<Camera>, u32), String> {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let (inputs, w, h, fps) = {
            let s = self.state.lock().unwrap();
            let p = &s.project;
            let picked: Vec<Input> =
                p.inputs.iter().filter(|i| ids.contains(&i.id)).take(MAX_CAMERAS).cloned().collect();
            (picked, p.out_w, p.out_h, p.fps)
        };
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        let mut cams: Vec<Camera> = Vec::new();
        for (n, input) in inputs.into_iter().enumerate() {
            let path = folder.join(format!("ralenti-{stamp}-cam{}.ts", n + 1)).to_string_lossy().into_owned();
            let opened = Encoder::start(Spec {
                label: t!("replay.encoder_label", name = &input.name),
                target: Target::Growing(path.clone()),
                codec: crate::hwenc::SOFTWARE.into(),
                w,
                h,
                fps,
                every: 1,
                kbps: 20_000,
                quality: None,
                audio_kbps: 128,
                audio: AudioPick::MASTER,
            });
            let encoder = match opened {
                Ok(e) => e,
                Err(e) => {
                    finish_cameras(cams);
                    return Err(e.into());
                }
            };
            cams.push(Camera { input: input.id, name: input.name, path, encoder });
        }
        if cams.is_empty() {
            return Err(t!("replay.choose_camera").into());
        }
        if self.replay_input().is_none() {
            self.add_input(Input::new(self.new_id(), t!("replay.input_name"), Kind::Replay));
        }
        Ok((cams, fps))
    }

    /// The input moments play on. It is looked up each time, as another
    /// project gives its number to another input.
    pub fn replay_input(&self) -> Option<u64> {
        let s = self.state.lock().unwrap();
        s.project.inputs.iter().find(|i| matches!(i.kind, Kind::Replay)).map(|i| i.id)
    }

    pub(crate) fn replay_rt(&self) -> Option<Arc<InputRt>> {
        self.rt(self.replay_input()?)
    }

    pub fn replay_stop(&self) {
        let cams = {
            let mut r = self.replay.lock().unwrap();
            r.started = None;
            r.starting = None;
            r.mark_in = None;
            std::mem::take(&mut r.cams)
        };
        finish_cameras(cams);
    }

    pub fn replay_mark_in(&self) -> Result<(), String> {
        let mut r = self.replay.lock().unwrap();
        r.started.ok_or(t!("replay.not_recording"))?;
        r.mark_in = Some(Instant::now());
        Ok(())
    }

    pub fn replay_mark_out(&self) -> Result<(), String> {
        let mut r = self.replay.lock().unwrap();
        r.started.ok_or(t!("replay.not_recording"))?;
        let start = r.mark_in.take().ok_or(t!("replay.no_mark_in"))?;
        r.mark(start, Instant::now());
        Ok(())
    }

    /// Marks the last few seconds in one press.
    pub fn replay_mark_last(&self, seconds: f64) -> Result<(), String> {
        let mut r = self.replay.lock().unwrap();
        r.started.ok_or(t!("replay.not_recording"))?;
        let end = Instant::now();
        // Before the session began counts as its start.
        r.mark(end.checked_sub(duration(seconds)).unwrap_or(end), end);
        Ok(())
    }

    /// The speed of the clip playing now and of the moments marked next.
    pub fn replay_set_speed(&self, speed: f32) {
        let speed = speed.clamp(MIN_SPEED, 1.0);
        self.replay.lock().unwrap().speed = speed;
        if let Some(rt) = self.replay_rt() {
            rt.set_replay_speed(speed);
        }
    }

    /// Plays an event on the Replay input, on its camera or several at once.
    pub fn replay_play(&self, index: usize) -> Option<u64> {
        let play = self.replay.lock().unwrap().clip_of(index)?;
        let input = self.replay_input()?;
        let rt = self.rt(input)?;
        rt.play_replay(play);
        Some(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPS: u32 = 30;

    fn beat() -> Duration {
        Duration::from_secs_f64(1.0 / FPS as f64)
    }

    /// The mixer's ticks in a session that stalls for 0.4 s at tick 75.
    fn tick(t0: Instant, n: u32) -> Instant {
        let stall = if n >= 75 { Duration::from_millis(400) } else { Duration::ZERO };
        t0 + beat() * n + stall
    }

    /// A camera that loses ticks 45 to 74, then at the late tick 75 adds 12
    /// copies for the ticks it missed, as the mixer does, then records
    /// steadily: tick 100 is the file's picture 82.
    fn lossy(t0: Instant) -> FrameLog {
        let mut log = FrameLog::new(FPS);
        for n in (0..45).chain(75..150) {
            let copies = if n == 75 { 13 } else { 1 };
            for _ in 0..copies {
                log.push(tick(t0, n));
            }
        }
        log
    }

    fn steady(t0: Instant) -> FrameLog {
        let mut log = FrameLog::new(FPS);
        (0..150).for_each(|n| log.push(tick(t0, n)));
        log
    }

    fn session(cams: Vec<(&str, FrameLog)>) -> ReplayState {
        let mut r = ReplayState { speed: 1.0, ..ReplayState::default() };
        for (file, log) in cams {
            r.note_recording(file, log);
        }
        r
    }

    /// The pictures read for a clip: picture n of a file is n frames after
    /// its first, and reading keeps those inside the bounds.
    fn pictures_read(clip: &ReplayClip) -> (u64, u64) {
        let picture = |s: f64| (s * FPS as f64).ceil() as u64;
        (picture(clip.from_s), picture(clip.to_s) - 1)
    }

    #[test]
    fn marks_find_their_pictures_after_lost_ones() {
        let t0 = Instant::now();
        let mut r = session(vec![("cam1.ts", lossy(t0))]);
        let half = beat() / 2;
        r.mark_on(vec!["cam1.ts".into()], vec![1], tick(t0, 100) + half, tick(t0, 140) + half);
        let play = r.clip_of(0).unwrap();
        assert_eq!(pictures_read(&play.clips[0]), (82, 122), "the pictures on screen at the marks");
        assert!((play.span_s - 40.5 / FPS as f64).abs() < 1e-6, "lasts as long as marked: {}", play.span_s);
    }

    #[test]
    fn lost_pictures_keep_their_time_in_a_replay() {
        let t0 = Instant::now();
        let mut r = session(vec![("cam1.ts", lossy(t0))]);
        let half = beat() / 2;
        r.mark_on(vec!["cam1.ts".into()], vec![1], tick(t0, 30) + half, tick(t0, 90) + half);
        let play = r.clip_of(0).unwrap();
        let clip = &play.clips[0];
        assert_eq!(pictures_read(clip), (30, 72));
        // What the player shows at a moment: the last picture due by then.
        let shown = |s: f64| clip.times.iter().filter(|t| **t <= s + 1e-6).count() - 1;
        assert_eq!(shown(1.0), 14, "a second in, the picture before the loss still holds, as on the show");
        assert_eq!(shown(1.9), 27, "the late tick shows once, its copies passed over");
        assert_eq!(shown(1.9 + 1.0 / FPS as f64), 28);
        assert!((play.span_s - (60.5 / FPS as f64 + 0.4)).abs() < 1e-6, "{}", play.span_s);
    }

    #[test]
    fn four_angles_stay_together_when_one_lost_pictures() {
        let t0 = Instant::now();
        let mut r = session(vec![("cam1.ts", steady(t0)), ("cam2.ts", lossy(t0))]);
        r.quad = true;
        let half = beat() / 2;
        r.mark_on(
            vec!["cam1.ts".into(), "cam2.ts".into()],
            vec![1, 2],
            tick(t0, 100) + half,
            tick(t0, 140) + half,
        );
        let play = r.clip_of(0).unwrap();
        assert_eq!(pictures_read(&play.clips[0]), (100, 140));
        assert_eq!(pictures_read(&play.clips[1]), (82, 122));
        assert_eq!(play.clips[0].times, play.clips[1].times, "each picture shows at the same moment");
    }

    #[test]
    fn moments_marked_without_a_log_play_from_their_positions() {
        let old = r#"{"start_s":2.0,"end_s":5.0,"camera":0,"text":"But","tags":[],"speed":0.5}"#;
        let mut e: Event = serde_json::from_str(old).unwrap();
        e.files = vec!["ancien.ts".into()];
        let r = ReplayState { events: vec![e], ..ReplayState::default() };
        let play = r.clip_of(0).unwrap();
        let clip = &play.clips[0];
        let half = 0.5 / FPS as f64;
        assert_eq!((clip.from_s, clip.to_s), (2.0 - half, 5.0 + half), "half a picture either side");
        assert_eq!((play.span_s, play.speed), (3.0, 0.5));
        assert_eq!(clip.due(30, FPS), Some(1.0), "pictures follow at the frame rate");
    }

    #[test]
    fn a_steady_hour_costs_one_entry() {
        let t0 = Instant::now();
        let mut log = FrameLog::new(FPS);
        let hour = 3600 * FPS;
        for n in 0..hour {
            // A scheduler wakes a little late, never on the dot.
            log.push(t0 + beat() * n + Duration::from_millis((n % 4) as u64));
        }
        assert_eq!(log.breaks.len(), 1);
        let last = (hour - 1) as u64;
        assert_eq!(log.picture_at(log.taken(last).unwrap() + beat() / 2), last, "no drift over an hour");
    }

    #[test]
    fn many_late_ticks_keep_the_log_small() {
        let t0 = Instant::now();
        let mut log = FrameLog::new(FPS);
        let mut at = t0;
        // Every tenth tick runs 0.2 s late and is repeated for the ticks it missed.
        for n in 0..10_000u32 {
            at += if n % 10 == 9 { beat() * 7 } else { beat() };
            let copies = if n % 10 == 9 { 7 } else { 1 };
            (0..copies).for_each(|_| log.push(at));
        }
        assert_eq!(log.count, 10_000 - 1000 + 7000);
        assert!(log.breaks.len() <= 2000, "one entry per late tick, not per copy: {}", log.breaks.len());
        assert_eq!(log.taken(log.count - 1), Some(at), "the last copy is on its tick");
    }

    #[test]
    fn a_small_phase_shift_does_not_move_later_marks() {
        let t0 = Instant::now();
        let mut log = FrameLog::new(FPS);
        // Tick 50 runs 6 ms late, and the beat goes on from there.
        let at = |n: u32| t0 + beat() * n + if n >= 50 { Duration::from_millis(6) } else { Duration::ZERO };
        (0..100).for_each(|n| log.push(at(n)));
        for n in 50..100u32 {
            let t = log.taken(n as u64).unwrap();
            assert!(apart(t, at(n)) < Duration::from_micros(500), "picture {n} is {:?} off", apart(t, at(n)));
        }
        let before = at(60) - Duration::from_millis(1);
        assert_eq!(log.picture_at(before), 59, "just before picture 60 is still on 59");
        assert_eq!(log.picture_at(at(60)), 60);
    }

    #[test]
    fn moments_without_a_log_keep_half_a_picture_either_side() {
        let mut r = ReplayState { speed: 1.0, fps: FPS, ..ReplayState::default() };
        r.events.push(Event { start_s: 2.0, end_s: 3.0, files: vec!["old.ts".into()], ..Event::default() });
        let clip = &r.clip_of(0).unwrap().clips[0];
        let half = 0.5 / FPS as f64;
        assert!((clip.from_s - (2.0 - half)).abs() < 1e-9 && (clip.to_s - (3.0 + half)).abs() < 1e-9);
        r.events[0].start_s = 0.0;
        assert_eq!(r.clip_of(0).unwrap().clips[0].from_s, 0.0, "never before the file");
    }

    #[test]
    fn a_cut_holds_the_pictures_the_replay_shows() {
        let t0 = Instant::now();
        let mut r = session(vec![("cam1.ts", steady(t0)), ("cam2.ts", lossy(t0))]);
        let half = beat() / 2;
        r.mark_on(
            vec!["cam1.ts".into(), "cam2.ts".into()],
            vec![1, 2],
            tick(t0, 100) + half,
            tick(t0, 140) + half,
        );
        let cuts: Vec<(u64, u64)> = r.cuts_of(0).iter().map(|c| (c.first, c.count)).collect();
        assert_eq!(cuts, [(100, 41), (82, 41)]);
        assert!(r.cuts_of(1).is_empty(), "no such moment");
    }

    /// Sixteen cameras, all steady but the last, which lost pictures.
    fn sixteen(t0: Instant) -> ReplayState {
        let names: Vec<String> = (1..=MAX_CAMERAS).map(|n| format!("cam{n}.ts")).collect();
        let log = |n: usize| if n == MAX_CAMERAS { lossy(t0) } else { steady(t0) };
        let mut r = session(names.iter().enumerate().map(|(n, f)| (f.as_str(), log(n + 1))).collect());
        let half = beat() / 2;
        let inputs = (101..=100 + MAX_CAMERAS as u64).collect();
        r.mark_on(names, inputs, tick(t0, 100) + half, tick(t0, 140) + half);
        r
    }

    #[test]
    fn every_one_of_sixteen_angles_shows_the_moment() {
        let mut r = sixteen(Instant::now());
        for n in 0..MAX_CAMERAS {
            r.events[0].camera = n;
            let play = r.clip_of(0).unwrap();
            assert_eq!(play.clips.len(), 1);
            assert_eq!(play.clips[0].file, format!("cam{}.ts", n + 1));
            let first = if n + 1 == MAX_CAMERAS { 82 } else { 100 };
            assert_eq!(pictures_read(&play.clips[0]), (first, first + 40));
        }
        assert_eq!(r.cuts_of(0).len(), MAX_CAMERAS);
        r.quad = true;
        assert_eq!(r.clip_of(0).unwrap().clips.len(), TOGETHER);
    }

    #[test]
    fn an_offset_moves_an_angle_by_that_many_pictures() {
        let mut r = sixteen(Instant::now());
        r.events[0].camera = 4;
        let plain = r.clip_of(0).unwrap();
        for by in [7, -7, 1, -1] {
            r.set_offset(105, by);
            let moved = r.clip_of(0).unwrap();
            let at = |n: i32| (n + by) as u64;
            assert_eq!(pictures_read(&moved.clips[0]), (at(100), at(140)), "{by}");
            let apart = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-6;
            assert!(moved.clips[0].times.iter().zip(&plain.clips[0].times).all(apart), "at the same pace");
            assert!((moved.span_s - plain.span_s).abs() < 1e-6);
            let cuts = r.cuts_of(0);
            assert_eq!((cuts[4].first, cuts[4].count), (at(100), 41), "in its file as well");
            assert_eq!((cuts[3].first, cuts[3].count), (100, 41), "the other angles stay");
        }
        // With others beside it, and first of them, it moves alone.
        r.quad = true;
        r.set_offset(101, 5);
        let play = r.clip_of(0).unwrap();
        let read: Vec<(u64, u64)> = play.clips.iter().map(pictures_read).collect();
        assert_eq!(read, [(105, 145), (100, 140), (100, 140), (100, 140)]);
    }

    /// The angle's pictures lost or late count in time, not one by one.
    #[test]
    fn an_offset_is_time_on_an_angle_that_lost_pictures() {
        let mut r = sixteen(Instant::now());
        r.events[0].camera = 15;
        // From tick 100 back to the late tick 75, whose 13 copies end at picture 57.
        r.set_offset(116, -25);
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]).0, 57);
        r.set_offset(116, 3);
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]), (85, 125));
    }

    #[test]
    fn an_offset_stops_at_either_end_of_the_recording() {
        let t0 = Instant::now();
        let mut log = FrameLog::new(FPS);
        (0..150).for_each(|n| log.push(t0 + beat() * n));
        let mut r = session(vec![("cam1.ts", log)]);
        let half = beat() / 2;
        r.mark_on(vec!["cam1.ts".into()], vec![1], t0 + beat() * 10 + half, t0 + beat() * 60 + half);
        r.set_offset(1, -30);
        let play = r.clip_of(0).unwrap();
        assert_eq!(pictures_read(&play.clips[0]), (0, 30));
        let times = &play.clips[0].times;
        assert!(
            times[0] == 0.0 && (times[1] - 21.0 / FPS as f64).abs() < 0.01,
            "the first one is held: {times:?}"
        );
        assert!((play.span_s - 50.5 / FPS as f64).abs() < 1e-3, "as long as marked: {}", play.span_s);
        assert_eq!((r.cuts_of(0)[0].first, r.cuts_of(0)[0].count), (0, 31));
        r.set_offset(1, 120);
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]), (130, 149));
        r.set_offset(1, 100_000);
        assert_eq!(r.offset(1), MAX_OFFSET);
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]), (149, 149), "the last picture");
        assert_eq!((r.cuts_of(0)[0].first, r.cuts_of(0)[0].count), (149, 1));

        // While it records, those pictures are on their way.
        let _encoder = r.logs["cam1.ts"].clone();
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]), (160, 210));
    }

    #[test]
    fn an_offset_moves_a_moment_without_a_log() {
        let mut r = ReplayState { speed: 1.0, fps: FPS, ..ReplayState::default() };
        let files = vec!["old.ts".to_string()];
        r.events.push(Event { start_s: 2.0, end_s: 3.0, files, inputs: vec![1], ..Event::default() });
        r.set_offset(1, 6);
        assert_eq!(pictures_read(&r.clip_of(0).unwrap().clips[0]), (66, 96));
        assert_eq!((r.cuts_of(0)[0].first, r.cuts_of(0)[0].count), (66, 31));
        r.set_offset(1, -75);
        let clip = r.clip_of(0).unwrap().clips.remove(0);
        assert_eq!(pictures_read(&clip), (0, 15));
        let due = |n| clip.due(n, FPS).unwrap_or(9.0);
        assert!(due(0) == 0.0 && (due(1) - 16.0 / 30.0).abs() < 1e-6, "{:?}", clip.times);
    }

    #[test]
    fn the_angles_shown_together_are_chosen_and_trade_places() {
        let mut r = sixteen(Instant::now());
        let inputs = r.events[0].inputs.clone();
        assert_eq!(r.shown_together(&inputs, 16), [0, 1, 2, 3]);
        r.show_together(&inputs, 0, 15);
        r.show_together(&inputs, 2, 1);
        assert_eq!(r.shown_together(&inputs, 16), [15, 2, 1, 3]);
        r.quad = true;
        let files: Vec<String> = r.clip_of(0).unwrap().clips.into_iter().map(|c| c.file).collect();
        assert_eq!(files, ["cam16.ts", "cam3.ts", "cam2.ts", "cam4.ts"]);
        // A session without some of them fills the places left.
        assert_eq!(r.shown_together(&[102, 116, 200], 3), [1, 0, 2]);
        r.show_together(&inputs, 0, 16);
        r.show_together(&inputs, 4, 5);
        assert_eq!(r.shown_together(&inputs, 16), [15, 2, 1, 3], "there is no such angle or place");
    }

    /// Kept by input: cameras in another order next time keep their own.
    #[test]
    fn what_the_project_keeps_follows_the_inputs() {
        let mut r = sixteen(Instant::now());
        r.set_offset(105, 7);
        r.set_offset(106, 3);
        r.set_offset(106, 0);
        let inputs = r.events[0].inputs.clone();
        r.show_together(&inputs, 0, 4);
        let saved = serde_json::to_string(&r.to_save()).unwrap();
        let mut back = sixteen(Instant::now());
        back.open(serde_json::from_str(&saved).unwrap());
        assert!(back.events[0].inputs.is_empty(), "a moment of before is on another project's inputs");
        back.events[0].inputs = inputs;
        assert_eq!((back.offset(105), back.offset(106)), (7, 0));
        back.events[0].inputs.swap(4, 9);
        back.events[0].camera = 9;
        assert_eq!(pictures_read(&back.clip_of(0).unwrap().clips[0]), (107, 147));
        back.quad = true;
        assert_eq!(back.clip_of(0).unwrap().clips[0].file, "cam10.ts");
        assert_eq!(back.to_save().highest_input(), 105);
    }

    #[test]
    fn a_loss_is_said_to_be_happening_for_a_few_seconds() {
        let mut r = ReplayState::default();
        let t0 = Instant::now();
        assert!(!r.losing(0, t0));
        assert!(r.losing(3, t0));
        assert!(r.losing(3, t0 + LOSING_FOR / 2));
        assert!(!r.losing(3, t0 + LOSING_FOR));
        assert!(r.losing(4, t0 + LOSING_FOR * 2), "again");
    }

    #[test]
    fn the_selection_stops_at_either_end() {
        let mut r = ReplayState::default();
        assert!(!r.pick(Pick::Last), "nothing to select");
        r.events = vec![Event::default(); 3];
        let mut at = |to| {
            r.pick(to);
            r.selected
        };
        assert_eq!(at(Pick::First), Some(0));
        assert_eq!(at(Pick::Previous), Some(0));
        assert_eq!(at(Pick::Next), Some(1));
        assert_eq!(at(Pick::Last), Some(2));
        assert_eq!(at(Pick::Next), Some(2));
    }

    #[test]
    fn events_are_found_by_note_or_tag() {
        let e = Event { text: "But".into(), tags: vec!["Équipe A".into()], ..Event::default() };
        assert!(matches(&e, "but"));
        assert!(matches(&e, "équipe"));
        assert!(!matches(&e, "corner"));
        assert!(matches(&e, ""));
    }
}
