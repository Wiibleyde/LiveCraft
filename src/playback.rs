//! Everything with a timeline: video files, image sequences, audio files,
//! lists, DVDs and replay clips. A file is decoded by ffmpeg and read at the
//! output rate, so a paused file simply stops being read and costs no decoding.

use crate::decode::{self, Hardware};
use crate::deinterlace::Origin;
use crate::frame::Frame;
use crate::model::ListItem;
use crate::sources::{
    Follow, InputRt, Log, Pictures, Pipe, ReplayClip, ReplayPlay, Ring, Session, Transport, audio_out_args,
    ffmpeg_missing, fit_scale, input_filter, join_within, pump_audio,
};
use std::io::Read;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// What to open and how to play it.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub input_args: Vec<String>,
    pub looped: bool,
    pub mark_in: u64,
    pub mark_out: u64,
    pub rate: f32,
    pub with_audio: bool,
    /// Chapters are the items: NextItem and SelectIndex move between them.
    pub chapters: bool,
}

impl Spec {
    /// How this file's pictures are piped, from what ffprobe says of it.
    #[cfg(test)]
    pub(crate) fn pipe(&self, on_card: bool, w: usize, h: usize) -> Pipe {
        Pipe::file(on_card, self.look().as_ref(), w, h)
    }

    /// What ffprobe says of this file. Only a plain file is asked about (a
    /// numbered series or a disc has other options, and stays RGBA). Asked
    /// once per start: a slow ffprobe is waited for once, not once for the
    /// pipe and again for the deinterlacer.
    fn look(&self) -> Option<decode::Look> {
        match self.input_args.as_slice() {
            [flag, path] if flag == "-i" => decode::look(path),
            _ => None,
        }
    }

    pub fn file(path: String, looped: bool, mark_in: u64, mark_out: u64, rate: f32, audio: bool) -> Self {
        // One limit for pictures and sound, or they would run at different speeds.
        let rate = if rate > 0.0 { rate.clamp(0.05, 8.0) } else { 1.0 };
        Self {
            input_args: vec!["-i".into(), path],
            looped,
            mark_in,
            mark_out,
            rate,
            with_audio: audio,
            chapters: false,
        }
    }

    /// Turns the first file of a numbered series into ffmpeg's pattern.
    pub fn sequence(first: &str, fps: f32, looped: bool) -> Option<Self> {
        let (stem, ext) = first.rsplit_once('.')?;
        let digits = stem.chars().rev().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let (head, number) = stem.split_at(stem.len() - digits);
        let start: u64 = number.parse().ok()?;
        let pattern = format!("{head}%0{digits}d.{ext}");
        let args = vec![
            "-framerate".into(),
            format!("{fps}"),
            "-start_number".into(),
            start.to_string(),
            "-i".into(),
            pattern,
        ];
        Some(Self {
            input_args: args,
            looped,
            mark_in: 0,
            mark_out: 0,
            rate: 1.0,
            with_audio: false,
            chapters: false,
        })
    }

    /// One title of a DVD, from a drive, a VIDEO_TS folder or an image.
    pub fn dvd(path: &str, title: u32) -> Self {
        Self {
            input_args: crate::dvd::input_args(path, title),
            looped: false,
            mark_in: 0,
            mark_out: 0,
            rate: 1.0,
            with_audio: true,
            chapters: true,
        }
    }

    /// Marks restart the file by hand; a plain file can let ffmpeg loop it
    /// without any gap.
    fn native_loop(&self) -> bool {
        self.looped && self.mark_in == 0 && self.mark_out == 0
    }

    fn has_marks(&self) -> bool {
        self.mark_out > self.mark_in
    }

    /// Keeps a position inside the marks.
    fn clamp(&self, at: u64) -> u64 {
        let at = at.max(self.mark_in);
        if self.has_marks() && at >= self.mark_out { self.mark_in } else { at }
    }

    /// Where software takes over after the card failed having shown pictures:
    /// a couple of frames before the position reached, so no picture is lost,
    /// and never wrapped back to the start of the marks.
    fn resume_point(&self, at: u64, frame_ms: f64) -> u64 {
        let back = (2.0 * frame_ms * self.rate as f64) as u64;
        let at = at.saturating_sub(back).max(self.mark_in);
        if self.has_marks() && at >= self.mark_out {
            self.mark_out.saturating_sub(1).max(self.mark_in)
        } else {
            at
        }
    }

    fn time_args(&self, start_ms: u64) -> Vec<String> {
        let mut a = Vec::new();
        if start_ms > 0 {
            a.extend(["-ss".to_string(), format!("{:.3}", start_ms as f64 / 1000.0)]);
        }
        if self.mark_out > start_ms {
            a.extend(["-to".to_string(), format!("{:.3}", self.mark_out as f64 / 1000.0)]);
        }
        if self.native_loop() {
            a.extend(["-stream_loop".to_string(), "-1".to_string()]);
        }
        a
    }
}

/// atempo only spans 0.5 to 2 per stage, so slow speeds chain several.
pub fn tempo_filter(rate: f32) -> Option<String> {
    if (rate - 1.0).abs() < 0.001 {
        return None;
    }
    let mut left = rate.clamp(0.05, 8.0);
    let mut stages = Vec::new();
    while left < 0.5 {
        stages.push("atempo=0.5".to_string());
        left /= 0.5;
    }
    while left > 2.0 {
        stages.push("atempo=2.0".to_string());
        left /= 2.0;
    }
    stages.push(format!("atempo={left:.4}"));
    Some(stages.join(","))
}

enum End {
    Finished,
    /// Nothing could be decoded at all.
    Failed,
    Stopped,
    Seek(u64),
    Jump,
    /// The graphics card failed; software carries on from the position reached.
    /// `shown` tells whether the card had put up a picture before failing.
    CardFailed {
        shown: bool,
    },
}

/// How long one picture lasts at the output rate, in milliseconds.
fn frame_ms(fps: u32) -> f64 {
    1000.0 / fps.max(1) as f64
}

/// A second decoder for the file's sound, piped into `ring` until `stop`.
fn start_audio(
    rt: &Arc<InputRt>,
    ring: &Arc<Ring>,
    spec: &Spec,
    start_ms: u64,
    stop: Arc<AtomicBool>,
) -> Option<thread::JoinHandle<()>> {
    let mut cmd = crate::ffmpeg::command();
    cmd.args(spec.time_args(start_ms)).args(&spec.input_args);
    if let Some(f) = tempo_filter(spec.rate) {
        cmd.args(["-af", &f]);
    }
    cmd.args(audio_out_args());
    // The picture's decoder reads the file's log.
    let session = Session::start(rt, cmd, Log::Ignored)?;
    let (rt, ring) = (rt.clone(), ring.clone());
    Some(thread::spawn(move || pump_audio(&rt, &ring, session.out, Some(&stop))))
}

/// Whether the graphics card decodes a file: allowed by the desk, known to pay
/// off for this file, and not already failed on it.
struct CardChoice<'a> {
    allowed: Option<Hardware>,
    path: &'a str,
    failed: bool,
    /// Software takes over after a card that had been showing pictures: when
    /// it finds none left, the file had ended (a damaged tail made the card
    /// fail at the very end), which is not a failure to play.
    resumed: bool,
}

impl CardChoice<'_> {
    fn now(&self) -> Option<Hardware> {
        self.allowed.filter(|_| !self.failed && decode::verdict(self.path) == Some(true))
    }
}

/// How often a paused file asks again whether the card would decode it: each
/// question looks at the file on disk, which a share that is down can hold up.
const RECHECK: Duration = Duration::from_secs(1);

/// Lets a question through at most once per `RECHECK`.
#[derive(Default)]
struct Recheck {
    last: Option<Instant>,
}

impl Recheck {
    fn due(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now.saturating_duration_since(last) < RECHECK) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// Plays from `start_ms` until the file ends or something interrupts it.
fn play_once(
    rt: &Arc<InputRt>,
    spec: &Spec,
    start_ms: u64,
    w: usize,
    h: usize,
    fps: u32,
    choice: &CardChoice,
) -> End {
    let look = spec.look();
    let pipe = Pipe::file(rt.on_card(), look.as_ref(), w, h);
    let frame_ms = frame_ms(fps);
    // Only a plain file says how it is interlaced.
    let origin = matches!(spec.input_args.as_slice(), [flag, _] if flag == "-i").then(|| Origin::File {
        order: look.as_ref().map(|l| l.order),
        fps: look.as_ref().and_then(|l| l.fps),
    });
    let fit = input_filter(w, h, fps, pipe, rt.deinterlace(), origin, false);
    let vf = if (spec.rate - 1.0).abs() < 0.001 { fit } else { format!("setpts=PTS/{},{fit}", spec.rate) };
    let card = choice.now();
    let mut cmd = crate::ffmpeg::command();
    if let Some(card) = card {
        // A decoding error then ends ffmpeg, so a card failing mid-file hands
        // over to software instead of leaving a frozen or broken picture.
        cmd.args(card).arg("-xerror");
    }
    rt.set_hardware(card.is_some());
    cmd.args(spec.time_args(start_ms)).args(&spec.input_args).args([
        "-an",
        "-vf",
        &vf,
        "-f",
        "rawvideo",
        "-pix_fmt",
        pipe.pix_fmt(),
        "pipe:1",
    ]);
    let Some(mut session) = Session::start(rt, cmd, Log::Read) else { return End::Stopped };

    let audio_stop = Arc::new(AtomicBool::new(false));
    let ring = rt.audio.as_ref();
    let pump =
        ring.filter(|_| spec.with_audio).and_then(|r| start_audio(rt, r, spec, start_ms, audio_stop.clone()));
    let mut pictures = Pictures::new(pipe, Follow::File, w, h);
    let mut shown: u64 = 0;
    let mut anchor = Instant::now();
    let mut recheck = Recheck::default();
    let end = loop {
        if rt.stopped() {
            break End::Stopped;
        }
        if let Some(at) = rt.take_seek() {
            break End::Seek(at);
        }
        if rt.select_pending() {
            break End::Jump;
        }
        // The card was lost (or switched off) since this started on NV12:
        // carry on from here as RGBA, which is what composes now.
        if pictures.stale(rt) {
            break End::Seek(rt.pos_ms());
        }
        // The first frame shows even when paused, so the card isn't black.
        if !rt.is_playing() && pictures.got_any() {
            // A file cued before the card was known to pay off moves to it
            // before anyone sees it play.
            if card.is_none() && recheck.due(Instant::now()) && choice.now().is_some() {
                break End::Seek(rt.pos_ms());
            }
            thread::sleep(Duration::from_millis(15));
            anchor = Instant::now();
            shown = 0;
            continue;
        }
        if !pictures.next(rt, &mut session.out) {
            let first_done = pictures.got_any();
            if card.is_some() && !rt.stopped() && (!first_done || rt.ended_badly(session.pid)) {
                break End::CardFailed { shown: first_done };
            }
            break if first_done || choice.resumed { End::Finished } else { End::Failed };
        }
        if spec.chapters {
            rt.follow_chapter();
        }
        if !rt.is_playing() {
            continue;
        }
        let pos = rt.pos_ms() as f64 + frame_ms * spec.rate as f64;
        let dur = rt.dur_ms() as f64;
        let wrapped = if spec.native_loop() && dur > 0.0 { pos % dur } else { pos };
        rt.set_position(wrapped as u64);
        shown += 1;
        let due = anchor + Duration::from_secs_f64(shown as f64 * frame_ms / 1000.0);
        let now = Instant::now();
        if due > now {
            thread::sleep(due - now);
        }
    };
    audio_stop.store(true, Ordering::Relaxed);
    rt.kill_children();
    // Lets the sound reader finish, so nothing old lands after the ring is cleared.
    join_within(pump, Duration::from_millis(500));
    // At a natural end the last second of sound is still waiting to be heard.
    if !matches!(end, End::Finished)
        && let Some(ring) = ring
    {
        ring.clear();
    }
    if matches!(end, End::Failed) {
        rt.set_status(t!("playback.cannot_play", reason = session.last_line()));
    }
    end
}

/// Holds the last picture until asked to play again. Returns where to resume.
/// A seek only moves the position: it does not start playing by itself.
fn wait_after_end(rt: &InputRt, from: u64) -> Option<u64> {
    rt.control(Transport::Pause);
    while !rt.stopped() {
        let seek = rt.take_seek();
        // A list can still be told to move to another item.
        let jump = rt.items() > 0 && rt.select_pending();
        if seek.is_some() || jump || rt.is_playing() {
            if let Some(ring) = &rt.audio {
                ring.clear();
            }
            return Some(seek.unwrap_or(from));
        }
        thread::sleep(Duration::from_millis(30));
    }
    None
}

/// Where a file stands between two runs of its decoder, and whether the card
/// may still decode it. Every position it takes is kept inside the marks and
/// is the input's position.
struct Cursor<'a> {
    spec: Spec,
    start: u64,
    choice: CardChoice<'a>,
}

impl<'a> Cursor<'a> {
    fn new(rt: &InputRt, spec: Spec, at: u64, choice: CardChoice<'a>) -> Self {
        let mut cursor = Self { spec, start: 0, choice };
        cursor.seek(rt, at);
        cursor
    }

    fn play(&mut self, rt: &Arc<InputRt>, w: usize, h: usize, fps: u32) -> End {
        let end = play_once(rt, &self.spec, self.start, w, h, fps, &self.choice);
        self.choice.resumed = false;
        end
    }

    fn seek(&mut self, rt: &InputRt, at: u64) {
        self.start = self.spec.clamp(at);
        rt.set_position(self.start);
    }

    /// The card failed on this file, which is not asked again: software
    /// carries on from where the card was, a little before it when the card
    /// had been showing pictures.
    fn card_failed(&mut self, rt: &InputRt, shown: bool, fps: u32) {
        self.choice.failed = true;
        self.choice.resumed = shown;
        let at = rt.pos_ms();
        if shown {
            self.start = self.spec.resume_point(at, frame_ms(fps));
            rt.set_position(self.start);
        } else {
            self.seek(rt, at);
        }
    }

    /// Holds the last picture until asked to play again, then stands where
    /// asked. False once the input was stopped meanwhile.
    fn hold(&mut self, rt: &InputRt) -> bool {
        let Some(at) = wait_after_end(rt, self.spec.mark_in) else { return false };
        self.seek(rt, at);
        true
    }

    /// The file reached its end: counted, then held.
    fn finished(&mut self, rt: &InputRt) -> bool {
        rt.completed();
        self.hold(rt)
    }
}

/// For `--selftest`: software taking over at `start_ms` after a card that had
/// shown pictures. Whether it found the file already at its end, which counts
/// as a finished file and not as one that cannot be played.
pub(crate) fn resumes_to_the_end(rt: &Arc<InputRt>, spec: &Spec, start_ms: u64, w: usize, h: usize) -> bool {
    let choice = CardChoice { allowed: None, path: "", failed: true, resumed: true };
    matches!(play_once(rt, spec, start_ms, w, h, 30, &choice), End::Finished)
}

pub fn run_file(rt: &Arc<InputRt>, spec: Spec, w: usize, h: usize, fps: u32, card: Option<Hardware>) {
    let path = spec.input_args.last().cloned().unwrap_or_default();
    let choice = CardChoice { allowed: card, path: &path, failed: false, resumed: false };
    // A replacement source carries on from where the old one stood.
    let mut at = Cursor::new(rt, spec, rt.pos_ms(), choice);
    loop {
        rt.take_seek();
        match at.play(rt, w, h, fps) {
            End::Stopped | End::Failed => return,
            End::CardFailed { shown } => at.card_failed(rt, shown, fps),
            End::Seek(ms) => at.seek(rt, ms),
            End::Jump => {
                let n = rt.take_select();
                if at.spec.chapters {
                    // A chapter that does not exist leaves the title where it is.
                    let chapter = n.and_then(|n| rt.chapter_start(n));
                    at.seek(rt, chapter.unwrap_or_else(|| rt.pos_ms()));
                }
            }
            End::Finished => {
                if at.spec.looped {
                    let first = at.spec.mark_in;
                    at.seek(rt, first);
                } else if !at.finished(rt) {
                    return;
                }
            }
        }
    }
}

/// Reads the disc's titles first: they are what the settings offer, and a
/// drive with nothing in it is worth waiting on until a disc goes in.
pub fn run_dvd(rt: &Arc<InputRt>, path: &str, title: u32, w: usize, h: usize, fps: u32) {
    let image = std::path::Path::new(path).is_file();
    // Waiting for a disc to go in starts at two seconds and backs off to ten.
    let mut wait_ms = 2_000;
    loop {
        match crate::dvd::titles(path) {
            Ok(titles) => {
                let found = titles.iter().any(|t| t.number == title.max(1));
                rt.set_titles(titles);
                if !found {
                    rt.set_status(t!("playback.dvd_no_title", title = title.max(1)));
                    return;
                }
                break;
            }
            // ffmpeg reads images this listing cannot, such as UDF-only ones.
            Err(e) if image => {
                rt.set_status(t!("playback.dvd_titles_unreadable", error = e));
                break;
            }
            // No VIDEO_TS.IFO: an empty drive, worth waiting on until a disc goes in.
            Err(e) if crate::dvd::recognise(std::path::Path::new(path)).is_none() => {
                rt.set_status(t!("playback.dvd_unreadable", error = e));
                if !rt.rest(Duration::from_millis(wait_ms)) {
                    return;
                }
                wait_ms = (wait_ms * 2).min(10_000);
            }
            // A disc is there but its tables did not parse: ffmpeg may still play it.
            Err(e) => {
                rt.set_status(t!("playback.dvd_titles_unreadable", error = e));
                break;
            }
        }
    }
    run_file(rt, Spec::dvd(path, title), w, h, fps, None);
}

pub fn run_audio_file(rt: &Arc<InputRt>, ring: &Arc<Ring>, path: &str, looped: bool) {
    let spec = Spec::file(path.to_string(), looped, 0, 0, 1.0, true);
    let mut start = rt.pos_ms();
    while !rt.stopped() {
        let mut cmd = crate::ffmpeg::command();
        cmd.args(spec.time_args(start)).args(&spec.input_args).args(audio_out_args());
        let Some(session) = Session::start(rt, cmd, Log::Read) else { return };
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, worker, pumped) = (stop.clone(), rt.clone(), ring.clone());
        let pump = thread::spawn(move || pump_audio(&worker, &pumped, session.out, Some(&flag)));
        let mut played_ms = 0u64;
        let mut seek = None;
        let mut last = Instant::now();
        // The file is done when the last of it has been heard, not when read.
        while (!pump.is_finished() || !ring.is_empty()) && !rt.stopped() {
            thread::sleep(Duration::from_millis(30));
            let now = Instant::now();
            if rt.is_playing() {
                played_ms += now.duration_since(last).as_millis() as u64;
            }
            last = now;
            let dur = rt.dur_ms();
            let pos = start + played_ms;
            let pos = if looped && dur > 0 { pos % dur } else { pos };
            rt.set_position(pos);
            if let Some(at) = rt.take_seek() {
                seek = Some(at);
                break;
            }
        }
        stop.store(true, Ordering::Relaxed);
        rt.kill_children();
        join_within(Some(pump), Duration::from_millis(500));
        if let Some(at) = seek {
            ring.clear();
            start = at;
            rt.set_position(at);
            continue;
        }
        if rt.stopped() {
            return;
        }
        rt.completed();
        match wait_after_end(rt, 0) {
            Some(at) => {
                start = at;
                rt.set_position(at);
            }
            None => return,
        }
    }
}

/// Plays a list of files in turn, as one input.
#[allow(clippy::too_many_arguments)]
pub fn run_list(
    rt: &Arc<InputRt>,
    mut items: Vec<ListItem>,
    auto_next: bool,
    looped: bool,
    shuffle: bool,
    w: usize,
    h: usize,
    fps: u32,
    card: Option<Hardware>,
) {
    if items.is_empty() {
        rt.set_status(t!("playback.empty_list"));
        return;
    }
    if shuffle {
        shuffle_items(&mut items);
    }
    let count = items.len();
    rt.set_items(count as u64);
    rt.set_play_order(items.iter().map(|i| i.path.clone()).collect());
    let mut index = (rt.item() as usize).min(count - 1);
    let mut start = rt.pos_ms();
    let mut failures = 0;
    let mut card_failed = vec![false; count];
    let mut resumed = false;
    if card.is_some() {
        // Asked ahead, so the next item knows its answer when its turn comes.
        decode::ask_ahead(items.iter().map(|i| i.path.clone()).collect());
    }
    loop {
        rt.set_item(index as u64);
        let path = &items[index].path;
        let choice = CardChoice { allowed: card, path, failed: card_failed[index], resumed };
        let mut at = Cursor::new(rt, Spec::file(path.clone(), false, 0, 0, 1.0, true), start, choice);
        let end = at.play(rt, w, h, fps);
        resumed = false;
        start = 0;
        match end {
            End::Stopped => return,
            End::CardFailed { shown } => {
                card_failed[index] = true;
                at.card_failed(rt, shown, fps);
                (start, resumed) = (at.start, at.choice.resumed);
            }
            End::Seek(ms) => {
                at.seek(rt, ms);
                start = at.start;
            }
            End::Jump => index = (rt.take_select().unwrap_or(0) % count as u64) as usize,
            End::Failed => {
                // A bad file is skipped; a list of nothing but bad files stops.
                failures += 1;
                if failures >= count {
                    return;
                }
                index = (index + 1) % count;
            }
            End::Finished => {
                failures = 0;
                if index + 1 >= count && !looped {
                    if !at.finished(rt) {
                        return;
                    }
                    index = 0;
                    start = at.start;
                } else {
                    index = (index + 1) % count;
                    if !auto_next {
                        if !at.hold(rt) {
                            return;
                        }
                        start = at.start;
                    }
                }
            }
        }
    }
}

/// Mixes the order without pulling in a random number library.
fn shuffle_items(items: &mut [ListItem]) {
    let mut seed =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64)
            | 1;
    for i in (1..items.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        items.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

/// Waits for clips. One camera plays whole; several share the screen in four.
pub fn run_replay(rt: &Arc<InputRt>, w: usize, h: usize, fps: u32) {
    rt.publish(Frame::solid(w, h, [10, 10, 14]));
    // Where each file's pictures start never changes; asking ffmpeg costs a
    // few hundred milliseconds per press.
    let mut starts = std::collections::HashMap::new();
    while !rt.stopped() {
        let Some(play) = rt.take_replay() else {
            // Stopped before it was taken.
            if rt.replay_loaded() {
                rt.end_replay();
            }
            thread::sleep(Duration::from_millis(30));
            continue;
        };
        rt.set_position(0);
        rt.set_duration((play.span_s.max(0.0) * 1000.0) as u64);
        if play_clip(rt, &play, w, h, fps, &mut starts) {
            rt.completed();
        }
        rt.end_replay();
    }
}

/// The timestamp of the first picture in `framecrc` output, in seconds. A
/// file's other streams may start earlier, as AAC primes its sound.
fn first_pts(framecrc: &str) -> Option<f64> {
    let mut unit = None;
    for line in framecrc.lines() {
        if let Some(tb) = line.strip_prefix("#tb 0:") {
            let (num, den) = tb.trim().split_once('/')?;
            unit = Some(num.trim().parse::<f64>().ok()? / den.trim().parse::<f64>().ok()?);
        } else if !line.starts_with('#') {
            return Some(line.split(',').nth(2)?.trim().parse::<f64>().ok()? * unit?);
        }
    }
    None
}

/// When a file's first picture is stamped, in seconds, or None before it has one.
pub(crate) fn first_picture_s(file: &str) -> std::io::Result<Option<f64>> {
    let probe = crate::ffmpeg::command()
        .args(["-v", "error", "-copyts", "-i", file, "-map", "0:v:0", "-c", "copy"])
        .args(["-frames:v", "1", "-f", "framecrc", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    Ok(first_pts(&String::from_utf8_lossy(&probe.stdout)))
}

/// Decodes the clip's pictures as they are in the file; the player times them
/// itself. Seeking in MPEG-TS lands a few pictures off, so decoding starts
/// well before, past a keyframe (one every two seconds), and the pictures are
/// picked by their own timestamps, `first` being the file's first picture.
fn clip_decoder(clip: &ReplayClip, first: f64, w: usize, h: usize) -> std::io::Result<std::process::Child> {
    let rough = (clip.from_s - 3.0).max(0.0);
    let pick = format!(
        "trim=start={:.6}:end={:.6},{}",
        first + clip.from_s,
        first + clip.to_s,
        fit_scale(w, h, Pipe::Rgba)
    );
    crate::ffmpeg::command()
        .args(["-copyts", "-noaccurate_seek", "-ss", &format!("{rough:.6}"), "-i", &clip.file])
        .args([
            "-an",
            "-vf",
            &pick,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

struct Tile {
    out: Option<std::process::ChildStdout>,
    picture: Frame,
    read: usize,
    ended: bool,
}

/// Whether the clip came to its end, not cut short by a stop or another clip.
fn play_clip(
    rt: &Arc<InputRt>,
    play: &ReplayPlay,
    w: usize,
    h: usize,
    fps: u32,
    starts: &mut std::collections::HashMap<String, f64>,
) -> bool {
    let quad = play.clips.len() > 1;
    let (cw, ch) = if quad { (w / 2, h / 2) } else { (w, h) };
    let cut_short = || rt.stopped() || rt.replay_waiting() || rt.replay_stopped();
    let mut tiles = Vec::new();
    for clip in play.clips.iter().take(4) {
        // Probing a file takes a while: give up if the show is closing or
        // another moment was asked for meanwhile.
        if cut_short() {
            rt.kill_children();
            return false;
        }
        let first = match starts.get(&clip.file) {
            Some(s) => Ok(Some(*s)),
            None => first_picture_s(&clip.file),
        };
        let decoder = match first {
            Ok(Some(first)) => {
                starts.insert(clip.file.clone(), first);
                clip_decoder(clip, first, cw, ch).map(Some)
            }
            other => other.map(|_| None),
        };
        let out = match decoder {
            Err(_) => {
                rt.set_status(ffmpeg_missing());
                return true;
            }
            Ok(None) => None,
            Ok(Some(mut child)) => {
                let out = child.stdout.take();
                rt.adopt(child);
                out
            }
        };
        tiles.push(Tile { ended: out.is_none(), out, picture: Frame::new(cw, ch), read: 0 });
    }
    let period = Duration::from_secs_f64(1.0 / fps as f64);
    let mut next = Instant::now();
    // Slow motion walks through the moment slower than the show's clock.
    let mut walked = 0.0f64;
    let mut last_shown = false;
    let ended = loop {
        if cut_short() {
            break false;
        }
        if !rt.is_playing() {
            thread::sleep(Duration::from_millis(15));
            next = Instant::now();
            continue;
        }
        let mut clock = walked;
        if clock >= play.span_s {
            // Ticks rarely land on the out mark. The picture on screen at that
            // moment is the moment's last, so show it once before stopping
            // instead of ending a tick early on the picture before.
            if last_shown {
                break true;
            }
            last_shown = true;
            clock = play.span_s - 1e-6;
        }
        // Each camera shows the picture it had at this moment: pictures lost
        // while recording hold the one before for as long as they lasted, and
        // copies made to fill a late tick are passed over.
        for (tile, clip) in tiles.iter_mut().zip(&play.clips) {
            while !tile.ended && clip.due(tile.read, fps).is_some_and(|t| t <= clock + 1e-6) {
                let picture = &mut tile.picture.data;
                if tile.out.as_mut().is_some_and(|out| out.read_exact(picture).is_ok()) {
                    tile.read += 1;
                } else {
                    tile.ended = true;
                }
            }
        }
        if tiles.iter().all(|t| t.ended && t.read == 0) {
            break true;
        }
        let mut picture = Frame::solid(w, h, [0, 0, 0]);
        for (n, tile) in tiles.iter().enumerate() {
            if quad {
                let (x, y) = ((n % 2 * cw) as f32, (n / 2 * ch) as f32);
                picture.blit_region(&tile.picture, [0.0; 4], x, y, cw as f32, ch as f32, 255, 0.0);
            } else {
                picture.copy_from(&tile.picture);
            }
        }
        rt.publish(picture);
        walked += rt.replay_speed() as f64 / fps as f64;
        rt.set_position((walked * 1000.0) as u64);
        next += period;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now;
        }
    };
    rt.kill_children();
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_resumes_just_before_where_the_card_failed() {
        let free = Spec::file("a.mp4".into(), false, 0, 0, 1.0, false);
        assert_eq!(free.resume_point(5000, 1000.0 / 30.0), 5000 - 66);
        assert_eq!(free.resume_point(10, 33.3), 0, "never before the start");
        let marked = Spec::file("a.mp4".into(), false, 2000, 6000, 1.0, false);
        assert_eq!(marked.resume_point(2010, 33.3), 2000, "never before the in mark");
        assert_eq!(marked.resume_point(6000, 33.3), 5934);
        assert_eq!(marked.resume_point(9000, 33.3), 5999, "past the out mark: the end, not the start");
    }

    #[test]
    fn every_position_a_file_or_a_list_item_takes_stays_inside_the_marks() {
        let rt = InputRt::new(false, false);
        let marked = Spec::file("a.mp4".into(), false, 2000, 6000, 1.0, false);
        let choice = CardChoice { allowed: None, path: "a.mp4", failed: false, resumed: false };
        let mut at = Cursor::new(&rt, marked, 9000, choice);
        assert_eq!((at.start, rt.pos_ms()), (2000, 2000), "carried on from past the out mark");
        at.seek(&rt, 4000);
        assert_eq!((at.start, rt.pos_ms()), (4000, 4000));
        at.seek(&rt, 7000);
        assert_eq!((at.start, rt.pos_ms()), (2000, 2000), "a seek past the out mark");
        rt.set_position(8000);
        at.card_failed(&rt, false, 25);
        assert_eq!((at.start, rt.pos_ms()), (2000, 2000), "the card failed before any picture");
        assert!(at.choice.failed && !at.choice.resumed);
        rt.set_position(5000);
        at.card_failed(&rt, true, 25);
        assert_eq!((at.start, rt.pos_ms()), (4920, 4920), "two frames back once pictures were shown");
        assert!(at.choice.resumed);
    }

    #[test]
    fn a_paused_file_asks_about_the_card_at_most_once_a_second() {
        let mut ask = Recheck::default();
        let t0 = Instant::now();
        assert!(ask.due(t0), "at once the first time");
        assert!(!ask.due(t0 + Duration::from_millis(15)), "not at every paused step");
        assert!(!ask.due(t0 + RECHECK - Duration::from_millis(1)));
        assert!(ask.due(t0 + RECHECK));
    }

    #[test]
    fn numbered_files_become_a_pattern() {
        let s = Spec::sequence("C:/anim/frame0012.png", 30.0, true).unwrap();
        assert!(s.input_args.contains(&"C:/anim/frame%04d.png".to_string()));
        assert!(s.input_args.contains(&"12".to_string()));
        assert!(Spec::sequence("C:/anim/frame.png", 30.0, true).is_none());
    }

    #[test]
    fn slow_speeds_chain_tempo_stages() {
        assert_eq!(tempo_filter(1.0), None);
        assert_eq!(tempo_filter(1.5).unwrap(), "atempo=1.5000");
        assert_eq!(tempo_filter(0.25).unwrap(), "atempo=0.5,atempo=0.5000");
    }

    #[test]
    fn a_replay_finds_where_its_pictures_start() {
        // As ffmpeg 9 prints it for a replay recording: pictures start 1024
        // sound samples after the file does.
        let crc = "#extradata 0:       36, 0x9ae208ea\n#tb 0: 1/90000\n#media_type 0: video\n\
                   0,     127920,     127920,     3000,      924, 0xde1b4f8f, S=1\n";
        assert_eq!(first_pts(crc), Some(127920.0 / 90000.0));
        assert_eq!(first_pts("#tb 0: 1/90000\n"), None, "no picture recorded yet");
    }

    #[test]
    fn marks_replace_the_native_loop() {
        let plain = Spec::file("a.mp4".into(), true, 0, 0, 1.0, true);
        assert!(plain.time_args(0).contains(&"-stream_loop".to_string()));
        let marked = Spec::file("a.mp4".into(), true, 1000, 5000, 1.0, true);
        assert!(!marked.time_args(1000).contains(&"-stream_loop".to_string()));
        assert!(marked.time_args(1000).contains(&"5.000".to_string()));
    }

    #[test]
    fn positions_stay_inside_the_marks() {
        let s = Spec::file("a.mp4".into(), false, 5000, 10000, 1.0, true);
        assert_eq!(s.clamp(0), 5000, "restart goes to the in point");
        assert_eq!(s.clamp(7000), 7000);
        assert_eq!(s.clamp(20000), 5000, "past the out point goes back in");
    }

    #[test]
    fn speed_has_one_limit_for_sound_and_picture() {
        assert_eq!(Spec::file("a".into(), false, 0, 0, 20.0, true).rate, 8.0);
        assert_eq!(Spec::file("a".into(), false, 0, 0, 0.0, true).rate, 1.0);
    }

    #[test]
    fn shuffle_keeps_every_item() {
        let mut v: Vec<ListItem> = (0..20).map(|i| ListItem::new(i.to_string())).collect();
        shuffle_items(&mut v);
        let mut names: Vec<usize> = v.iter().map(|i| i.path.parse().unwrap()).collect();
        names.sort();
        assert_eq!(names, (0..20).collect::<Vec<_>>());
    }
}
