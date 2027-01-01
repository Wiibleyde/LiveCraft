use super::*;
use std::sync::{MutexGuard, PoisonError};

/// A replay clip to play, set by the engine and read by the Replay input.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayPlay {
    /// One per camera shown, up to four.
    pub clips: Vec<ReplayClip>,
    /// Seconds of the show from the first picture to the out mark.
    pub span_s: f64,
    pub speed: f32,
}

/// Part of one recording, and when each of its pictures was taken.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayClip {
    pub file: String,
    /// Where reading starts and stops, in seconds from the file's first picture.
    pub from_s: f64,
    pub to_s: f64,
    /// When each picture read was taken, in seconds from the start of the
    /// moment. Empty when the recording kept no log: pictures then follow at
    /// the frame rate, as they did in the file.
    pub times: Vec<f64>,
}

impl ReplayClip {
    /// When picture `n` of the clip is due, or None past its last one.
    pub fn due(&self, n: usize, fps: u32) -> Option<f64> {
        if self.times.is_empty() { Some(n as f64 / fps.max(1) as f64) } else { self.times.get(n).copied() }
    }
}

/// What `InputRt::matrix` holds: the log has not said yet, or BT.709, or BT.601.
pub(super) const MATRIX_UNKNOWN: u8 = 0;
pub(super) const MATRIX_BT709: u8 = 1;
pub(super) const MATRIX_BT601: u8 = 2;

/// `InputRt::deinterlace`, as the `Deinterlace` setting is kept in an atomic.
pub(super) const DEINTERLACE_AUTO: u8 = 0;
pub(super) const DEINTERLACE_ON: u8 = 1;
pub(super) const DEINTERLACE_OFF: u8 = 2;

/// An input's latest picture, as its source made it. A decoder's ffmpeg pipes
/// NV12 (see `Pipe`), which the mixer turns into RGBA where it is drawn:
/// on the card, or once per picture on the processor. Everything else is RGBA.
#[derive(Clone)]
pub enum InputPicture {
    Rgba(Arc<Frame>),
    Nv12(Arc<Nv12>),
}

impl InputPicture {
    /// Bytes of picture data it holds.
    pub fn bytes(&self) -> usize {
        match self {
            InputPicture::Rgba(f) => f.data.len(),
            InputPicture::Nv12(n) => n.data.len(),
        }
    }

    /// Whether both are the very same picture.
    pub fn same(&self, other: &InputPicture) -> bool {
        match (self, other) {
            (InputPicture::Rgba(a), InputPicture::Rgba(b)) => Arc::ptr_eq(a, b),
            (InputPicture::Nv12(a), InputPicture::Nv12(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// What the desk asks of an input with a timeline or items: a file, a list,
/// a countdown, photos, a presentation or a DVD. Each runner reads it in its
/// own way (see `InputRt::control`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transport {
    Play,
    Pause,
    Toggle,
    /// To a position, in milliseconds. It does not start playing by itself.
    Seek(u64),
    /// To an item of a list, a photo, a slide or a chapter, from 0.
    Select(u64),
    /// Back to the start, paused: a countdown's reset.
    Stop,
    /// A countdown's new length, in milliseconds, counted again from its start.
    Length(u64),
}

/// Running state of one input, shared with the mixer and the UI. The source
/// thread writes it; everyone else reads it, and asks for changes through
/// `control` and the few setters named for what the mixer or sound loop tells.
pub struct InputRt {
    pub(super) frame: Mutex<Option<InputPicture>>,
    /// The matrix the decoder's pictures are in, as one of `MATRIX_*`: read
    /// from ffmpeg's log as it opens the source.
    pub(super) matrix: AtomicU8,
    /// The source's size as the log gave it, width and height in the two
    /// halves, 0 until it has.
    pub(super) source_size: AtomicU64,
    /// The mixer composes on the card: what a decoder started now pipes. See `Pipe`.
    pub(super) on_card: AtomicBool,
    /// The input's `Deinterlace` setting, as `deinterlace()` reads it.
    deinterlace: AtomicU8,
    /// The RGBA made of the NV12 picture last asked for, for those who need it.
    converted: Mutex<Option<(Weak<Nv12>, Arc<Frame>)>>,
    pub(super) seq: AtomicU64,
    pub(super) stop: AtomicBool,
    status: Mutex<Option<String>>,
    /// Something worth knowing about a source that works, such as the mode a
    /// camera was opened in when it is not the show's.
    note: Mutex<Option<String>>,
    pub(super) playing: AtomicBool,
    pub(super) pos_ms: AtomicU64,
    pub(super) dur_ms: AtomicU64,
    /// A position asked for, -1 when none: see `take_seek`.
    pub(super) seek_ms: AtomicI64,
    /// An item asked for, -1 when none: see `take_select`.
    pub(super) select: AtomicI64,
    pub(super) item: AtomicU64,
    pub(super) items: AtomicU64,
    /// The slide chosen to go on air next, -1 when none: see `next_item`.
    chosen_next: AtomicI64,
    /// What goes on air next, small, and how many times it changed.
    next_picture: Mutex<(u64, Option<Arc<Frame>>)>,
    /// On air, in preview or going to an output. A source nobody is watching
    /// only has its card to feed, and can do far less.
    showing: AtomicBool,
    /// Where playback stops short of the end of the file; 0 is the end.
    pub(super) end_ms: AtomicU64,
    /// Counts each time playback or a countdown reached its end.
    completions: AtomicU64,
    pub audio: Option<Arc<Ring>>,
    /// The source's channels to play, as `pick` reads them: left and right in
    /// a byte each, 0 when nothing is chosen.
    pick: AtomicU32,
    /// How many channels its source has, 0 until known.
    channels: AtomicU32,
    peak: AtomicU32,
    replay: Mutex<Option<ReplayPlay>>,
    /// A replay clip is asked for, playing or paused, until it ends.
    replay_loaded: AtomicBool,
    replay_stop: AtomicBool,
    /// The playing clip's speed, as `f32` bits: it may change on the way.
    replay_speed: AtomicU32,
    pub(super) strokes: Mutex<Vec<Stroke>>,
    pub(super) strokes_gen: AtomicU64,
    /// Processes started for this input. A source that keeps restarting
    /// shows here long before anyone notices a blink on air.
    pub(super) launches: AtomicU64,
    /// The running decoder was asked to use the graphics card.
    pub(super) hardware: AtomicBool,
    /// Only on a video call: what passes between the call and the desk.
    pub call: Option<Arc<crate::call::CallLink>>,
    /// Where each chapter starts, as the decoder announced them.
    pub(super) chapters: Mutex<Vec<u64>>,
    /// A running list's files in the order it plays them.
    play_order: Mutex<Vec<String>>,
    /// What a DVD holds, read from the disc as it opens.
    titles: Mutex<Vec<crate::dvd::Title>>,
    /// When a new picture last arrived, in milliseconds on `clock_ms`.
    pub(super) last_pic_ms: AtomicU64,
    /// The input is one that should be moving right now, as the mixer last
    /// judged it. Lets "no signal" count only from when it should have moved.
    signal_watched: AtomicBool,
    children: Mutex<Vec<Child>>,
    /// Only a live network input: its picture and sound are played by stream
    /// time rather than as they arrive. `latest` and `seq` then follow it.
    pub(crate) playout: Option<Mutex<Playout>>,
}

/// A lock that a source thread which panicked while holding it does not
/// make unusable: the input then shows its status, and the mixer and the
/// window, which read it, carry on.
pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long a watched input may send no new picture before it counts as
/// having no signal. Long enough for a slow frame rate and a network hiccup,
/// short enough to be seen before an operator cuts to it.
pub const NO_SIGNAL_AFTER_MS: u64 = 2_000;

/// Milliseconds on a clock that never goes back. It starts an hour in, so a
/// stamp can always be set further in the past than the process has run.
pub(super) fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    3_600_000 + START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// How finely a supervisor's wait looks at whether its input was stopped.
const REST_SLICE: Duration = Duration::from_millis(50);

impl InputRt {
    pub(crate) fn new(with_audio: bool, playing: bool) -> Arc<Self> {
        Self::build(with_audio.then(|| Ring::new(1.0)), playing, None, None)
    }

    /// A video call's: it always runs, and passes sound both ways.
    pub(crate) fn for_call() -> Arc<Self> {
        // A conversation cannot wait: the sound loop keeps the guest's
        // sound near its margin, and sound that falls further behind than
        // the ring holds is dropped rather than heard late.
        Self::build(Some(Ring::new(0.3)), true, Some(Arc::default()), None)
    }

    /// An NDI or OMT input's: its sound comes with each picture, in a lump.
    pub(crate) fn for_lumps() -> Arc<Self> {
        Self::build(Some(Ring::in_lumps(1.0)), true, None, None)
    }

    /// A live network input, played by stream time. Its ring holds more than
    /// others', for the latency it may need (`playout`).
    pub(crate) fn for_network(fps: u32, buffer_ms: u32) -> Arc<Self> {
        let playout = Playout::new(fps, buffer_ms);
        Self::build(Some(Ring::new(2.5)), true, None, Some(Mutex::new(playout)))
    }

    fn build(
        audio: Option<Ring>,
        playing: bool,
        call: Option<Arc<crate::call::CallLink>>,
        playout: Option<Mutex<Playout>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            frame: Mutex::new(None),
            matrix: AtomicU8::new(MATRIX_UNKNOWN),
            source_size: AtomicU64::new(0),
            on_card: AtomicBool::new(ON_CARD.load(Ordering::Relaxed)),
            deinterlace: AtomicU8::new(DEINTERLACE_AUTO),
            converted: Mutex::new(None),
            seq: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            status: Mutex::new(None),
            note: Mutex::new(None),
            playing: AtomicBool::new(playing),
            pos_ms: AtomicU64::new(0),
            dur_ms: AtomicU64::new(0),
            seek_ms: AtomicI64::new(-1),
            select: AtomicI64::new(-1),
            item: AtomicU64::new(0),
            items: AtomicU64::new(0),
            chosen_next: AtomicI64::new(-1),
            next_picture: Mutex::new((0, None)),
            showing: AtomicBool::new(true),
            end_ms: AtomicU64::new(0),
            completions: AtomicU64::new(0),
            audio: audio.map(Arc::new),
            pick: AtomicU32::new(0),
            channels: AtomicU32::new(0),
            peak: AtomicU32::new(0),
            replay: Mutex::new(None),
            replay_loaded: AtomicBool::new(false),
            replay_stop: AtomicBool::new(false),
            replay_speed: AtomicU32::new(1.0f32.to_bits()),
            strokes: Mutex::new(Vec::new()),
            strokes_gen: AtomicU64::new(0),
            launches: AtomicU64::new(0),
            hardware: AtomicBool::new(false),
            call,
            chapters: Mutex::new(Vec::new()),
            play_order: Mutex::new(Vec::new()),
            titles: Mutex::new(Vec::new()),
            last_pic_ms: AtomicU64::new(clock_ms()),
            signal_watched: AtomicBool::new(false),
            children: Mutex::new(Vec::new()),
            playout,
        })
    }

    /// The latest picture as RGBA, whatever the source made it as. An NV12
    /// one is converted once and kept while it is the latest asked for.
    pub fn latest(&self) -> Option<Arc<Frame>> {
        match self.latest_picture()? {
            InputPicture::Rgba(f) => Some(f),
            InputPicture::Nv12(n) => Some(self.rgba_of(&n)),
        }
    }

    /// The latest picture in the form it came in.
    pub fn latest_picture(&self) -> Option<InputPicture> {
        match &self.playout {
            // Before the first picture reaches `P` there is none shown; then
            // `frame` is only what the input was seeded with (a placeholder),
            // as `publish` never writes it for a played-out input.
            Some(p) => {
                Playout::locked(p, |p| p.shown(playout::clock())).or_else(|| lock(&self.frame).clone())
            }
            None => lock(&self.frame).clone(),
        }
    }

    /// `n` as RGBA on the processor, made once however many ask.
    pub fn rgba_of(&self, n: &Arc<Nv12>) -> Arc<Frame> {
        let mut slot = lock(&self.converted);
        if let Some((from, f)) = &*slot
            && std::ptr::eq(from.as_ptr(), Arc::as_ptr(n))
        {
            return f.clone();
        }
        let mut f = Frame::for_overwrite(n.w, n.h);
        n.to_rgba(&mut f);
        let f = Arc::new(f);
        *slot = Some((Arc::downgrade(n), f.clone()));
        f
    }

    /// What the decoder said its pictures are in, once it has.
    pub(crate) fn set_matrix(&self, m: Matrix) {
        self.matrix.store(if m == Matrix::Bt601 { MATRIX_BT601 } else { MATRIX_BT709 }, Ordering::Relaxed);
    }

    /// The matrix to read the decoder's pictures in: what it said, and BT.709
    /// for the first pictures if its log is late.
    fn matrix(&self) -> Matrix {
        if self.matrix.load(Ordering::Relaxed) == MATRIX_BT601 { Matrix::Bt601 } else { Matrix::Bt709 }
    }

    pub(crate) fn set_deinterlace(&self, d: Deinterlace) {
        let n = match d {
            Deinterlace::Auto => DEINTERLACE_AUTO,
            Deinterlace::On => DEINTERLACE_ON,
            Deinterlace::Off => DEINTERLACE_OFF,
        };
        self.deinterlace.store(n, Ordering::Relaxed);
    }

    /// What the input's setting was when its source started.
    pub(crate) fn deinterlace(&self) -> Deinterlace {
        match self.deinterlace.load(Ordering::Relaxed) {
            DEINTERLACE_ON => Deinterlace::On,
            DEINTERLACE_OFF => Deinterlace::Off,
            _ => Deinterlace::Auto,
        }
    }

    /// The channels to play, told by the sound loop as they are chosen. The
    /// source follows at its next step, without losing its place.
    pub(crate) fn set_pick(&self, pick: Option<ChannelPick>) {
        let kept = pick.map_or(0, |p| {
            let [left, right] = p.sides().map(u32::from);
            left << 8 | right
        });
        self.pick.store(kept, Ordering::Relaxed);
    }

    pub(crate) fn pick(&self) -> Option<ChannelPick> {
        let kept = self.pick.load(Ordering::Relaxed);
        (kept != 0).then_some(ChannelPick { left: (kept >> 8) as u8, right: kept as u8 })
    }

    /// How many channels its source has, once known.
    pub fn channels(&self) -> Option<usize> {
        Some(self.channels.load(Ordering::Relaxed) as usize).filter(|n| *n > 0)
    }

    /// 0 when it is not known.
    pub(crate) fn set_channels(&self, n: usize) {
        self.channels.store(n as u32, Ordering::Relaxed);
    }

    /// Whether the mixer composes on the card, as it last told this input.
    pub(crate) fn on_card(&self) -> bool {
        self.on_card.load(Ordering::Relaxed)
    }

    pub fn seq(&self) -> u64 {
        let own = self.seq.load(Ordering::Acquire);
        own + self.playout.as_ref().map_or(0, |p| Playout::locked(p, |p| p.changes(playout::clock())))
    }

    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }

    /// The sound loop's measure of this input's level.
    pub fn set_peak(&self, peak: f32) {
        self.peak.store(peak.to_bits(), Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// Where the input stands on its timeline, in milliseconds: a file's
    /// position, a countdown's time gone.
    pub fn pos_ms(&self) -> u64 {
        self.pos_ms.load(Ordering::Relaxed)
    }

    /// How long its timeline lasts, 0 until known.
    pub fn dur_ms(&self) -> u64 {
        self.dur_ms.load(Ordering::Relaxed)
    }

    /// The item shown of a list, photos, a presentation or a DVD, from 0.
    pub fn item(&self) -> u64 {
        self.item.load(Ordering::Relaxed)
    }

    /// How many items it has, 0 until known.
    pub fn items(&self) -> u64 {
        self.items.load(Ordering::Relaxed)
    }

    /// The item chosen to go on air next, if one was.
    pub fn chosen_next(&self) -> Option<u64> {
        u64::try_from(self.chosen_next.load(Ordering::Relaxed)).ok()
    }

    /// Chooses the item that goes on air next, or none to follow the order.
    pub fn choose_next(&self, n: Option<u64>) {
        let n = n.and_then(|n| i64::try_from(n).ok()).unwrap_or(-1);
        self.chosen_next.store(n, Ordering::Relaxed);
    }

    /// What goes on air next: the item chosen, otherwise the one after the
    /// item shown. None past the last one, or before the items are known.
    pub fn next_item(&self) -> Option<u64> {
        let count = self.items();
        let next = self.chosen_next().unwrap_or(self.item() + 1);
        (next < count).then_some(next)
    }

    /// A picture of what goes on air next, and a number that changes with it.
    pub fn next_picture(&self) -> (u64, Option<Arc<Frame>>) {
        lock(&self.next_picture).clone()
    }

    pub(crate) fn set_next_picture(&self, f: Option<Frame>) {
        // Counted across inputs: a restarted one must not reuse a number the
        // window already drew for the one it replaced.
        static CHANGES: AtomicU64 = AtomicU64::new(1);
        *lock(&self.next_picture) = (CHANGES.fetch_add(1, Ordering::Relaxed), f.map(Arc::new));
    }

    /// How many times playback or a countdown has reached its end.
    pub fn completions(&self) -> u64 {
        self.completions.load(Ordering::Relaxed)
    }

    /// Processes started for this input so far.
    pub fn launches(&self) -> u64 {
        self.launches.load(Ordering::Relaxed)
    }

    /// Whether the running decoder was asked to use the graphics card.
    pub fn hardware(&self) -> bool {
        self.hardware.load(Ordering::Relaxed)
    }

    /// A running list's files in the order it plays them, shuffled or not.
    pub fn play_order(&self) -> Vec<String> {
        lock(&self.play_order).clone()
    }

    pub fn set_play_order(&self, paths: Vec<String>) {
        *lock(&self.play_order) = paths;
    }

    /// Where each chapter starts, as the decoder announced them.
    pub fn chapters(&self) -> Vec<u64> {
        lock(&self.chapters).clone()
    }

    /// What a DVD holds, once read from the disc.
    pub fn titles(&self) -> Vec<crate::dvd::Title> {
        lock(&self.titles).clone()
    }

    pub fn is_showing(&self) -> bool {
        self.showing.load(Ordering::Relaxed)
    }

    /// Told by the mixer, each tick, whether anyone watches this input.
    pub fn set_showing(&self, showing: bool) {
        self.showing.store(showing, Ordering::Relaxed);
    }

    /// Asks the input to play, pause, move or jump. The source thread does it
    /// at its next step; an input without a timeline or items lets it be.
    pub fn control(&self, t: Transport) {
        let at = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        match t {
            Transport::Play => self.playing.store(true, Ordering::Relaxed),
            Transport::Pause => self.playing.store(false, Ordering::Relaxed),
            Transport::Toggle => {
                self.playing.fetch_xor(true, Ordering::Relaxed);
            }
            Transport::Seek(ms) => self.seek_ms.store(at(ms), Ordering::Relaxed),
            Transport::Select(n) => self.select.store(at(n), Ordering::Relaxed),
            Transport::Stop => {
                self.playing.store(false, Ordering::Relaxed);
                self.seek_ms.store(0, Ordering::Relaxed);
            }
            Transport::Length(ms) => {
                self.dur_ms.store(ms, Ordering::Relaxed);
                self.seek_ms.store(0, Ordering::Relaxed);
            }
        }
    }

    /// The position last asked for, once: asking again gives nothing until
    /// another is asked for.
    pub(crate) fn take_seek(&self) -> Option<u64> {
        u64::try_from(self.seek_ms.swap(-1, Ordering::Relaxed)).ok()
    }

    /// The item last asked for, once.
    pub(crate) fn take_select(&self) -> Option<u64> {
        u64::try_from(self.select.swap(-1, Ordering::Relaxed)).ok()
    }

    /// Whether an item was asked for and not taken yet.
    pub(crate) fn select_pending(&self) -> bool {
        self.select.load(Ordering::Relaxed) >= 0
    }

    /// The source's own word on where it stands.
    pub(crate) fn set_position(&self, ms: u64) {
        self.pos_ms.store(ms, Ordering::Relaxed);
    }

    pub(crate) fn set_duration(&self, ms: u64) {
        self.dur_ms.store(ms, Ordering::Relaxed);
    }

    pub(crate) fn set_item(&self, n: u64) {
        self.item.store(n, Ordering::Relaxed);
    }

    pub(crate) fn set_items(&self, n: u64) {
        self.items.store(n, Ordering::Relaxed);
    }

    /// The timeline reached its end once more.
    pub(crate) fn completed(&self) {
        self.completions.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_hardware(&self, on: bool) {
        self.hardware.store(on, Ordering::Relaxed);
    }

    pub(crate) fn set_titles(&self, titles: Vec<crate::dvd::Title>) {
        *lock(&self.titles) = titles;
    }

    /// Where chapter `n` (from 0) starts, if the decoder announced it.
    pub(crate) fn chapter_start(&self, n: u64) -> Option<u64> {
        let n = usize::try_from(n).ok()?;
        lock(&self.chapters).get(n).copied()
    }

    /// Keeps the current item on the chapter that holds the position.
    pub(crate) fn follow_chapter(&self) {
        let chapters = lock(&self.chapters);
        let pos = self.pos_ms();
        self.set_items(chapters.len() as u64);
        let at = chapters.iter().rposition(|&start| start <= pos).unwrap_or(0);
        self.set_item(at as u64);
    }

    /// Plays a replay clip on the Replay input.
    pub fn play_replay(&self, play: ReplayPlay) {
        let mut waiting = lock(&self.replay);
        self.set_replay_speed(play.speed);
        self.replay_stop.store(false, Ordering::Relaxed);
        self.replay_loaded.store(true, Ordering::Relaxed);
        self.playing.store(true, Ordering::Relaxed);
        *waiting = Some(play);
    }

    /// Whether a clip is playing, paused or about to.
    pub fn replay_loaded(&self) -> bool {
        self.replay_loaded.load(Ordering::Relaxed)
    }

    /// Ends the clip where it is; its last picture stays.
    pub fn stop_replay(&self) {
        let mut waiting = lock(&self.replay);
        *waiting = None;
        self.replay_stop.store(true, Ordering::Relaxed);
    }

    pub(crate) fn replay_stopped(&self) -> bool {
        self.replay_stop.load(Ordering::Relaxed)
    }

    /// The clip is over, unless another was asked for meanwhile.
    pub(crate) fn end_replay(&self) {
        let waiting = lock(&self.replay);
        if waiting.is_none() {
            self.replay_loaded.store(false, Ordering::Relaxed);
            self.playing.store(false, Ordering::Relaxed);
        }
    }

    pub fn set_replay_speed(&self, speed: f32) {
        self.replay_speed.store(speed.max(0.01).to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn replay_speed(&self) -> f32 {
        f32::from_bits(self.replay_speed.load(Ordering::Relaxed))
    }

    /// The clip asked for, once.
    pub(crate) fn take_replay(&self) -> Option<ReplayPlay> {
        lock(&self.replay).take()
    }

    /// Whether another clip was asked for meanwhile.
    pub(crate) fn replay_waiting(&self) -> bool {
        lock(&self.replay).is_some()
    }

    /// Adds a mark to a telestrator, which draws it at its next step.
    pub(crate) fn add_stroke(&self, s: Stroke) {
        lock(&self.strokes).push(s);
        self.strokes_gen.fetch_add(1, Ordering::Release);
    }

    /// Takes a telestrator's last mark away, or all of them.
    pub(crate) fn clear_strokes(&self, last_only: bool) {
        let mut list = lock(&self.strokes);
        if last_only {
            list.pop();
        } else {
            list.clear();
        }
        self.strokes_gen.fetch_add(1, Ordering::Release);
    }

    pub fn status(&self) -> Option<String> {
        lock(&self.status).clone()
    }

    pub fn note(&self) -> Option<String> {
        lock(&self.note).clone()
    }

    pub(crate) fn set_note(&self, note: Option<String>) {
        *lock(&self.note) = note;
    }

    pub(crate) fn set_status(&self, s: impl Into<String>) {
        *lock(&self.status) = Some(s.into());
    }

    pub(crate) fn clear_status(&self) {
        *lock(&self.status) = None;
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Waits `d`, looking now and then whether the input was stopped meanwhile.
    /// Returns false, at once, when it was: a supervisor waiting to try again
    /// must not outlive its input by the length of its wait.
    pub(crate) fn rest(&self, d: Duration) -> bool {
        let until = Instant::now() + d;
        loop {
            if self.stopped() {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            thread::sleep(left.min(REST_SLICE));
        }
    }

    /// Shows a picture made elsewhere, as a Video Delay's: nothing changes,
    /// and nothing is composed again, while it is the same one.
    pub fn show(&self, f: Option<Arc<Frame>>) {
        let mut slot = lock(&self.frame);
        let same = match (&*slot, &f) {
            (Some(InputPicture::Rgba(a)), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            *slot = f.map(InputPicture::Rgba);
            self.seq.fetch_add(1, Ordering::Release);
            self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
        }
    }

    /// What the input shows until its source has its first picture.
    pub(super) fn seed(&self, f: Option<Arc<Frame>>) {
        *lock(&self.frame) = f.map(InputPicture::Rgba);
    }

    /// Told by the mixer, each tick, whether this input should be sending
    /// pictures now (a live source, or a file that is playing). The wait
    /// starts when it becomes so: a clip resumed after a long pause is not
    /// late, and neither is a source nobody expected anything from.
    pub fn watch_signal(&self, watched: bool) {
        self.watch_signal_at(watched, clock_ms());
    }

    pub(super) fn watch_signal_at(&self, watched: bool, now: u64) {
        if self.signal_watched.swap(watched, Ordering::Relaxed) != watched && watched {
            self.last_pic_ms.fetch_max(now, Ordering::Relaxed);
        }
    }

    /// Puts the last new picture back to `ms`, for a session that has ended:
    /// what it sent after going quiet was its last picture repeated as it
    /// closed, not a sign of life.
    pub(super) fn picture_lost_at(&self, ms: u64) {
        self.last_pic_ms.fetch_min(ms, Ordering::Relaxed);
    }

    /// For tests: makes the last picture `ms` older than it is.
    #[cfg(test)]
    pub(crate) fn age_picture(&self, ms: u64) {
        let was = self.last_pic_ms.load(Ordering::Relaxed);
        self.last_pic_ms.store(was.saturating_sub(ms), Ordering::Relaxed);
    }

    /// For tests: whether the mixer has judged this input one to watch.
    #[cfg(test)]
    pub(crate) fn signal_is_watched(&self) -> bool {
        self.signal_watched.load(Ordering::Relaxed)
    }

    /// Whole seconds without a new picture, once that is long enough to
    /// matter and the input is one that should be moving. The last picture
    /// stays in place: this only says it is no longer fresh.
    pub fn no_signal_secs(&self) -> Option<u64> {
        self.no_signal_secs_at(clock_ms())
    }

    pub(super) fn no_signal_secs_at(&self, now: u64) -> Option<u64> {
        if !self.signal_watched.load(Ordering::Relaxed) {
            return None;
        }
        let quiet = now.saturating_sub(self.last_pic_ms.load(Ordering::Relaxed));
        (quiet >= NO_SIGNAL_AFTER_MS).then_some(quiet / 1000)
    }

    /// Returns the buffer it replaced when nobody else still uses it.
    pub fn publish(&self, f: Frame) -> Option<Frame> {
        match self.publish_slot(Slot::Rgba(f))? {
            Slot::Rgba(f) => Some(f),
            Slot::Nv12(_) => None,
        }
    }

    /// `publish` for a picture made as NV12, as a decoder pipes it.
    #[cfg(test)]
    pub(crate) fn publish_nv12(&self, n: Nv12) -> Option<Nv12> {
        match self.publish_slot(Slot::Nv12(n))? {
            Slot::Nv12(n) => Some(n),
            Slot::Rgba(_) => None,
        }
    }

    /// Shows a picture, RGBA or NV12 (read in the matrix the decoder's log
    /// named), and returns the buffer it replaced when it is of the same kind
    /// and nobody else still uses it.
    pub(crate) fn publish_slot(&self, s: Slot) -> Option<Slot> {
        let s = match s {
            Slot::Nv12(mut n) => {
                n.matrix = self.matrix();
                let size = self.source_size.load(Ordering::Relaxed);
                if size != 0 {
                    n.fit =
                        crate::nv12::fitted((size >> 32) as usize, (size & 0xffff_ffff) as usize, n.w, n.h);
                }
                Slot::Nv12(n)
            }
            rgba => rgba,
        };
        // A picture arriving is what the no-signal watch counts, shown yet or not.
        self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
        if let Some(p) = &self.playout {
            return Playout::locked(p, |p| match s {
                Slot::Rgba(f) => p.picture(playout::clock(), f).map(Slot::Rgba),
                Slot::Nv12(n) => p.picture_nv12(playout::clock(), n).map(Slot::Nv12),
            });
        }
        let old = lock(&self.frame).replace(s.shown());
        self.seq.fetch_add(1, Ordering::Release);
        old.and_then(Slot::reclaim)
    }

    /// Time left, up to the out point if there is one.
    pub fn remaining_ms(&self) -> u64 {
        let end = self.end_ms.load(Ordering::Relaxed);
        let end = if end > 0 { end } else { self.dur_ms() };
        end.saturating_sub(self.pos_ms())
    }

    /// Where this input stands, for a replacement source to carry on from.
    pub fn resume(&self) -> Resume {
        Resume { playing: self.is_playing(), pos_ms: self.pos_ms(), item: self.item() }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.kill_children();
    }

    pub(crate) fn adopt(&self, child: Child) {
        self.launches.fetch_add(1, Ordering::Relaxed);
        lock(&self.children).push(child);
    }

    /// Whether the child with this id stopped with an error. A child that has
    /// closed its output exits right after, so this waits only briefly: one
    /// still running after that is hung (a stuck driver) and counts as bad.
    pub(crate) fn ended_badly(&self, pid: u32) -> bool {
        self.ended_badly_within(pid, Duration::from_secs(2))
    }

    pub(super) fn ended_badly_within(&self, pid: u32, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(c) = lock(&self.children).iter_mut().find(|c| c.id() == pid) {
                match c.try_wait() {
                    Ok(Some(status)) => return !status.success(),
                    Ok(None) => {}
                    Err(_) => return false,
                }
            } else {
                return false;
            }
            if Instant::now() > deadline {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// How the decoders stand, for the log: exit status, or "still running".
    pub(crate) fn exit_note(&self) -> String {
        let mut children = lock(&self.children);
        let notes: Vec<String> = children
            .iter_mut()
            .map(|c| match c.try_wait() {
                Ok(Some(status)) => format!("exited, {status}"),
                Ok(None) => "still running".into(),
                Err(e) => format!("state unknown: {e}"),
            })
            .collect();
        if notes.is_empty() { "no process".into() } else { notes.join(", ") }
    }

    /// Process ids of the running decoders, for `--selftest` to break them.
    pub(crate) fn child_ids(&self) -> Vec<u32> {
        lock(&self.children).iter().map(Child::id).collect()
    }

    pub(crate) fn kill_children(&self) {
        lock(&self.children).drain(..).for_each(end_child);
    }

    /// Ends the child with this id alone: a file's sound is decoded apart
    /// from its pictures.
    pub(crate) fn kill_child(&self, pid: u32) {
        lock(&self.children).extract_if(.., |c| c.id() == pid).for_each(end_child);
    }
}

/// Ends a child on the side, as that can take a moment.
fn end_child(mut c: Child) {
    thread::spawn(move || {
        crate::platform::end_process_tree(&mut c);
        let _ = c.wait();
    });
}
