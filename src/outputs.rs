//! Starting and stopping recordings, streams and the other outputs. Starting
//! something already running does nothing; a start that fails part way closes
//! what it had opened; a stop never makes the window wait.

use crate::engine::{Compositor, Engine};
use crate::frame::Frame;
use crate::model::*;
use crate::net_out::NetOut;
use crate::netvideo::Net;
use crate::nv12::Nv12;
use crate::output::{Encoder, Spec, StartError, Target};
use crate::outsize::{self, Format};
use crate::srt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Finishes encoders side by side, so several cost one wait, not the sum.
fn finish_all(list: Vec<Encoder>, patience: Duration) -> Vec<thread::JoinHandle<bool>> {
    list.into_iter().map(|e| thread::spawn(move || e.finish(patience))).collect()
}

/// The network outputs a function's value names: empty for none, `None` for
/// one it does not know.
fn parse_net_outputs(value: &str) -> Option<Vec<Net>> {
    value
        .split([',', ' ', '+'])
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| match w.to_ascii_uppercase().as_str() {
            "NDI" => Some(Net::Ndi),
            "OMT" => Some(Net::Omt),
            _ => None,
        })
        .collect()
}

fn finish_later(list: Vec<Encoder>, patience: Duration) {
    drop(finish_all(list, patience));
}

/// How long a stopped recording waits for the picture under way and its
/// sound. Longer means a loop is stuck, and its end is padded.
const END_WAIT: Duration = Duration::from_secs(1);

/// How long ffmpeg is given to finish a file stopped by hand, or by closing
/// the program: killed while it writes the end, an mp4 does not play.
const FILE_STOP: Duration = Duration::from_secs(15);

/// How long ffmpeg is given to finish a stream stopped by hand, or a file
/// just started and closed again because another output could not start.
const BRIEF_STOP: Duration = Duration::from_secs(5);

/// How long ffmpeg is given to finish SRT, or a stream just started and
/// closed again: nothing in them is worth waiting for.
const SHORT_STOP: Duration = Duration::from_secs(3);

/// How long ffmpeg is given to finish an output that failed: it has exited,
/// or is about to.
const FAILED_STOP: Duration = Duration::from_secs(2);

/// Starts one encoder for each of `items`, or none: when one cannot start,
/// those already started are finished again, given `patience`.
fn start_each<T, K>(
    items: impl IntoIterator<Item = T>,
    patience: Duration,
    mut start: impl FnMut(T) -> Result<(K, Encoder), String>,
) -> Result<Vec<(K, Encoder)>, String> {
    let mut started = Vec::new();
    for item in items {
        match start(item) {
            Ok(one) => started.push(one),
            Err(e) => {
                finish_later(started.into_iter().map(|(_, e)| e).collect(), patience);
                return Err(e);
            }
        }
    }
    Ok(started)
}

/// A recording stopped, which the loops keep feeding until its picture and
/// its sound reach where it ends.
pub(crate) struct Ending {
    pub(crate) encoder: Encoder,
    /// The input a multi-recording records, `None` for the program.
    pub(crate) input: Option<u64>,
    patience: Duration,
    since: Instant,
}

/// Recordings being ended, and those being finished. Streams are not ended
/// this way: their last pictures do not matter, and a publisher kept a moment
/// longer would make a quick restart to the same key fail.
#[derive(Default)]
pub(crate) struct Endings {
    pub(crate) list: Vec<Ending>,
    /// Closing the program waits for these: killed with it, ffmpeg would
    /// leave a file without its end.
    finishing: Vec<thread::JoinHandle<bool>>,
    /// Closing has begun: it finishes the recordings left here itself.
    closing: bool,
}

impl Endings {
    fn end(&mut self, list: impl IntoIterator<Item = (Encoder, Option<u64>)>, patience: Duration) {
        let since = Instant::now();
        for (encoder, input) in list {
            encoder.stop();
            self.list.push(Ending { encoder, input, patience, since });
        }
    }

    fn finish(&mut self, list: Vec<Encoder>, patience: Duration) {
        self.finishing.retain(|job| !job.is_finished());
        self.finishing.extend(finish_all(list, patience));
    }
}

/// The lists of running encoders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum List {
    Recorders,
    Streamers,
    Multi,
    Srt,
}

impl List {
    const ALL: [List; 4] = [List::Recorders, List::Streamers, List::Multi, List::Srt];

    /// The word the remote control API gives an output of this list.
    pub(crate) fn api_name(self) -> &'static str {
        match self {
            List::Recorders => "recording",
            List::Streamers => "streaming",
            List::Multi => "multiCorder",
            List::Srt => "srt",
        }
    }
}

/// The picture an encoder is fed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Feed {
    /// The program, at the encoder's own size.
    Program,
    /// An input's picture, as a recording per input takes it.
    Input(u64),
    /// What a screen route shows, as SRT sends it.
    Route(Route),
}

/// One running encoder and what it is fed.
pub(crate) struct Entry {
    pub(crate) feed: Feed,
    pub(crate) encoder: Encoder,
}

/// An encoder taken out of its list after it failed, whose end a thread of
/// its own looks into (`after_failure`): its list still counts it meanwhile,
/// and a replacement goes back at its place.
struct Pending {
    list: List,
    at: usize,
}

/// What an encoder due a picture this tick is fed, taken from the lists in
/// one go (`Outputs::due`): the picture follows the encoder by its number, so
/// a list that changes meanwhile cannot send it to another one.
pub(crate) struct Due {
    pub(crate) id: u64,
    pub(crate) feed: Feed,
    pub(crate) size: (usize, usize),
    pub(crate) nv12: bool,
}

/// A picture made for one encoder, handed over by `Outputs::hand_over`.
pub(crate) enum Made {
    Rgba(Arc<Frame>),
    Nv12(Arc<Nv12>),
}

/// What the statistics show of one running encoder.
pub(crate) struct Stat {
    pub(crate) list: List,
    pub(crate) label: String,
    pub(crate) codec: String,
    pub(crate) sent: u64,
    pub(crate) dropped: u64,
}

/// The running encoders, by list, and the recordings being ended.
#[derive(Default)]
pub(crate) struct Lists {
    running: [Vec<Entry>; 4],
    pub(crate) ending: Endings,
    pending: Vec<Pending>,
}

impl Lists {
    /// The encoders running in `list`, in order.
    pub(crate) fn encoders(&self, list: List) -> impl Iterator<Item = &Encoder> {
        self.running[list as usize].iter().map(|e| &e.encoder)
    }

    fn entries(&mut self, list: List) -> &mut Vec<Entry> {
        &mut self.running[list as usize]
    }

    /// Whether `list` has an output running, one being looked into included.
    fn runs(&self, list: List) -> bool {
        !self.running[list as usize].is_empty() || self.pending.iter().any(|p| p.list == list)
    }

    /// Everything in `list`, which is then empty: a restart under way for
    /// it is not put back.
    fn take(&mut self, list: List) -> Vec<Entry> {
        self.pending.retain(|p| p.list != list);
        std::mem::take(self.entries(list))
    }

    /// Every encoder the loops feed, those being ended included.
    fn fed(&self) -> impl Iterator<Item = (Feed, &Encoder)> {
        let running = self.running.iter().flatten().map(|e| (e.feed, &e.encoder));
        let ending =
            self.ending.list.iter().map(|e| (e.input.map_or(Feed::Program, Feed::Input), &e.encoder));
        running.chain(ending)
    }
}

/// Every running encoder, in one place behind one lock: whatever reads or
/// feeds them goes through here.
///
/// Lock order: `state` comes before this, and before `stream_wish`. Code
/// holding `state` may ask whether something records or streams, so `state`
/// is never taken while this is held; nor is anything else but an encoder's
/// own locks, apart from `stream_wish`, which comes after this.
#[derive(Default)]
pub(crate) struct Outputs(Mutex<Lists>);

impl Outputs {
    fn lock(&self) -> MutexGuard<'_, Lists> {
        self.0.lock().unwrap()
    }

    /// Reads the lists, holding them for `f` alone.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Lists) -> R) -> R {
        f(&self.lock())
    }

    /// Adds an encoder to `list`, as the starts do, for tests.
    #[cfg(test)]
    pub(crate) fn add(&self, list: List, feed: Feed, encoder: Encoder) {
        self.lock().entries(list).push(Entry { feed, encoder });
    }

    /// Visits every encoder the loops feed, those being ended included.
    pub(crate) fn for_each_fed(&self, mut visit: impl FnMut(&Encoder)) {
        self.lock().fed().for_each(|(_, e)| visit(e));
    }

    /// The sizes the recordings and streams take the program as NV12 at, each
    /// once however many outputs are of it. One still ending counts: it is
    /// fed until its end, and the choice of NV12 was made when it started.
    pub(crate) fn nv12_sizes(&self) -> Vec<(usize, usize)> {
        let mut sizes = Vec::new();
        for (_, enc) in self.lock().fed().filter(|(feed, e)| *feed == Feed::Program && e.takes_nv12()) {
            if !sizes.contains(&enc.size()) {
                sizes.push(enc.size());
            }
        }
        sizes
    }

    /// The encoders due a picture this tick, in `into`. Each is asked once a
    /// picture the project makes: see `Encoder::due`.
    pub(crate) fn due(&self, into: &mut Vec<Due>) {
        into.clear();
        let lists = self.lock();
        for (feed, e) in lists.fed().filter(|(_, e)| e.due()) {
            into.push(Due { id: e.id(), feed, size: e.size(), nv12: e.takes_nv12() });
        }
    }

    /// Hands each picture of `made` to the encoder it was made for, if it
    /// still runs, and empties `made`.
    pub(crate) fn hand_over(&self, made: &mut Vec<(u64, Made)>, at: u64) {
        let lists = self.lock();
        for (id, picture) in made.drain(..) {
            let Some((_, enc)) = lists.fed().find(|(_, e)| e.id() == id) else { continue };
            match picture {
                Made::Nv12(n) => enc.push_nv12(n, at),
                Made::Rgba(f) => enc.push_video(f, at),
            }
        }
    }

    /// What the outputs show besides the program, as routes: the input a
    /// recording per input or an ending one records, and what SRT sends.
    pub(crate) fn watched(&self, mut visit: impl FnMut(&Route)) {
        for (feed, _) in self.lock().fed() {
            match feed {
                Feed::Input(id) => visit(&Route::Input(id)),
                Feed::Route(r) => visit(&r),
                Feed::Program => {}
            }
        }
    }

    /// What the statistics show of each running encoder, list by list.
    pub(crate) fn stats(&self) -> Vec<Stat> {
        let lists = self.lock();
        List::ALL
            .iter()
            .flat_map(|&list| lists.encoders(list).map(move |e| (list, e)))
            .map(|(list, e)| Stat {
                list,
                label: e.label.clone(),
                codec: e.codec.clone(),
                sent: e.sent.load(Ordering::Relaxed),
                dropped: e.dropped.load(Ordering::Relaxed),
            })
            .collect()
    }

    /// Whether `list` has an output running.
    pub(crate) fn runs(&self, list: List) -> bool {
        self.lock().runs(list)
    }
}

/// Stamp to the millisecond: stopping and starting within a second must not
/// write over the file still being closed.
fn stamp() -> String {
    chrono::Local::now().format("livecraft-%Y%m%d-%H%M%S-%3f").to_string()
}

/// Network senders being destroyed in the background. Starting new ones waits
/// for these, as a name stays taken until its sender is gone.
pub(crate) struct Teardowns {
    count: Mutex<usize>,
    idle: std::sync::Condvar,
}

impl Teardowns {
    fn begin(&self) {
        *self.count.lock().unwrap() += 1;
    }

    fn end(&self) {
        *self.count.lock().unwrap() -= 1;
        self.idle.notify_all();
    }

    /// Returns when none is left, or after `limit`.
    pub(crate) fn wait_idle(&self, limit: Duration) {
        let guard = self.count.lock().unwrap();
        drop(self.idle.wait_timeout_while(guard, limit, |n| *n > 0).unwrap());
    }
}

pub(crate) fn net_teardowns() -> &'static Teardowns {
    static T: Teardowns = Teardowns { count: Mutex::new(0), idle: std::sync::Condvar::new() };
    &T
}

/// Waits before the first, second and later restarts of a dropped stream.
const BACKOFF: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10)];

/// A restarted stream that held this long was a real connection: the next
/// loss starts the waits again from the shortest.
const STABLE: Duration = Duration::from_secs(30);

/// A restarted stream still shows as reconnecting until it has held this long,
/// as a publisher takes a moment to be refused.
const SETTLE: Duration = Duration::from_secs(5);

/// How long to wait before restart number `attempt` (the first is 1): 2 s,
/// 5 s, 10 s, then 10 s for ever.
pub(crate) fn backoff(attempt: u32) -> Duration {
    BACKOFF[(attempt.max(1) as usize - 1).min(BACKOFF.len() - 1)]
}

/// What the operator sees of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamState {
    Off,
    Streaming,
    /// Wanted but not up: the number of the restart under way or waited for.
    Reconnecting(u32),
}

impl StreamState {
    /// The word the remote control API gives.
    pub fn api_name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Streaming => "streaming",
            Self::Reconnecting(_) => "reconnecting",
        }
    }

    /// The elements of the API state: `streaming` stays True while wanted.
    pub fn xml(self) -> String {
        let wanted = if self == Self::Off { "False" } else { "True" };
        let attempt = if let Self::Reconnecting(n) = self { n } else { 0 };
        format!(
            "<streaming>{wanted}</streaming><streamingState>{}</streamingState>\
             <streamingAttempt>{attempt}</streamingAttempt>",
            self.api_name()
        )
    }
}

/// One destination group of the stream: the shared encoder, or a destination
/// with its own quality.
#[derive(Default)]
struct Slot {
    /// Restarts since the stream last held; 0 while it runs on its first go.
    attempt: u32,
    /// When the next restart starts. `None` while it runs, or is being tried.
    retry: Option<Instant>,
    trying: bool,
    /// When its encoder last started.
    since: Option<Instant>,
    /// What this encoder was started with: a restart uses it, not the project
    /// as it is now, so that unticking or reordering destinations mid-show
    /// cannot restart it onto another destination.
    group: Option<Group>,
}

impl Slot {
    fn up(&self) -> bool {
        self.retry.is_none() && !self.trying
    }
}

/// Streaming as the operator wants it, apart from what is running: it is
/// wanted from StartStreaming until StopStreaming, whatever the encoders do.
///
/// Locked after `streamers` where both are.
#[derive(Default)]
pub(crate) struct StreamWish {
    wanted: bool,
    slots: std::collections::BTreeMap<usize, Slot>,
}

impl StreamWish {
    fn state(&self) -> StreamState {
        if !self.wanted {
            return StreamState::Off;
        }
        let down = |s: &Slot| !s.up() || (s.attempt > 0 && s.since.is_some_and(|t| t.elapsed() < SETTLE));
        match self.slots.values().filter(|s| down(s)).map(|s| s.attempt.max(1)).max() {
            Some(n) => StreamState::Reconnecting(n),
            None => StreamState::Streaming,
        }
    }

    /// Notes that the encoder of `slot` ended on its own, and when to start
    /// again. Returns the number of the restart and the wait before it.
    fn lost(&mut self, slot: usize, now: Instant) -> (u32, Duration) {
        let s = self.slots.entry(slot).or_default();
        let held = s.since.is_some_and(|t| now.duration_since(t) >= STABLE);
        s.attempt = if held { 1 } else { s.attempt + 1 };
        let wait = backoff(s.attempt);
        s.retry = Some(now + wait);
        s.trying = false;
        s.since = None;
        (s.attempt, wait)
    }

    /// Stops waiting for `slot`: its error cannot heal. With no slot left the
    /// stream is no longer wanted.
    fn give_up(&mut self, slot: usize) {
        self.slots.remove(&slot);
        if self.slots.is_empty() {
            self.wanted = false;
        }
    }

    /// The slots whose restart is due, marked as being tried.
    fn due(&mut self, now: Instant) -> Vec<(usize, u32)> {
        if !self.wanted {
            return Vec::new();
        }
        let mut list = Vec::new();
        for (n, s) in self.slots.iter_mut() {
            if !s.trying && s.retry.is_some_and(|t| t <= now) {
                s.trying = true;
                s.retry = None;
                list.push((*n, s.attempt));
            }
        }
        list
    }
}

/// Hides the stream keys in a text bound for the screen or a log, and what
/// follows the application name in any stream address left in it, or the
/// stream id and passphrase of an SRT one.
pub(crate) fn mask_keys(text: &str, keys: &[String]) -> String {
    let masked = keys.iter().fold(text.to_string(), |e, k| srt::hide(&e, k));
    srt::hide_params(&masked)
        .split(' ')
        .map(|word| {
            let Some(i) = word.find("rtmp://").or_else(|| word.find("rtmps://")) else {
                return word.to_string();
            };
            // scheme://host/app/key: the key is whatever follows the 4th slash.
            match word[i..].match_indices('/').nth(3) {
                Some((j, _)) if j + 1 < word[i..].len() => format!("{}••••", &word[..i + j + 1]),
                _ => word.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One encoder of a stream, as `start_streaming` builds it.
#[derive(Clone)]
struct Group {
    slot: usize,
    label: String,
    urls: Vec<String>,
    /// The size and rate it is made at.
    format: Format,
    codec: String,
    kbps: u32,
    audio_kbps: u32,
    /// The stream keys and other secrets inside `urls`, for hiding them.
    keys: Vec<String>,
}

impl Engine {
    /// The stream keys of the project, for hiding them.
    ///
    /// Those of the project as it is now, and those the running stream was
    /// started with: a key edited since is still in the address it uses.
    pub(crate) fn stream_keys(&self) -> Vec<String> {
        let mut keys = self.state.lock().unwrap().stream_keys();
        let wish = self.stream_wish.lock().unwrap();
        keys.extend(wish.slots.values().filter_map(|s| s.group.as_ref()).flat_map(|g| g.keys.clone()));
        keys
    }

    /// For interface tests: the stream is wanted and its first restart is
    /// under way, with nothing real behind it.
    #[cfg(test)]
    pub(crate) fn pretend_stream_reconnecting(&self) {
        let mut wish = self.stream_wish.lock().unwrap();
        wish.wanted = true;
        wish.slots.insert(0, Slot { attempt: 1, trying: true, ..Slot::default() });
    }

    pub fn stream_state(&self) -> StreamState {
        let state = self.stream_wish.lock().unwrap().state();
        // Encoders running with no wish, as when a test starts them by hand.
        if state == StreamState::Off && self.outputs.runs(List::Streamers) {
            return StreamState::Streaming;
        }
        state
    }

    fn format(&self) -> (usize, usize, u32) {
        let s = self.state.lock().unwrap();
        (s.project.out_w, s.project.out_h, s.project.fps)
    }

    /// Whether the graphics card composes the program now. Only it scales an
    /// output's size as it makes the picture: the processor would scale each
    /// size over again for every output, a cost not measured, so without the
    /// card, and while it is still opening, the outputs keep the project's
    /// size. Their rate is not held to this: a division of it only leaves
    /// pictures out. It also decides the pipe of an encoder starting: only
    /// from the card does NV12 come made.
    fn on_card(&self) -> bool {
        matches!(*self.compositor.lock().unwrap(), Compositor::Gpu(_))
    }

    /// The `size` an output is made at: its own on the card, else the project's.
    fn size_here<'a>(&self, size: &'a str) -> &'a str {
        if self.on_card() { size } else { "" }
    }

    /// What an output with its own `size` and `rate_div` is made as.
    fn made_as(&self, size: &str, rate_div: u32) -> Format {
        Format::of(self.format(), self.size_here(size), rate_div)
    }

    /// What a recorder makes: its own size when the card scales it, which an
    /// editing profile's file is not (it is not given as NV12).
    fn recording_made_as(&self, cfg: &RecordCfg) -> Format {
        if cfg.editing().is_some() {
            self.made_at_project_size(cfg.rate_div)
        } else {
            self.made_as(&cfg.size, cfg.rate_div)
        }
    }

    /// What an output the card does not scale is made as: SRT, a recording per
    /// input and a recording with an editing profile. A smaller size for them
    /// would be made on the processor for every picture, a cost not measured,
    /// so they keep the project's size and take only a division of its rate.
    fn made_at_project_size(&self, rate_div: u32) -> Format {
        Format::of(self.format(), "", rate_div)
    }

    pub fn is_recording(&self) -> bool {
        self.outputs.runs(List::Recorders)
    }

    /// Streaming is on from the start until the operator stops it, also while
    /// a dropped stream waits to reconnect.
    pub fn is_streaming(&self) -> bool {
        self.stream_state() != StreamState::Off
    }

    pub fn is_multi(&self) -> bool {
        self.outputs.runs(List::Multi)
    }

    pub fn is_srt(&self) -> bool {
        self.outputs.runs(List::Srt)
    }

    pub fn is_replay(&self) -> bool {
        self.replay.lock().unwrap().started.is_some()
    }

    /// Recorder `n` (from 0) with an editing profile whose encoder this ffmpeg
    /// lacks. Asked without waiting: not known yet is let through, and ffmpeg
    /// then says what is wrong itself.
    fn check_editing(cfg: &RecordCfg, n: usize) -> Result<(), String> {
        match cfg.editing() {
            Some(p) if crate::ffmpeg::capabilities_if_known().is_some_and(|c| c.lacks_editing(p.encoder)) => {
                Err(t!("outputs.profile_missing", n = n + 1, encoder = p.encoder))
            }
            _ => Ok(()),
        }
    }

    /// Starts every enabled recorder. Returns where the first one writes.
    pub fn start_recording(&self, fallback_dir: &str) -> Result<String, String> {
        if self.is_recording() {
            return Ok(String::new());
        }
        *self.output_failure.lock().unwrap() = None;
        let on_card = self.on_card();
        let cfgs = self.state.lock().unwrap().project.records.clone();
        let stamp = stamp();
        let enabled: Vec<(usize, &RecordCfg)> = cfgs.iter().enumerate().filter(|(_, c)| c.enabled).collect();
        // Before anything starts, so that no recorder leaves a file behind for
        // another that cannot.
        for (n, cfg) in &enabled {
            Self::check_editing(cfg, *n)?;
        }
        let started = start_each(enabled, BRIEF_STOP, |(n, cfg)| {
            let dir = if cfg.folder.is_empty() { fallback_dir } else { &cfg.folder };
            let path = std::path::Path::new(dir)
                .join(format!("{stamp}-{}.{}", n + 1, cfg.extension()))
                .to_string_lossy()
                .into_owned();
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let target = Target::File { path: path.clone(), split_minutes: cfg.split_minutes };
            let made = self.recording_made_as(cfg);
            let label = t!("outputs.recording_n", n = n + 1);
            let spec =
                Spec::new(label, target, cfg.encoder(), made, cfg.video_kbps, cfg.audio_kbps, cfg.audio);
            let encoder = Encoder::start_program(Spec { quality: cfg.quality(), ..spec }, on_card)?;
            Ok((path, encoder))
        })?;
        let Some(first) = started.first().map(|(path, _)| path.clone()) else {
            return Err(t!("outputs.no_recorder").into());
        };
        *self.outputs.lock().entries(List::Recorders) =
            started.into_iter().map(|(_, encoder)| Entry { feed: Feed::Program, encoder }).collect();
        *self.record_started.lock().unwrap() = Some(Instant::now());
        Ok(first)
    }

    /// Each file ends where it was stopped, with the picture under way and
    /// the sound already made: the loops feed it until then, out of sight.
    pub fn stop_recording(&self) {
        let mut lists = self.outputs.lock();
        let list = lists.take(List::Recorders);
        lists.ending.end(list.into_iter().map(|e| (e.encoder, None)), FILE_STOP);
        drop(lists);
        *self.record_started.lock().unwrap() = None;
    }

    /// Finishes the stopped recordings that reached their end, or waited too
    /// long for it. Both loops call it, so that one stuck cannot hold a file
    /// open.
    pub(crate) fn finish_ended(&self) {
        let mut lists = self.outputs.lock();
        let ending = &mut lists.ending;
        if ending.closing || ending.list.is_empty() {
            return;
        }
        let done: Vec<Ending> =
            ending.list.extract_if(.., |e| e.encoder.ended() || e.since.elapsed() > END_WAIT).collect();
        for e in done {
            ending.finish(vec![e.encoder], e.patience);
        }
    }

    /// The encoders the stream needs: destinations whose settings (size,
    /// rate, encoder, bitrates) come out the same go through one, those
    /// marked as sharing destination 1's included; each other through its
    /// own. Also how many destinations are ticked.
    ///
    /// A group is named by its first destination (its slot), so that a
    /// restart brings back that group alone, as it was made.
    fn stream_groups(&self) -> Result<(Vec<Group>, usize), String> {
        let cfgs = self.state.lock().unwrap().project.streams.clone();
        let ready: Vec<&StreamCfg> =
            cfgs.iter().filter(|c| c.enabled && c.url.trim().len() > "rtmp://".len()).collect();
        if ready.is_empty() {
            return Err(t!("outputs.no_stream_address").into());
        }
        // Each at the size it is made at here, so that a group's format is
        // what a restart brings back.
        let wanted: Vec<StreamCfg> = ready
            .iter()
            .map(|c| StreamCfg { size: self.size_here(&c.size).to_string(), ..(*c).clone() })
            .collect();
        let setups = setup_groups(&wanted, self.format());
        let ffmpeg_has_srt = crate::ffmpeg::capabilities_if_known().is_none_or(|c| !c.answered() || c.srt);
        for (setup, members) in &setups {
            for c in members.iter().map(|n| ready[*n]) {
                let n = cfgs.iter().position(|o| std::ptr::eq(o, c)).map_or(0, |n| n + 1);
                if let Some(why) = srt::refusal(n, c, &setup.codec, ffmpeg_has_srt) {
                    return Err(why);
                }
            }
        }
        let groups = setups
            .into_iter()
            .map(|(setup, members)| Group {
                slot: members[0],
                label: if members.len() > 1 || members[0] == 0 {
                    t!("outputs.streaming_shared", count = members.len())
                } else {
                    t!("outputs.streaming_n", n = members[0] + 1)
                },
                urls: members.iter().map(|n| ready[*n].address()).collect(),
                format: setup.format,
                // The destination's own setting, not what it resolved to when
                // grouping: a restart asks again, so an encoder rested after
                // a fall-back is not tried by name on every reconnect.
                codec: ready[members[0]].codec.clone(),
                kbps: setup.kbps,
                audio_kbps: setup.audio_kbps,
                keys: members.iter().flat_map(|n| ready[*n].secrets()).collect(),
            })
            .collect();
        Ok((groups, ready.len()))
    }

    /// A fresh encoder for one group, started as for a normal start, at the
    /// size and rate the group was made with. Whether the program is on the
    /// card is asked now, so that a restart follows the compositor of the
    /// moment, not the one the stream began with.
    fn start_group(&self, g: &Group) -> Result<Encoder, StartError> {
        let spec = Spec::new(
            g.label.clone(),
            Target::Stream(g.urls.clone()),
            &g.codec,
            g.format,
            g.kbps,
            g.audio_kbps,
            AudioPick::MASTER,
        );
        let mut enc = Encoder::start_program(spec, self.on_card())?;
        enc.slot = g.slot;
        Ok(enc)
    }

    pub fn start_streaming(&self) -> Result<usize, String> {
        if self.is_streaming() {
            return Ok(0);
        }
        *self.output_failure.lock().unwrap() = None;
        let (groups, count) = self.stream_groups()?;
        let started = start_each(&groups, SHORT_STOP, |g| Ok(((), self.start_group(g)?)))?;
        let now = Instant::now();
        let mut lists = self.outputs.lock();
        let mut wish = self.stream_wish.lock().unwrap();
        wish.wanted = true;
        wish.slots = groups
            .iter()
            .map(|g| (g.slot, Slot { since: Some(now), group: Some(g.clone()), ..Slot::default() }))
            .collect();
        drop(wish);
        *lists.entries(List::Streamers) =
            started.into_iter().map(|(_, encoder)| Entry { feed: Feed::Program, encoder }).collect();
        drop(lists);
        *self.stream_started.lock().unwrap() = Some(now);
        Ok(count)
    }

    /// Only the operator ends a stream that is wanted: this also cancels any
    /// restart waiting or under way.
    pub fn stop_streaming(&self) {
        let mut lists = self.outputs.lock();
        *self.stream_wish.lock().unwrap() = StreamWish::default();
        let list = lists.take(List::Streamers);
        drop(lists);
        *self.stream_started.lock().unwrap() = None;
        finish_later(list.into_iter().map(|e| e.encoder).collect(), BRIEF_STOP);
    }

    /// Starts the restarts that are due, each on a thread of its own: an
    /// encoder takes a moment to start, and the mixer must not wait for it.
    pub(crate) fn check_reconnects(self: &Arc<Self>) {
        let due = self.stream_wish.lock().unwrap().due(Instant::now());
        for (slot, attempt) in due {
            let engine = self.clone();
            thread::spawn(move || engine.reconnect(slot, attempt));
        }
    }

    /// A start error is no word of ffmpeg's about the destination: waiting may
    /// heal it, as ffmpeg found again, so it is retried as a dropped
    /// connection is.
    fn reconnect(&self, slot: usize, attempt: u32) {
        eprintln!("stream: reconnecting, attempt {attempt}");
        // The group it started with, not today's project.
        let group = self.stream_wish.lock().unwrap().slots.get(&slot).and_then(|s| s.group.clone());
        let opened = match group {
            Some(g) => self.start_group(&g).map_err(|e| e.to_string()),
            None => Err("its destination is no longer set".to_string()),
        };
        let mut lists = self.outputs.lock();
        let mut wish = self.stream_wish.lock().unwrap();
        // Stopped while it started: the new encoder goes with the rest.
        if !wish.wanted {
            drop((wish, lists));
            if let Ok(enc) = opened {
                finish_later(vec![enc], SHORT_STOP);
            }
            return;
        }
        match opened {
            Ok(encoder) => {
                if let Some(s) = wish.slots.get_mut(&slot) {
                    s.trying = false;
                    s.since = Some(Instant::now());
                }
                lists.entries(List::Streamers).push(Entry { feed: Feed::Program, encoder });
            }
            Err(e) => {
                let (n, wait) = wish.lost(slot, Instant::now());
                drop((wish, lists));
                let line = mask_keys(&e, &self.stream_keys());
                eprintln!(
                    "stream: attempt {attempt} failed: {line}; next in {}s (attempt {n})",
                    wait.as_secs()
                );
                *self.output_error.lock().unwrap() =
                    Some(t!("outputs.stream_reconnecting", reason = line, secs = wait.as_secs(), n = n));
            }
        }
    }

    /// One file per live input, with the chosen sound. Returns how many.
    pub fn start_multi(&self, dir: &str, ids: &[u64], audio: AudioPick) -> Result<usize, String> {
        if self.is_multi() {
            return Ok(0);
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let (inputs, cfg) = {
            let s = self.state.lock().unwrap();
            let p = &s.project;
            let picked: Vec<Input> = p.inputs.iter().filter(|i| ids.contains(&i.id)).cloned().collect();
            (picked, p.records[0].clone())
        };
        Self::check_editing(&cfg, 0)?;
        let stamp = stamp();
        // At the rate of the first recorder, which these files are set by, but
        // always at the project's size.
        let made = self.made_at_project_size(cfg.rate_div);
        let started = start_each(inputs, BRIEF_STOP, |input| {
            let safe: String =
                input.name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
            let ext = if cfg.editing().is_some() { cfg.extension() } else { "mp4" };
            let path = std::path::Path::new(dir)
                .join(format!("{stamp}-{}-{safe}.{ext}", input.id))
                .to_string_lossy()
                .into_owned();
            let target = Target::File { path, split_minutes: 0 };
            let label = t!("outputs.multi_label", name = input.name);
            let spec = Spec::new(label, target, cfg.encoder(), made, cfg.video_kbps.min(20000), 160, audio);
            Ok((input.id, Encoder::start(Spec { quality: cfg.quality(), ..spec })?))
        })?;
        let n = started.len();
        *self.outputs.lock().entries(List::Multi) =
            started.into_iter().map(|(id, encoder)| Entry { feed: Feed::Input(id), encoder }).collect();
        Ok(n)
    }

    /// Each file ends where it was stopped, as a recording does.
    pub fn stop_multi(&self) {
        let mut lists = self.outputs.lock();
        let list = lists.take(List::Multi);
        let inputs = list.into_iter().map(|e| match e.feed {
            Feed::Input(id) => (e.encoder, Some(id)),
            _ => (e.encoder, None),
        });
        lists.ending.end(inputs, FILE_STOP);
    }

    /// Ends at once what records the inputs `which` picks, those already
    /// ending included: such an input is closing, or about to be another one
    /// carrying the same number in a new project.
    pub(crate) fn stop_multi_at_once(&self, which: impl Fn(u64) -> bool) {
        let mut lists = self.outputs.lock();
        let picked = |e: &Entry| matches!(e.feed, Feed::Input(id) if which(id));
        let mut list: Vec<Encoder> =
            lists.entries(List::Multi).extract_if(.., |e| picked(e)).map(|e| e.encoder).collect();
        list.extend(lists.ending.list.extract_if(.., |e| e.input.is_some_and(&which)).map(|e| e.encoder));
        lists.ending.finish(list, FILE_STOP);
    }

    pub fn start_srt(&self) -> Result<usize, String> {
        if self.is_srt() {
            return Ok(0);
        }
        let cfgs = self.state.lock().unwrap().project.srt.clone();
        let enabled = cfgs.iter().enumerate().filter(|(_, c)| c.enabled);
        let started = start_each(enabled, SHORT_STOP, |(n, c)| {
            let made = self.made_at_project_size(c.rate_div);
            let target = Target::Srt(c.url.clone());
            let spec = Spec::new(
                format!("SRT {}", n + 1),
                target,
                crate::hwenc::SOFTWARE,
                made,
                c.kbps,
                160,
                c.audio,
            );
            Ok((c.route, Encoder::start(spec)?))
        })?;
        let n = started.len();
        *self.outputs.lock().entries(List::Srt) =
            started.into_iter().map(|(route, encoder)| Entry { feed: Feed::Route(route), encoder }).collect();
        Ok(n)
    }

    pub fn stop_srt(&self) {
        let list = self.outputs.lock().take(List::Srt);
        finish_later(list.into_iter().map(|e| e.encoder).collect(), SHORT_STOP);
    }

    pub fn is_net(&self) -> bool {
        !self.net.lock().unwrap().is_empty()
    }

    /// Ticks the NDI and OMT outputs named in `value` ("NDI", "OMT" or
    /// "NDI,OMT", any case), leaving the others as they are. Nothing named
    /// changes nothing; a name that is neither is refused before anything is
    /// ticked.
    pub(crate) fn tick_net_outputs(&self, value: Option<&str>) -> Result<(), String> {
        let named = parse_net_outputs(value.unwrap_or_default())
            .ok_or_else(|| t!("functions.unreadable_value", value = value.unwrap_or_default()).to_string())?;
        let mut s = self.state.lock().unwrap();
        for net in named {
            match net {
                Net::Ndi => s.project.ndi_out.enabled = true,
                Net::Omt => s.project.omt_out.enabled = true,
            }
        }
        Ok(())
    }

    /// Which network outputs are sending now.
    pub fn net_running(&self) -> Vec<Net> {
        self.net.lock().unwrap().iter().map(|o| o.net).collect()
    }

    /// Offers the program on the network as each enabled NDI or OMT source.
    pub fn start_net(&self) -> Result<usize, String> {
        if self.is_net() {
            return Ok(0);
        }
        let (_, _, fps) = self.format();
        let wanted: Vec<(Net, NetOutCfg)> = {
            let p = &self.state.lock().unwrap().project;
            [(Net::Ndi, p.ndi_out.clone()), (Net::Omt, p.omt_out.clone())]
                .into_iter()
                .filter(|(_, c)| c.enabled)
                .collect()
        };
        if wanted.is_empty() {
            return Err(t!("outputs.net_none_ticked").into());
        }
        // A sender just stopped may still hold its name; wait for it to let go.
        net_teardowns().wait_idle(Duration::from_secs(5));
        let mut started = Vec::new();
        for (net, cfg) in wanted {
            let name = cfg.name.trim();
            let name = if name.is_empty() { "LiveCraft" } else { name };
            // On failure, those already started stop as `started` is dropped.
            started.push(NetOut::start(net, name, fps)?);
        }
        let n = started.len();
        *self.net.lock().unwrap() = started;
        Ok(n)
    }

    pub fn stop_net(&self) {
        let list = std::mem::take(&mut *self.net.lock().unwrap());
        // Each waits for its last picture to leave; the window does not.
        if list.is_empty() {
            return;
        }
        let pending = net_teardowns();
        pending.begin();
        thread::spawn(move || {
            drop(list);
            pending.end();
        });
    }

    /// An input closing ends whatever was recording it on its own.
    pub(crate) fn stop_outputs_of(&self, id: u64) {
        self.stop_multi_at_once(|i| i == id);
        for e in self.outputs.lock().entries(List::Srt) {
            if e.feed == Feed::Route(Route::Input(id)) {
                e.feed = Feed::Route(Route::Output);
            }
        }
    }

    /// For closing the program: waits for files to be complete.
    pub fn shutdown(&self) {
        // Streams and network senders stop at once, as when stopped by hand.
        let mut lists = self.outputs.lock();
        *self.stream_wish.lock().unwrap() = StreamWish::default();
        let mut streams = lists.take(List::Streamers);
        streams.extend(lists.take(List::Srt));
        drop(lists);
        let mut jobs = finish_all(streams.into_iter().map(|e| e.encoder).collect(), FILE_STOP);
        drop(std::mem::take(&mut *self.net.lock().unwrap()));
        // Every file ends where it was stopped, while the loops still run to
        // bring it the picture under way. Those already ending stay to be fed
        // too, but the loops no longer hand them on: they are finished here.
        self.outputs.lock().ending.closing = true;
        self.each_ending_encoder(Encoder::stop);
        let asked = Instant::now();
        while asked.elapsed() < END_WAIT {
            let mut all = true;
            self.each_ending_encoder(|e| all &= e.ended());
            if all {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.quit.store(true, Ordering::Relaxed);
        self.replay_stop();
        let mut lists = self.outputs.lock();
        let ended = std::mem::take(&mut lists.ending);
        let mut list: Vec<Encoder> = lists.take(List::Recorders).into_iter().map(|e| e.encoder).collect();
        list.extend(lists.take(List::Multi).into_iter().map(|e| e.encoder));
        lists.pending.clear();
        drop(lists);
        list.extend(ended.list.into_iter().map(|e| e.encoder));
        jobs.extend(finish_all(list, FILE_STOP));
        // Those stopped earlier and still being finished.
        jobs.extend(ended.finishing);
        for job in jobs {
            let _ = job.join();
        }
        self.end_exports(FILE_STOP);
        for rt in self.rts.lock().unwrap().values() {
            rt.shutdown();
        }
    }

    /// Every encoder that closing the program lets reach its end.
    fn each_ending_encoder(&self, mut visit: impl FnMut(&Encoder)) {
        {
            let lists = self.outputs.lock();
            lists.encoders(List::Recorders).chain(lists.encoders(List::Multi)).for_each(&mut visit);
            lists.ending.list.iter().for_each(|e| visit(&e.encoder));
        }
        self.replay.lock().unwrap().cams.iter().for_each(|c| visit(&c.encoder));
    }

    /// A stream encoder ended on its own. While the stream is wanted, a restart
    /// is scheduled; returns what to tell the operator, and whether the stream
    /// is given up on (no longer wanted, or it cannot heal). Only then does it
    /// stay said in `output_failure`: a stream that is reconnecting is not a
    /// stopped output, and may yet heal.
    fn stream_lost(&self, slot: usize, reason: &str) -> (String, bool) {
        let reason = mask_keys(reason, &self.stream_keys());
        let mut wish = self.stream_wish.lock().unwrap();
        let wanted = wish.wanted;
        if !wanted || crate::fault::classify(&reason).lasting {
            if wanted {
                wish.give_up(slot);
                eprintln!("stream: lost for good ({reason}); giving up");
            }
            drop(wish);
            let said = t!("outputs.streaming_stopped", reason = reason);
            *self.output_failure.lock().unwrap() = Some(said.clone());
            return (said, true);
        }
        let (n, wait) = wish.lost(slot, Instant::now());
        drop(wish);
        eprintln!("stream: lost ({reason}); reconnecting in {}s (attempt {n})", wait.as_secs());
        (t!("outputs.stream_reconnecting", reason = reason, secs = wait.as_secs(), n = n), false)
    }

    /// Once a second, from the picture loop: says the warnings, and takes each
    /// output that failed out of its list. What follows its end (a restart in
    /// software, a reconnect, or saying it stopped) is worked out on a thread
    /// of its own: a software restart waits for ffmpeg's last words and starts
    /// another ffmpeg, which neither loop may wait for.
    pub(crate) fn check_outputs(self: &Arc<Self>) {
        let mut problem = None;
        let mut failed = Vec::new();
        {
            let mut lists = self.outputs.lock();
            for list in List::ALL {
                for enc in lists.encoders(list) {
                    if let Some(warning) = enc.take_warning() {
                        problem = match list {
                            List::Recorders => Some(t!("outputs.recording_warning", warning = warning)),
                            List::Streamers => Some(t!("outputs.streaming_warning", warning = warning)),
                            _ => problem,
                        };
                    }
                }
                let entries = lists.entries(list);
                if let Some(at) =
                    entries.iter().position(|e| e.encoder.failure().is_some() && e.encoder.last_words_in())
                {
                    failed.push((list, entries.remove(at)));
                    lists.pending.push(Pending { list, at });
                }
            }
        }
        if let Some(msg) = problem {
            *self.output_error.lock().unwrap() = Some(msg);
        }
        for (list, entry) in failed {
            let engine = self.clone();
            thread::spawn(move || engine.after_failure(list, entry));
        }
        self.stop_clocks();
    }

    /// A clock must not keep running once what it times has stopped.
    fn stop_clocks(&self) {
        if !self.is_recording() {
            *self.record_started.lock().unwrap() = None;
        }
        if !self.is_streaming() {
            *self.stream_started.lock().unwrap() = None;
        }
    }

    /// What follows an output that failed, taken out of `list` by
    /// `check_outputs`: one whose hardware encoder is why is started again in
    /// software, in its place and fed from the next picture on; any other is
    /// said to have stopped, and a stream reconnects.
    fn after_failure(&self, list: List, Entry { feed, encoder: ended }: Entry) {
        let replaced = try_software(&ended, list != List::Multi && list != List::Srt);
        let mut lists = self.outputs.lock();
        let place = lists.pending.iter().position(|p| p.list == list);
        let pending = place.map(|i| lists.pending.remove(i));
        let replaced = match (replaced, pending) {
            (Some((encoder, said)), Some(p)) => {
                let entries = lists.entries(list);
                let at = p.at.min(entries.len());
                entries.insert(at, Entry { feed, encoder });
                drop(lists);
                Some(said)
            }
            // Stopped meanwhile: the replacement goes with the rest.
            (Some((encoder, _)), None) => {
                drop(lists);
                finish_later(vec![encoder], SHORT_STOP);
                None
            }
            (None, _) => {
                drop(lists);
                None
            }
        };
        let reason = ended.failure().unwrap_or_default();
        let slot = ended.slot;
        finish_later(vec![ended], FAILED_STOP);
        let (said, stopped) = match replaced {
            Some(said) => (said, false),
            None => match list {
                List::Recorders => (t!("outputs.recording_stopped", reason = reason), true),
                List::Streamers => self.stream_lost(slot, &reason),
                List::Multi => (t!("outputs.multi_failed", reason = reason), true),
                List::Srt => (t!("outputs.srt_stopped", reason = reason), true),
            },
        };
        // A warning is said once; only an output that stopped stays said.
        if stopped {
            *self.output_failure.lock().unwrap() = Some(said.clone());
        }
        *self.output_error.lock().unwrap() = Some(said);
        self.stop_clocks();
    }
}

/// Starts `spec` in place of an encoder that ended. A program output keeps
/// the choice the ended one made about NV12 (`on_card`): the mixer makes NV12
/// only while some encoder takes it, and which pictures it makes was decided
/// when the first one started.
fn start_again(spec: Spec, program: bool, on_card: bool) -> Result<Encoder, StartError> {
    if program { Encoder::start_program(spec, on_card) } else { Encoder::start(spec) }
}

/// What one stream encoder is made with: destinations whose settings come out
/// the same share it.
#[derive(PartialEq, Eq, Hash, Clone, Debug)]
pub(crate) struct Setup {
    pub(crate) format: Format,
    pub(crate) codec: String,
    pub(crate) kbps: u32,
    pub(crate) audio_kbps: u32,
}

/// The encoders the ready destinations need, each with the positions (in
/// `ready`) of the destinations it feeds. A destination sharing destination
/// 1's quality takes its settings, size and rate included; the others their
/// own. Settings that come out the same share an encoder, in the order the
/// first of them stands.
pub(crate) fn setup_groups(ready: &[StreamCfg], project: (usize, usize, u32)) -> Vec<(Setup, Vec<usize>)> {
    // Only what is already known: "automatic" not yet resolved stays itself,
    // and is compared as such, rather than waiting for the tries.
    setup_groups_with(ready, project, crate::hwenc::resolved_if_known_for)
}

/// `setup_groups`, with `resolve` giving the encoder a setting runs as, so
/// that "automatic" and the encoder it comes to share an encode.
pub(crate) fn setup_groups_with(
    ready: &[StreamCfg],
    project: (usize, usize, u32),
    resolve: impl Fn(&str) -> String,
) -> Vec<(Setup, Vec<usize>)> {
    let setup = |c: &StreamCfg| Setup {
        format: Format::of(project, &c.size, c.rate_div),
        codec: resolve(&c.codec),
        kbps: c.kbps,
        audio_kbps: c.audio_kbps,
    };
    let lead = ready.first().map(setup);
    outsize::group(ready.iter().enumerate().map(|(n, c)| {
        let own = if n == 0 || c.shared { lead.clone().unwrap_or_else(|| setup(c)) } else { setup(c) };
        (own, n)
    }))
}

/// An output whose hardware encoder would not start, started again with
/// libx264, and what to tell the person. `None` when the end was not the
/// encoder's, or the new one will not start either: the output then stops, as
/// any other that fails. The software one asks for no hardware, so this
/// cannot go round again.
fn try_software(ended: &Encoder, program: bool) -> Option<(Encoder, String)> {
    let (spec, reason) = ended.fallback()?;
    let (label, hardware) = (spec.label.clone(), ended.codec.clone());
    // Only the encoder's name goes to the log: the reason may carry an address.
    eprintln!("{label}: {hardware} did not start, using {}", crate::hwenc::SOFTWARE);
    let started = start_again(spec, program, ended.takes_nv12());
    let mut replacement = started.ok()?;
    // The same destination group, so that a later restart brings back that
    // group alone.
    replacement.slot = ended.slot;
    ended.file_taken_over();
    let said = t!(
        "outputs.hardware_fallback",
        label = label,
        encoder = crate::hwenc::short_name(&hardware),
        reason = reason
    );
    Some((replacement, said))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::functions::Args;

    #[test]
    fn a_function_value_names_the_network_outputs() {
        assert_eq!(parse_net_outputs("NDI"), Some(vec![Net::Ndi]));
        assert_eq!(parse_net_outputs("omt"), Some(vec![Net::Omt]));
        assert_eq!(parse_net_outputs("NDI,OMT"), Some(vec![Net::Ndi, Net::Omt]));
        assert_eq!(parse_net_outputs(" ndi + omt "), Some(vec![Net::Ndi, Net::Omt]));
        assert_eq!(parse_net_outputs(""), Some(vec![]), "nothing named, nothing ticked");
        assert_eq!(parse_net_outputs("NDI,SRT"), None);
        assert_eq!(parse_net_outputs("1"), None);
    }

    /// The network output starts and stops through the API, ticked by the
    /// function itself, and the XML says what is sending.
    #[test]
    fn the_network_output_starts_and_stops_through_the_api() {
        let mut project = Project::blank();
        project.ndi_out.name = format!("LiveCraft api test {}", std::process::id());
        let engine = Engine::start(project);
        // Nothing ticked and nothing named: it says what to do.
        assert!(engine.call("StartNetOutput", &Args::new()).is_err());
        // A name it does not know is refused, and ticks nothing.
        assert!(engine.call("StartNetOutput", &Args::new().value("NDI,FOO")).is_err());
        assert!(!engine.state.lock().unwrap().project.ndi_out.enabled);
        assert!(engine.xml_state().contains(r#"<netOutput ndi="False" omt="False">False</netOutput>"#));
        if crate::netvideo::Net::Ndi.available().is_err() {
            eprintln!("skipped the start: no NDI runtime on this computer");
            engine.shutdown();
            return;
        }
        engine.call("StartNetOutput", &Args::new().value("NDI")).unwrap();
        assert!(engine.state.lock().unwrap().project.ndi_out.enabled, "ticked by the function");
        assert!(!engine.state.lock().unwrap().project.omt_out.enabled, "OMT left as it was");
        assert!(engine.is_net());
        assert!(engine.xml_state().contains(r#"<netOutput ndi="True" omt="False">True</netOutput>"#));
        engine.call("StopNetOutput", &Args::new()).unwrap();
        assert!(!engine.is_net());
        assert!(engine.xml_state().contains(r#"<netOutput ndi="False" omt="False">False</netOutput>"#));
        // The toggle starts what is now ticked, then stops it.
        engine.call("StartStopNetOutput", &Args::new()).unwrap();
        assert!(engine.is_net());
        engine.call("StartStopNetOutput", &Args::new()).unwrap();
        assert!(!engine.is_net());
        engine.shutdown();
    }

    /// A recording whose encoder will not open, as h264_nvenc on a driver
    /// too old for the FFmpeg build, leaves no empty file, and its reason stays
    /// readable in the API until recording starts again.
    #[test]
    fn a_recording_whose_encoder_will_not_open_leaves_no_empty_file_and_says_why() {
        use crate::output::{Encoder, Spec, Target};
        if !have_ffmpeg() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("livecraft-failed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("failed.mp4");
        // libx264 refuses an odd size when it opens, after ffmpeg has made the
        // file: the same order as an NVENC driver that is too old.
        let (w, h) = (161, 91);
        let spec = Spec {
            label: "test".into(),
            target: Target::File { path: path.to_string_lossy().into(), split_minutes: 0 },
            codec: "libx264".into(),
            w,
            h,
            fps: 25,
            every: 1,
            kbps: 1000,
            quality: None,
            audio_kbps: 64,
            audio: crate::model::AudioPick::MASTER,
        };
        let engine = Engine::start(Project::blank());
        let encoder = Encoder::start(spec).unwrap();
        let picture = std::sync::Arc::new(crate::frame::Frame::new(w, h));
        let gave_up = Instant::now() + Duration::from_secs(15);
        while encoder.failure().is_none() {
            assert!(Instant::now() < gave_up, "the encoder never failed");
            let now = crate::clock::now();
            encoder.push_video(picture.clone(), now);
            encoder.push_audio(vec![0i16; 2 * 960], now);
            thread::sleep(Duration::from_millis(40));
        }
        assert!(path.exists(), "ffmpeg made the file before failing, as reported");
        engine.outputs.add(List::Recorders, Feed::Program, encoder);
        engine.check_outputs();
        // It is finished on its own thread, once ffmpeg has exited, and said
        // from another.
        let removed_by = Instant::now() + Duration::from_secs(10);
        while path.exists() || engine.output_failure.lock().unwrap().is_none() {
            assert!(Instant::now() < removed_by, "the empty file is still there, or nothing was said");
            thread::sleep(Duration::from_millis(50));
        }
        let said = engine.output_failure.lock().unwrap().clone().unwrap_or_default();
        assert!(said.contains("divisible by 2"), "ffmpeg's reason is kept: {said}");
        assert!(engine.output_error.lock().unwrap().is_some(), "the window is told");
        let xml = engine.xml_state();
        assert!(xml.contains("<outputError>") && xml.contains("divisible by 2"), "{xml}");
        // Starting again clears it, whatever then happens.
        let _ = engine.start_recording(&dir.to_string_lossy());
        engine.stop_recording();
        assert!(engine.output_failure.lock().unwrap().is_none());
        assert!(engine.xml_state().contains("<outputError></outputError>"));
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stopped recording whose picture or sound never comes, as when a loop
    /// is stuck, is left to reach its end for a second, then finished padded
    /// rather than left open; closing the program waits for its file.
    #[test]
    fn a_recording_that_never_reaches_its_end_is_finished_after_a_second() {
        let engine = Engine::start(Project::blank());
        // Its process never ends by itself: finishing it waits this long.
        let patience = Duration::from_secs(2);
        let stopped = Instant::now();
        engine.outputs.lock().ending.end([(crate::output::never_ending(), None)], patience);
        engine.finish_ended();
        assert_eq!(engine.outputs.lock().ending.list.len(), 1, "finished before its end");
        // Both loops hand it on once the second is up.
        while !engine.outputs.lock().ending.list.is_empty() {
            assert!(stopped.elapsed() < END_WAIT * 2, "still open after {:?}", stopped.elapsed());
            thread::sleep(Duration::from_millis(10));
        }
        assert!(stopped.elapsed() >= END_WAIT);
        assert_eq!(engine.outputs.lock().ending.finishing.len(), 1);
        let handed = Instant::now();
        engine.shutdown();
        let waited = handed.elapsed();
        assert!(waited >= patience - Duration::from_millis(300), "closing waited only {waited:?} for it");
    }

    fn program_spec() -> Spec {
        Spec {
            label: String::new(),
            target: Target::File {
                path: std::env::temp_dir().join("lc-pipe-test.mkv").to_string_lossy().into_owned(),
                split_minutes: 0,
            },
            codec: "libx264".into(),
            w: 640,
            h: 360,
            fps: 30,
            every: 1,
            kbps: 1000,
            quality: None,
            audio_kbps: 128,
            audio: AudioPick::MASTER,
        }
    }

    /// The tests that start a real encoder skip without ffmpeg, as on the CI runners.
    fn have_ffmpeg() -> bool {
        let found = std::process::Command::new(crate::ffmpeg::program("ffmpeg"))
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !found {
            eprintln!("ignoré : pas de ffmpeg");
        }
        found
    }

    /// Composing on the processor, the picture loop would pay for the NV12
    /// conversion that ffmpeg pays for otherwise: the pipe is RGBA then.
    #[test]
    fn an_encoder_started_while_composing_on_the_processor_gets_rgba() {
        if !have_ffmpeg() {
            return;
        }
        let enc = Encoder::start_program(program_spec(), false).unwrap();
        assert!(!enc.takes_nv12());
        enc.finish(Duration::from_secs(2));
        let enc = Encoder::start_program(program_spec(), true).unwrap();
        assert!(enc.takes_nv12());
        enc.finish(Duration::from_secs(2));
    }

    /// An output started again in software keeps the pipe the ended one had.
    #[test]
    fn a_restarted_program_output_keeps_its_pipe() {
        if !have_ffmpeg() {
            return;
        }
        for card in [true, false] {
            let enc = start_again(program_spec(), true, card).unwrap();
            assert_eq!(enc.takes_nv12(), card);
            enc.finish(Duration::from_secs(2));
        }
        let enc = start_again(program_spec(), false, true).unwrap();
        assert!(!enc.takes_nv12(), "only the program's own outputs take NV12");
        enc.finish(Duration::from_secs(2));
    }

    /// A stream's software replacement stands for the same destination group,
    /// or a later drop would bring back another group.
    #[test]
    fn a_software_replacement_keeps_the_destination_group() {
        if !have_ffmpeg() {
            return;
        }
        let ended = crate::output::tests::hardware_ended(1, program_spec());
        let (replacement, _) = try_software(&ended, true).expect("the card's encoder was at fault");
        assert_eq!(replacement.slot, 1);
        replacement.finish(Duration::from_secs(2));
        ended.finish(Duration::from_secs(1));
    }

    /// A stream's software replacement is made at the size and rate of the
    /// output it stands for, not the project's.
    #[test]
    fn a_software_replacement_keeps_the_size_and_rate() {
        if !have_ffmpeg() {
            return;
        }
        let own = Spec { w: 320, h: 180, every: 2, fps: 15, ..program_spec() };
        let ended = crate::output::tests::hardware_ended(1, own);
        let (replacement, _) = try_software(&ended, true).expect("the card's encoder was at fault");
        assert_eq!(replacement.size(), (320, 180));
        let taken: Vec<bool> = (0..4).map(|_| replacement.due()).collect();
        assert_eq!(taken, [true, false, true, false], "half the rate");
        replacement.finish(Duration::from_secs(2));
        ended.finish(Duration::from_secs(1));
    }

    /// The picture loop only finds an output that failed: what follows, here
    /// a restart in software, runs on a thread of its own. `check_outputs`
    /// used to start the new ffmpeg itself, with the lists locked, holding up
    /// the picture and sound loops; here the window's message is held
    /// meanwhile, which a `check_outputs` doing that work would wait on.
    #[test]
    fn a_hardware_fallback_runs_off_the_picture_loop() {
        if !have_ffmpeg() {
            return;
        }
        let engine = Engine::start(Project::blank());
        let ended = crate::output::tests::hardware_ended(1, program_spec());
        let id = ended.id();
        engine.outputs.add(List::Streamers, Feed::Program, ended);
        let message = engine.output_error.lock().unwrap();
        let (done, checked) = std::sync::mpsc::channel();
        let checker = engine.clone();
        thread::spawn(move || {
            checker.check_outputs();
            done.send(()).unwrap();
        });
        assert!(
            checked.recv_timeout(Duration::from_secs(30)).is_ok(),
            "check_outputs waited for the restart"
        );
        assert_eq!(engine.stream_state(), StreamState::Streaming, "still counted while it restarts");
        drop(message);
        // The replacement stands for the same group, fed from then on.
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let running: Vec<(u64, String, usize)> = engine
                .outputs
                .read(|l| l.encoders(List::Streamers).map(|e| (e.id(), e.codec.clone(), e.slot)).collect());
            if let [(new, codec, slot)] = &running[..] {
                assert!(*new != id && codec == crate::hwenc::SOFTWARE && *slot == 1, "{running:?}");
                break;
            }
            assert!(Instant::now() < until, "no replacement: {running:?}");
            thread::sleep(Duration::from_millis(20));
        }
        engine.shutdown();
    }

    /// A picture is handed to the encoder it was made for, found by its
    /// number: an output stopped between the moment the encoders due are read
    /// and the moment their pictures are handed over takes none, and none goes
    /// to the output then standing at its place, as when the SRT routes were
    /// read first and their encoders found again by position.
    #[test]
    fn a_picture_follows_its_encoder_when_the_list_changes_meanwhile() {
        if !have_ffmpeg() {
            return;
        }
        let outputs = Outputs::default();
        let small = Spec { w: 64, h: 36, ..program_spec() };
        for input in [1, 2] {
            let encoder = Encoder::start(small.clone()).unwrap();
            outputs.add(List::Srt, Feed::Route(Route::Input(input)), encoder);
        }
        let mut due = Vec::new();
        outputs.due(&mut due);
        assert_eq!(due.len(), 2);
        let gone = outputs.lock().entries(List::Srt).remove(0).encoder;
        let mut made: Vec<(u64, Made)> =
            due.iter().map(|d| (d.id, Made::Rgba(Arc::new(Frame::new(d.size.0, d.size.1))))).collect();
        outputs.hand_over(&mut made, crate::clock::now());
        assert_eq!(gone.sent.load(Ordering::Relaxed), 0);
        let left: Vec<u64> =
            outputs.read(|l| l.encoders(List::Srt).map(|e| e.sent.load(Ordering::Relaxed)).collect());
        assert_eq!(left, [1], "one picture, its own");
        gone.finish(Duration::from_secs(2));
        for e in outputs.lock().take(List::Srt) {
            e.encoder.finish(Duration::from_secs(2));
        }
    }

    /// The pipe follows what composes the program when the encoder starts.
    #[test]
    fn the_pipe_follows_the_compositor() {
        let engine = Engine::start(Project::blank());
        for (by, card) in [
            (Compositor::Starting, false),
            (Compositor::Cpu("off".into()), false),
            (Compositor::Gpu("card".into()), true),
        ] {
            *engine.compositor.lock().unwrap() = by;
            assert_eq!(engine.on_card(), card);
        }
        engine.shutdown();
    }

    /// A recording that is ending still takes NV12 made on the card.
    #[test]
    fn an_ending_nv12_encoder_still_has_nv12_made() {
        if !have_ffmpeg() {
            return;
        }
        let engine = Engine::start(Project::blank());
        assert!(engine.outputs.nv12_sizes().is_empty());
        let enc = Encoder::start_program(program_spec(), true).unwrap();
        engine.outputs.lock().ending.end([(enc, None)], Duration::from_secs(5));
        assert_eq!(engine.outputs.nv12_sizes(), vec![(640, 360)]);
        engine.shutdown();
    }

    use std::process::Command;

    fn destination(size: &str, rate_div: u32, kbps: u32, shared: bool) -> StreamCfg {
        StreamCfg {
            enabled: true,
            url: "rtmp://a/live".into(),
            shared,
            kbps,
            size: size.into(),
            rate_div,
            codec: "libx264".into(),
            ..StreamCfg::default()
        }
    }

    /// Destinations whose settings come out the same share one encoder, the
    /// ones marked as sharing destination 1's included, wherever they stand.
    #[test]
    fn stream_destinations_of_the_same_settings_share_one_encoder() {
        let project = (1920, 1080, 50);
        let groups = |list: &[StreamCfg]| -> Vec<Vec<usize>> {
            setup_groups(list, project).into_iter().map(|(_, members)| members).collect()
        };
        // Marked as sharing: destination 1's size and rate go with its quality.
        let marked = [destination("720p", 2, 4000, true), destination("", 1, 9000, true)];
        assert_eq!(groups(&marked), vec![vec![0, 1]]);
        // Not marked, but the same size, rate and bitrate: still one encode.
        let alike = [destination("720p", 2, 4000, true), destination("720p", 2, 4000, false)];
        assert_eq!(groups(&alike), vec![vec![0, 1]]);
        // A destination of its own size is its own encode, and a third that
        // matches it joins it rather than the first.
        let apart = [
            destination("", 1, 6000, true),
            destination("720p", 2, 4000, false),
            destination("720p", 2, 4000, false),
            destination("720p", 1, 4000, false),
        ];
        assert_eq!(groups(&apart), vec![vec![0], vec![1, 2], vec![3]]);
        let formats: Vec<Format> = setup_groups(&apart, project).into_iter().map(|(q, _)| q.format).collect();
        assert_eq!(
            formats,
            vec![
                Format { w: 1920, h: 1080, fps: 50, every: 1 },
                Format { w: 1280, h: 720, fps: 25, every: 2 },
                Format { w: 1280, h: 720, fps: 50, every: 1 },
            ]
        );
    }

    /// "Automatic" that comes to libx264 shares with an explicit libx264.
    #[test]
    fn automatic_shares_an_encode_with_the_encoder_it_resolves_to() {
        let project = (1920, 1080, 50);
        let mut auto = destination("", 1, 6000, false);
        auto.codec = crate::hwenc::AUTO.into();
        let list = [destination("", 1, 6000, true), auto, destination("", 1, 6000, false)];
        let groups = |resolved: &'static str| -> Vec<Vec<usize>> {
            let said = |c: &str| if c == crate::hwenc::AUTO { resolved.to_string() } else { c.to_string() };
            setup_groups_with(&list, project, said).into_iter().map(|(_, m)| m).collect()
        };
        assert_eq!(groups("libx264"), vec![vec![0, 1, 2]]);
        assert_eq!(groups("h264_nvenc"), vec![vec![0, 2], vec![1]]);
    }

    /// Without the card an output keeps the project's size, and takes its
    /// division of the rate all the same.
    #[test]
    fn without_the_card_outputs_keep_the_projects_size_and_their_rate() {
        let mut project = Project::blank();
        (project.out_w, project.out_h, project.fps) = (1920, 1080, 50);
        let engine = Engine::start(project);
        let deadline = Instant::now() + Duration::from_secs(10);
        while *engine.compositor.lock().unwrap() == Compositor::Starting {
            assert!(Instant::now() < deadline, "the mixer never chose");
            thread::sleep(Duration::from_millis(20));
        }
        // Set at once before it is read: the mixer says its compositor only
        // when that changes.
        *engine.compositor.lock().unwrap() = Compositor::Gpu("a card".into());
        assert_eq!(engine.made_as("720p", 2), Format { w: 1280, h: 720, fps: 25, every: 2 });
        // On the card a plain recording keeps its own size; the three the card
        // does not scale (editing profile, SRT, one file per input) stay at
        // the project's, with their division of the rate.
        let mut rec = RecordCfg { size: "720p".into(), rate_div: 2, ..RecordCfg::default() };
        assert_eq!(engine.recording_made_as(&rec), Format { w: 1280, h: 720, fps: 25, every: 2 });
        rec.profile = crate::model::EDITING_PROFILES[0].id.into();
        assert!(rec.editing().is_some());
        assert_eq!(engine.recording_made_as(&rec), Format { w: 1920, h: 1080, fps: 25, every: 2 });
        assert_eq!(engine.made_at_project_size(2), Format { w: 1920, h: 1080, fps: 25, every: 2 });
        *engine.compositor.lock().unwrap() = Compositor::Cpu("no card".into());
        assert_eq!(engine.made_as("720p", 2), Format { w: 1920, h: 1080, fps: 25, every: 2 });
        assert_eq!(engine.made_as("720p", 1), Format { w: 1920, h: 1080, fps: 50, every: 1 });
        *engine.compositor.lock().unwrap() = Compositor::Starting;
        assert_eq!(engine.made_as("360p", 1), Format { w: 1920, h: 1080, fps: 50, every: 1 });
        engine.shutdown();
    }

    fn probe(path: &str) -> (usize, usize, String, u64) {
        let out = Command::new(crate::ffmpeg::program("ffprobe"))
            .args(["-v", "error", "-select_streams", "v:0", "-count_packets"])
            // The rate the stream is made at: the average also counts a
            // first picture held a little longer to start with its sound.
            .args(["-show_entries", "stream=width,height,r_frame_rate,nb_read_packets", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .expect("ffprobe");
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let f: Vec<&str> = text.split(',').collect();
        assert_eq!(f.len(), 4, "ffprobe said {text:?}");
        (f[0].parse().unwrap(), f[1].parse().unwrap(), f[2].to_string(), f[3].parse().unwrap())
    }

    /// From a 1080p50 project, a recording at the project's size and another
    /// at 720p and half the rate (what a stream at 720p/25 is made as) are
    /// fed through the real loops and come out, each at its own size and rate.
    /// A real-time encode, so left out of the plain run: the sums it rests on
    /// are checked at once in `outsize.rs` and `output.rs`.
    #[test]
    #[ignore = "needs FFmpeg and about 6 s"]
    fn outputs_come_out_at_their_own_sizes_and_rates() {
        if crate::ffmpeg::located().is_none() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let dir = std::env::temp_dir().join(format!("livecraft-own-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut project = Project::blank();
        (project.out_w, project.out_h, project.fps) = (1920, 1080, 50);
        for (n, (size, div)) in [("", 1), ("720p", 2)].into_iter().enumerate() {
            let r = &mut project.records[n];
            (r.enabled, r.codec, r.video_kbps) = (true, "libx264".into(), 3000);
            (r.size, r.rate_div, r.folder) = (size.into(), div, dir.to_string_lossy().into_owned());
        }
        let engine = Engine::start(project);
        // Its own size is made on the card; without one it is the project's.
        let deadline = Instant::now() + Duration::from_secs(10);
        while *engine.compositor.lock().unwrap() == Compositor::Starting {
            assert!(Instant::now() < deadline, "the mixer never chose");
            thread::sleep(Duration::from_millis(20));
        }
        let small_size = match *engine.compositor.lock().unwrap() {
            Compositor::Gpu(_) => (1280, 720),
            _ => (1920, 1080),
        };
        let first = engine.start_recording(&dir.to_string_lossy()).expect("recording starts");
        thread::sleep(Duration::from_secs(6));
        // What LiveCraft handed to each encoder: pushes taken into its queue
        // and those refused for a full one. Both count the pictures its loop
        // gave it, whatever the encoder's speed.
        let handed: Vec<u64> = engine.outputs.read(|l| {
            l.encoders(List::Recorders)
                .map(|e| e.sent.load(Ordering::Relaxed) + e.dropped.load(Ordering::Relaxed))
                .collect()
        });
        engine.shutdown();
        let second = first.replace("-1.mp4", "-2.mp4");
        let (full, small) = (probe(&first), probe(&second));
        assert_eq!((full.0, full.1, full.2.as_str()), (1920, 1080, "50/1"), "{full:?}");
        assert_eq!((small.0, small.1, small.2.as_str()), (small_size.0, small_size.1, "25/1"), "{small:?}");
        // Dropping evenly: of the ticks fed, the 25 fps output took every
        // second one. The two counts are read a moment apart, so a tick or
        // two may fall between them.
        assert_eq!(handed.len(), 2);
        assert!(handed[0] >= 50 * 4, "{} pictures handed in about 6 s at 50", handed[0]);
        let ratio = handed[0] as f64 / handed[1] as f64;
        assert!((1.95..2.05).contains(&ratio), "handed {} and {}", handed[0], handed[1]);
        // Load-proof: both files have pictures, and the 25 fps one is no
        // longer than what it was handed, give or take the second of repeats
        // that fills a stall. Not the encoder's speed.
        assert!(full.3 > 0 && small.3 > 0, "{} and {} pictures in the files", full.3, small.3);
        assert!(small.3 <= handed[1] + 25, "{} pictures in the file, {} handed", small.3, handed[1]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// How long a test waits for something other threads or ffmpeg do: the
    /// limit of a failure, not an expected time (the same as `LIMIT` in
    /// `ui/tests.rs`). A wait ends the moment its condition holds.
    const LIMIT: Duration = Duration::from_secs(30);

    #[test]
    fn restarts_wait_2_then_5_then_10_seconds_for_ever() {
        let secs: Vec<u64> = (1..=6).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(secs, [2, 5, 10, 10, 10, 10]);
        assert_eq!(backoff(0), backoff(1), "no restart numbered 0");
        assert_eq!(backoff(u32::MAX).as_secs(), 10);
    }

    fn wished(slots: usize) -> StreamWish {
        let mut w = StreamWish { wanted: true, ..Default::default() };
        for n in 0..slots {
            w.slots.insert(n, Slot { since: Some(Instant::now()), ..Slot::default() });
        }
        w
    }

    #[test]
    fn a_lost_stream_is_retried_on_the_schedule_until_it_holds() {
        let mut w = wished(1);
        assert_eq!(w.state(), StreamState::Streaming);
        let t0 = Instant::now();
        let (n, wait) = w.lost(0, t0);
        assert_eq!((n, wait.as_secs()), (1, 2));
        assert_eq!(w.state(), StreamState::Reconnecting(1));
        assert!(w.due(t0 + Duration::from_millis(1900)).is_empty(), "not before the wait is over");
        assert_eq!(w.due(t0 + Duration::from_secs(2)), [(0, 1)]);
        assert!(w.due(t0 + Duration::from_secs(60)).is_empty(), "being tried, not tried twice");
        assert_eq!(w.state(), StreamState::Reconnecting(1));
        // The attempt starts an encoder that dies at once: the next wait is longer.
        w.slots.get_mut(&0).unwrap().trying = false;
        w.slots.get_mut(&0).unwrap().since = Some(t0 + Duration::from_secs(2));
        let (n, wait) = w.lost(0, t0 + Duration::from_secs(3));
        assert_eq!((n, wait.as_secs()), (2, 5));
        let (n, wait) = w.lost(0, t0 + Duration::from_secs(9));
        assert_eq!((n, wait.as_secs()), (3, 10));
        let (n, wait) = w.lost(0, t0 + Duration::from_secs(20));
        assert_eq!((n, wait.as_secs()), (4, 10));
    }

    #[test]
    fn a_connection_that_held_starts_the_waits_again() {
        let mut w = wished(1);
        let t0 = Instant::now();
        w.slots.get_mut(&0).unwrap().attempt = 5;
        w.slots.get_mut(&0).unwrap().since = Some(t0);
        let (n, wait) = w.lost(0, t0 + STABLE);
        assert_eq!((n, wait.as_secs()), (1, 2));
        w.slots.get_mut(&0).unwrap().since = Some(t0);
        let (n, _) = w.lost(0, t0 + STABLE - Duration::from_secs(1));
        assert_eq!(n, 2, "not held long enough");
    }

    #[test]
    fn stopping_clears_the_wish_and_nothing_is_due() {
        let mut w = wished(2);
        let t0 = Instant::now();
        w.lost(1, t0);
        assert_eq!(w.state(), StreamState::Reconnecting(1));
        w = StreamWish::default();
        assert_eq!(w.state(), StreamState::Off);
        assert!(w.due(t0 + Duration::from_secs(99)).is_empty());
    }

    #[test]
    fn one_group_down_is_enough_to_show_reconnecting() {
        let mut w = wished(2);
        w.lost(1, Instant::now());
        assert_eq!(w.state(), StreamState::Reconnecting(1));
    }

    #[test]
    fn the_api_keeps_streaming_true_while_wanted() {
        assert_eq!(
            StreamState::Reconnecting(3).xml(),
            "<streaming>True</streaming><streamingState>reconnecting</streamingState>\
             <streamingAttempt>3</streamingAttempt>"
        );
        assert!(
            StreamState::Streaming.xml().starts_with("<streaming>True</streaming><streamingState>streaming<")
        );
        assert!(StreamState::Off.xml().starts_with("<streaming>False</streaming><streamingState>off<"));
    }

    /// A stream address left whole in an error, with a key other than the
    /// one set now, is hidden in the API as on screen.
    #[test]
    fn the_api_hides_a_key_inside_a_stream_address() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false)]);
        *engine.output_failure.lock().unwrap() =
            Some("Streaming stopped: rtmp://host1.example.com/app/oldkey: Connection refused, key1".into());
        let xml = engine.xml_state();
        assert!(!xml.contains("oldkey") && !xml.contains("key1"), "{xml}");
        assert!(xml.contains("rtmp://host1.example.com/app/••••"), "{xml}");
        engine.shutdown();
    }

    #[test]
    fn keys_and_addresses_are_hidden_in_what_is_logged() {
        let keys = vec!["sekrit".to_string(), String::new()];
        let said = mask_keys("tcp://x failed for sekrit", &keys);
        assert_eq!(said, "tcp://x failed for ••••");
        let said = mask_keys("rtmp://live.example.com/app/abc123?token=9: Connection refused", &[]);
        assert!(!said.contains("abc123") && said.contains("rtmp://live.example.com/app/"), "{said}");
        let plain = "rtmp://127.0.0.1:1935/live";
        assert_eq!(mask_keys(plain, &[]), plain, "no key in it");
    }

    /// With characters an address, and tee, each give a meaning to.
    const PASSPHRASE: &str = "Sup/er|Secret &1";
    const STREAM_ID: &str = "publish:Studio/A?token=Zed";

    fn srt_dest(url: &str) -> StreamCfg {
        StreamCfg {
            enabled: true,
            url: url.into(),
            key: STREAM_ID.into(),
            passphrase: PASSPHRASE.into(),
            codec: "libx264".into(),
            ..StreamCfg::default()
        }
    }

    /// Fails if `text` holds the passphrase or the stream id of `srt_dest`, in
    /// any letter case, as they are or percent-encoded.
    fn assert_no_srt_secret(text: &str) {
        let once = text.to_lowercase();
        let decoded = crate::api::percent_decode(&once.replace('+', "%2B")).to_lowercase();
        for said in [&once, &decoded] {
            for part in ["sup/er", "secret", "studio", "zed"] {
                assert!(!said.contains(part), "{part} in {text}");
            }
        }
    }

    /// What ffmpeg says of an SRT address it cannot use reaches the operator,
    /// the API and the log without its secrets, also once the destination was
    /// edited, and so do those of a point-to-point output.
    #[test]
    fn an_srt_address_is_said_without_its_secrets() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [srt_dest("srt://h:9000?latency=200")]);
        running(&engine);
        let url = engine.stream_groups().unwrap().0[0].urls[0].clone();
        let encoded = url.split_once("passphrase=").unwrap().1.to_string();
        set_streams(&engine, [dest(1, false)]);
        for said in [
            format!("[out#0/mpegts @ 0] Error opening output {url}: Invalid argument"),
            format!("Invalid argument for {PASSPHRASE} and {}", STREAM_ID.to_uppercase()),
            format!("Invalid argument: {} {}", encoded.to_lowercase(), encoded.to_uppercase()),
        ] {
            let mut wish = engine.stream_wish.lock().unwrap();
            wish.wanted = true;
            let group = wish.slots.values().next().and_then(|s| s.group.clone());
            drop(wish);
            let (shown, gave_up) = engine.stream_lost(0, &said);
            assert!(gave_up && shown.contains("Invalid argument"), "{shown}");
            assert_no_srt_secret(&shown);
            let xml = engine.xml_state();
            assert!(xml.contains("Invalid argument"), "{xml}");
            assert_no_srt_secret(&xml);
            let slot = Slot { since: Some(Instant::now()), group, ..Slot::default() };
            engine.stream_wish.lock().unwrap().slots.insert(0, slot);
        }
        engine.state.lock().unwrap().project.srt[0].url = url.clone();
        *engine.output_failure.lock().unwrap() = Some(format!("SRT stopped: {url}: {PASSPHRASE}"));
        assert_no_srt_secret(&engine.xml_state());
        engine.shutdown();
    }

    /// The whole of what a real failing SRT stream writes, read from outside:
    /// the program's own log, the message shown, and the API's state.
    #[test]
    fn a_failing_srt_stream_does_not_give_itself_away() {
        const INSIDE: &str = "LIVECRAFT_TEST_SRT_LOG";
        if std::env::var_os(INSIDE).is_some() {
            return fail_srt_streams();
        }
        if !crate::ffmpeg::capabilities().srt {
            eprintln!("skipped: no ffmpeg with SRT");
            return;
        }
        let name = "outputs::reconnect_tests::a_failing_srt_stream_does_not_give_itself_away";
        let ran = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(INSIDE, "1")
            .output()
            .unwrap();
        let text = [ran.stdout, ran.stderr].map(|b| String::from_utf8_lossy(&b).into_owned()).join("\n");
        assert!(ran.status.success(), "{text}");
        // Not silent by accident: each way of failing left its words.
        for said in ["stream: lost (", "stream: lost for good (", "<outputError>", "srt://127.0.0.1"] {
            assert!(text.contains(said), "{said} not in {text}");
        }
        assert_no_srt_secret(&text);
    }

    /// Two real SRT streams: one nobody answers, which reconnects, and one
    /// whose address has no port, which is given up on.
    fn fail_srt_streams() {
        let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = nobody.local_addr().unwrap().port();
        for (url, lasting) in [(format!("srt://127.0.0.1:{port}"), false), ("srt://127.0.0.1".into(), true)] {
            let engine = Engine::start(Project::blank());
            set_streams(&engine, [srt_dest(&url)]);
            engine.start_streaming().unwrap();
            let ended = wait_for(LIMIT, || match engine.stream_state() {
                StreamState::Off => lasting,
                StreamState::Reconnecting(_) => !lasting,
                StreamState::Streaming => false,
            });
            assert!(ended.is_some(), "{url}: {:?}", engine.stream_state());
            let shown = wait_for(LIMIT, || engine.output_error.lock().unwrap().is_some());
            assert!(shown.is_some(), "{url}: nothing was said");
            println!("shown: {:?}", engine.output_error.lock().unwrap());
            println!("state: {}", engine.xml_state());
            engine.shutdown();
        }
    }

    /// An SRT destination shares the encode of an RTMP one of the same
    /// settings, and one that cannot work is refused before anything starts.
    #[test]
    fn an_srt_destination_joins_the_group_of_its_settings() {
        let engine = Engine::start(Project::blank());
        let mut srt = srt_dest("srt://h:9000");
        set_streams(&engine, [dest(1, false), srt.clone()]);
        let (groups, count) = engine.stream_groups().unwrap();
        assert_eq!((groups.len(), count), (1, 2));
        assert_eq!(
            groups[0].urls,
            [
                "rtmp://host1.example.com/app/key1",
                "srt://h:9000?streamid=publish%3AStudio%2FA%3Ftoken%3DZed&passphrase=Sup%2Fer%7CSecret%20%261"
            ]
        );
        assert_eq!(groups[0].keys, ["key1", STREAM_ID, PASSPHRASE]);
        srt.passphrase = "Zshort".into();
        set_streams(&engine, [dest(1, false), StreamCfg::default(), srt]);
        let why = engine.start_streaming().unwrap_err();
        assert_eq!(why, t!("outputs.srt_passphrase_length", n = 3));
        assert!(!engine.is_streaming());
        engine.shutdown();
    }

    #[test]
    fn the_xml_state_of_an_engine_follows_the_wish() {
        let engine = Engine::start(Project::blank());
        assert!(
            engine.xml_state().contains("<streaming>False</streaming><streamingState>off</streamingState>")
        );
        engine.stream_wish.lock().unwrap().wanted = true;
        engine
            .stream_wish
            .lock()
            .unwrap()
            .slots
            .insert(0, Slot { attempt: 2, trying: true, ..Slot::default() });
        let x = engine.xml_state();
        assert!(
            x.contains("<streaming>True</streaming><streamingState>reconnecting</streamingState>"),
            "{x}"
        );
        assert!(x.contains("<streamingAttempt>2</streamingAttempt>"));
        assert_eq!(top_level(&x, "streaming").as_deref(), Some("True"), "{x}");
        engine.stop_streaming();
        assert!(!engine.is_streaming());
        assert_eq!(top_level(&engine.xml_state(), "streaming").as_deref(), Some("False"));
        engine.shutdown();
    }

    /// The text of the first element called `name` directly inside the root,
    /// as a controller reading the API sees it. `None` if it holds elements.
    fn top_level(xml: &str, name: &str) -> Option<String> {
        let mut depth = 0usize;
        let mut rest = xml;
        while let Some(at) = rest.find('<') {
            let end = rest[at..].find('>')? + at;
            let tag = &rest[at + 1..end];
            let after = &rest[end + 1..];
            if tag.starts_with('/') {
                depth -= 1;
            } else if !tag.ends_with('/') {
                depth += 1;
                let tag_name = tag.split_whitespace().next().unwrap_or("");
                if depth == 2 && tag_name == name {
                    let text_end = after.find('<')?;
                    let close = format!("</{name}>");
                    return after[text_end..].starts_with(&close).then(|| after[..text_end].to_string());
                }
            }
            rest = after;
        }
        None
    }

    fn dest(n: u32, own_quality: bool) -> StreamCfg {
        StreamCfg {
            enabled: true,
            url: format!("rtmp://host{n}.example.com/app"),
            key: format!("key{n}"),
            shared: !own_quality,
            kbps: 1000 * n,
            ..StreamCfg::default()
        }
    }

    /// The first destinations of the project; the others are unticked.
    fn set_streams<const N: usize>(engine: &Engine, list: [StreamCfg; N]) {
        let mut s = engine.state.lock().unwrap();
        s.project.streams.iter_mut().for_each(|d| *d = StreamCfg::default());
        for (slot, cfg) in list.into_iter().enumerate() {
            s.project.streams[slot] = cfg;
        }
    }

    /// Notes the running groups in the wish, as `start_streaming` does.
    fn running(engine: &Engine) {
        let (groups, _) = engine.stream_groups().unwrap();
        let mut wish = engine.stream_wish.lock().unwrap();
        wish.wanted = true;
        wish.slots = groups
            .into_iter()
            .map(|g| (g.slot, Slot { since: Some(Instant::now()), group: Some(g), ..Slot::default() }))
            .collect();
    }

    fn restarted(engine: &Engine, slot: usize) -> Option<(Vec<String>, u32)> {
        let wish = engine.stream_wish.lock().unwrap();
        wish.slots.get(&slot).and_then(|s| s.group.as_ref()).map(|g| (g.urls.clone(), g.kbps))
    }

    /// What a group is made as, as the wish keeps it for a restart.
    fn made(engine: &Engine, slot: usize) -> Option<Format> {
        let wish = engine.stream_wish.lock().unwrap();
        wish.slots.get(&slot).and_then(|s| s.group.as_ref()).map(|g| g.format)
    }

    /// The groups are made of resolved settings, each carrying the slot and
    /// keys of its first destination: two sizes are two slots, destinations
    /// that come out the same are one, and a restart brings a group back at
    /// its own size and rate, whatever the project says by then.
    #[test]
    fn stream_groups_carry_their_own_size_slot_and_keys() {
        let mut project = Project::blank();
        (project.out_w, project.out_h, project.fps) = (1920, 1080, 50);
        let engine = Engine::start(project);
        let deadline = Instant::now() + Duration::from_secs(10);
        while *engine.compositor.lock().unwrap() == Compositor::Starting {
            assert!(Instant::now() < deadline, "the mixer never chose");
            thread::sleep(Duration::from_millis(20));
        }
        *engine.compositor.lock().unwrap() = Compositor::Gpu("a card".into());
        let sized = |n: u32, size: &str, rate_div: u32| StreamCfg {
            size: size.into(),
            rate_div,
            kbps: 4000,
            codec: "libx264".into(),
            ..dest(n, true)
        };
        // 1 and 3 come out the same (not marked as sharing); 2 is smaller.
        set_streams(&engine, [sized(1, "", 1), sized(2, "720p", 2), sized(3, "", 1)]);
        let (groups, count) = engine.stream_groups().unwrap();
        assert_eq!(count, 3);
        assert_eq!(groups.iter().map(|g| g.slot).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(groups[0].keys, vec!["key1", "key3"]);
        assert_eq!(groups[1].keys, vec!["key2"]);
        running(&engine);
        let small = Format { w: 1280, h: 720, fps: 25, every: 2 };
        assert_eq!(made(&engine, 1), Some(small));
        assert_eq!(made(&engine, 0), Some(Format { w: 1920, h: 1080, fps: 50, every: 1 }));
        // The project and the destination change mid-show: the restart does
        // not follow them.
        {
            let mut s = engine.state.lock().unwrap();
            (s.project.out_w, s.project.out_h, s.project.fps) = (1280, 720, 25);
            s.project.streams[1].size = "360p".into();
        }
        assert_eq!(made(&engine, 1), Some(small), "slot 2 restarts as it was made");
        engine.shutdown();
    }

    /// A group of "automatic" destinations keeps "automatic" in the wish, even
    /// when grouping resolved it, so that a reconnect resolves it again and
    /// follows the rest an early failure gave the hardware encoder.
    #[test]
    fn a_group_of_automatic_destinations_keeps_automatic_in_the_wish() {
        // Grouping resolves "automatic" only once the tries are done, so let
        // them end first: the wish must still say "automatic" after that.
        let until = Instant::now() + Duration::from_secs(120);
        while crate::hwenc::resolved_if_known().is_none() {
            let _ = crate::hwenc::resolve(crate::hwenc::AUTO);
            assert!(Instant::now() < until, "the tries for a hardware encoder did not end");
            thread::sleep(Duration::from_millis(50));
        }
        let engine = Engine::start(Project::blank());
        let auto = |n: u32| StreamCfg { codec: crate::hwenc::AUTO.into(), ..dest(n, true) };
        set_streams(&engine, [auto(1), auto(2)]);
        running(&engine);
        let wish = engine.stream_wish.lock().unwrap();
        let codecs: Vec<String> =
            wish.slots.values().filter_map(|s| s.group.as_ref()).map(|g| g.codec.clone()).collect();
        assert!(!codecs.is_empty());
        assert!(codecs.iter().all(|c| c == crate::hwenc::AUTO), "{codecs:?}");
        drop(wish);
        engine.shutdown();
    }

    #[test]
    fn a_restart_uses_the_destination_it_started_with_when_another_is_unticked() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false), dest(2, true), dest(3, true)]);
        running(&engine);
        let before = restarted(&engine, 2).unwrap();
        assert_eq!(before, (vec!["rtmp://host3.example.com/app/key3".to_string()], 3000));
        // The operator unticks destination 2 mid-show: today's slot 2 is gone.
        engine.state.lock().unwrap().project.streams[1].enabled = false;
        assert!(engine.stream_groups().unwrap().0.iter().all(|g| g.slot != 2));
        assert_eq!(restarted(&engine, 2), Some(before), "destination 3 restarts as itself");
        engine.shutdown();
    }

    #[test]
    fn a_restart_uses_the_destination_it_started_with_when_they_are_reordered_or_edited() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false), dest(2, true), dest(3, true)]);
        running(&engine);
        let second = restarted(&engine, 1).unwrap();
        let third = restarted(&engine, 2).unwrap();
        {
            let mut s = engine.state.lock().unwrap();
            s.project.streams.swap(1, 2);
            s.project.streams[1].kbps = 9;
            s.project.streams[1].key = "newkey".into();
        }
        assert_eq!(restarted(&engine, 1), Some(second));
        assert_eq!(restarted(&engine, 2), Some(third));
        // The key it runs with is still hidden, and the new one too.
        let keys = engine.stream_keys();
        assert!(keys.contains(&"key2".to_string()) && keys.contains(&"newkey".to_string()));
        engine.shutdown();
    }

    #[test]
    fn a_shared_group_restarts_with_all_its_destinations() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false), dest(2, false)]);
        running(&engine);
        engine.state.lock().unwrap().project.streams[1].enabled = false;
        let (urls, kbps) = restarted(&engine, 0).unwrap();
        assert_eq!(urls.len(), 2);
        assert_eq!(kbps, 1000);
        engine.shutdown();
    }

    #[test]
    fn giving_up_on_the_last_group_ends_the_wish_and_on_one_of_two_keeps_the_other() {
        let mut w = wished(2);
        w.give_up(1);
        assert!(w.wanted);
        assert_eq!(w.state(), StreamState::Streaming);
        assert!(w.due(Instant::now() + Duration::from_secs(60)).is_empty());
        w.give_up(0);
        assert!(!w.wanted);
        assert_eq!(w.state(), StreamState::Off);
    }

    #[test]
    fn a_stream_that_is_lost_for_good_is_not_retried() {
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false)]);
        running(&engine);
        let (said, gave_up) =
            engine.stream_lost(0, "rtmp://host1.example.com/app/key1: Server returned 403 Forbidden");
        assert!(gave_up);
        assert!(said.contains("Server returned 403") && !said.contains("key1"), "{said}");
        assert_eq!(engine.stream_state(), StreamState::Off);
        assert!(!engine.is_streaming());
        engine.shutdown();
        // A network loss is retried as before.
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false)]);
        running(&engine);
        let (_, gave_up) = engine.stream_lost(0, "Connection refused");
        assert!(!gave_up);
        assert_eq!(engine.stream_state(), StreamState::Reconnecting(1));
        engine.shutdown();
    }

    #[test]
    fn only_a_stream_given_up_on_stays_said_as_a_failure() {
        // Reconnecting: told once, not kept, so a heal leaves nothing red.
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false)]);
        running(&engine);
        let (said, gave_up) = engine.stream_lost(0, "Connection refused");
        assert!(!gave_up && said.contains("Connection refused"), "{said}");
        assert!(engine.output_failure.lock().unwrap().is_none());
        engine.shutdown();
        // Given up on: kept until something starts again.
        let engine = Engine::start(Project::blank());
        set_streams(&engine, [dest(1, false)]);
        running(&engine);
        let (said, gave_up) = engine.stream_lost(0, "Server returned 403 Forbidden");
        assert!(gave_up);
        assert_eq!(engine.output_failure.lock().unwrap().clone(), Some(said));
        engine.shutdown();
    }
    /// A receiver for one publisher, as a streaming service would be. `None`
    /// when ffmpeg cannot be run, so that the test is skipped.
    fn receiver(port: u16, out: &std::path::Path) -> Option<Child> {
        Command::new("ffmpeg")
            .args(["-y", "-v", "warning", "-listen", "1", "-i"])
            .arg(format!("rtmp://127.0.0.1:{port}/live/test"))
            .args(["-c", "copy", "-flush_packets", "1", "-f", "flv"])
            .arg(out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .ok()
    }

    /// A receiver on a port nothing else holds. A port picked by binding and
    /// letting go can be taken by another test before ffmpeg binds it, so a
    /// receiver that exits at once is tried again on another port.
    fn receiver_on_free_port(out: &std::path::Path) -> Option<(Child, u16)> {
        for _ in 0..5 {
            let port = std::net::TcpListener::bind("127.0.0.1:0").ok()?.local_addr().ok()?.port();
            let mut rx = receiver(port, out)?;
            thread::sleep(Duration::from_millis(500));
            if rx.try_wait().ok()?.is_none() {
                return Some((rx, port));
            }
        }
        None
    }

    /// What is known of a stream that has not arrived, for the failure message.
    fn report(engine: &Engine, file: &std::path::Path) -> String {
        let fed: Vec<(u64, u64)> = engine.outputs.read(|l| {
            l.encoders(List::Streamers)
                .map(|e| (e.sent.load(Ordering::Relaxed), e.audio_sent.load(Ordering::Relaxed)))
                .collect()
        });
        let error = engine.output_error.lock().unwrap().clone();
        let ticks = engine.stats.ticks_per_sec.load(Ordering::Relaxed);
        format!("{} bytes, {:?}, {error:?}, {ticks} ticks/s, fed {fed:?}", size(file), engine.stream_state())
    }

    fn size(p: &std::path::Path) -> u64 {
        std::fs::metadata(p).map_or(0, |m| m.len())
    }

    fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> Option<Duration> {
        let t = Instant::now();
        while t.elapsed() < limit {
            if done() {
                return Some(t.elapsed());
            }
            thread::sleep(Duration::from_millis(50));
        }
        None
    }

    fn streaming_engine(port: u16) -> Arc<Engine> {
        let engine = Engine::start(Project::blank());
        let cfg = StreamCfg {
            enabled: true,
            url: format!("rtmp://127.0.0.1:{port}/live"),
            key: "test".into(),
            kbps: 1000,
            ..StreamCfg::default()
        };
        engine.state.lock().unwrap().project.streams[0] = cfg;
        engine
    }

    /// The receiver is killed and comes back 5 s later: the stream is
    /// published again by itself, and stays wanted throughout.
    /// Run with `cargo test reconnect_tests -- --ignored`.
    #[test]
    #[ignore = "needs FFmpeg and about 15 s"]
    fn a_dropped_stream_republishes_when_the_receiver_returns() {
        let dir = std::env::temp_dir().join(format!("livecraft-reconnect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = (dir.join("first.flv"), dir.join("second.flv"));
        let Some((mut rx, port)) = receiver_on_free_port(&first) else {
            eprintln!("skipped: ffmpeg cannot be run or has no free port");
            return;
        };
        let engine = streaming_engine(port);
        engine.start_streaming().expect("starts");
        let got = wait_for(LIMIT, || size(&first) > 20_000);
        assert!(got.is_some(), "never published: {}", report(&engine, &first));
        assert_eq!(engine.stream_state(), StreamState::Streaming);

        rx.kill().unwrap();
        let _ = rx.wait();
        let killed = Instant::now();
        let mut seen_reconnecting = false;
        let mut always_wanted = true;
        while killed.elapsed() < Duration::from_secs(5) {
            always_wanted &= engine.is_streaming();
            seen_reconnecting |= matches!(engine.stream_state(), StreamState::Reconnecting(_));
            thread::sleep(Duration::from_millis(100));
        }
        assert!(seen_reconnecting, "never showed reconnecting");
        assert!(engine.xml_state().contains("<streaming>True</streaming><streamingState>reconnecting"));
        let mut rx2 = receiver(port, &second).expect("ffmpeg ran a moment ago");
        let took = wait_for(LIMIT, || {
            always_wanted &= engine.is_streaming();
            size(&second) > 20_000
        });
        let took = took.expect("not republished in time");
        eprintln!("republished {:.1} s after the receiver returned", took.as_secs_f64());
        // A restart just refused waits its 5 s, or the 10 s of a third try, before the
        // next one; then the encoder takes a few seconds to start and publish.
        assert!(took < Duration::from_secs(20), "took {took:?}");
        assert!(always_wanted, "streaming was not wanted at some point");
        assert!(wait_for(LIMIT, || engine.stream_state() == StreamState::Streaming).is_some());
        engine.stop_streaming();
        assert_eq!(engine.stream_state(), StreamState::Off);
        engine.shutdown();
        let _ = rx2.kill();
        let _ = rx2.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "needs FFmpeg and about 15 s"]
    fn stopping_during_a_reconnect_cancels_it() {
        let dir = std::env::temp_dir().join(format!("livecraft-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = (dir.join("first.flv"), dir.join("second.flv"));
        let Some((mut rx, port)) = receiver_on_free_port(&first) else {
            eprintln!("skipped: ffmpeg cannot be run or has no free port");
            return;
        };
        let engine = streaming_engine(port);
        engine.start_streaming().expect("starts");
        let got = wait_for(LIMIT, || size(&first) > 20_000);
        assert!(got.is_some(), "never published: {}", report(&engine, &first));
        rx.kill().unwrap();
        let _ = rx.wait();
        assert!(wait_for(LIMIT, || matches!(engine.stream_state(), StreamState::Reconnecting(_))).is_some());
        engine.stop_streaming();
        assert_eq!(engine.stream_state(), StreamState::Off);
        assert!(!engine.is_streaming());
        assert!(!engine.xml_state().contains("<streaming>True"));
        // A receiver is back well within the longest wait: nothing comes.
        let mut rx2 = receiver(port, &second).expect("ffmpeg ran a moment ago");
        thread::sleep(Duration::from_secs(9));
        assert_eq!(size(&second), 0, "it published after being stopped");
        assert!(!engine.outputs.runs(List::Streamers));
        assert_eq!(engine.stream_state(), StreamState::Off);
        engine.shutdown();
        let _ = rx2.kill();
        let _ = rx2.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
