use super::*;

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

/// Running state of one input, shared with the mixer and the UI.
pub struct InputRt {
    pub frame: Mutex<Option<InputPicture>>,
    /// The matrix the decoder's pictures are in, as one of `MATRIX_*`: read
    /// from ffmpeg's log as it opens the source.
    pub(super) matrix: AtomicU8,
    /// The source's size as the log gave it, width and height in the two
    /// halves, 0 until it has.
    pub(super) source_size: AtomicU64,
    /// The mixer composes on the card: what a decoder started now pipes. See `Pipe`.
    pub(crate) on_card: AtomicBool,
    /// The input's `Deinterlace` setting, as `deinterlace()` reads it.
    deinterlace: AtomicU8,
    /// The RGBA made of the NV12 picture last asked for, for those who need it.
    converted: Mutex<Option<(Weak<Nv12>, Arc<Frame>)>>,
    pub seq: AtomicU64,
    pub stop: AtomicBool,
    pub status: Mutex<Option<String>>,
    /// Something worth knowing about a source that works, such as the mode a
    /// camera was opened in when it is not the show's.
    pub note: Mutex<Option<String>>,
    pub playing: AtomicBool,
    pub pos_ms: AtomicU64,
    pub dur_ms: AtomicU64,
    pub seek_ms: AtomicI64,
    /// Asks a List, Photos or PowerPoint input to jump to an item.
    pub select: AtomicI64,
    pub item: AtomicU64,
    pub items: AtomicU64,
    /// On air, in preview or going to an output. A source nobody is watching
    /// only has its card to feed, and can do far less.
    pub showing: AtomicBool,
    /// Where playback stops short of the end of the file; 0 is the end.
    pub end_ms: AtomicU64,
    /// Counts each time playback or a countdown reached its end.
    pub completions: AtomicU64,
    pub audio: Option<Arc<Ring>>,
    pub peak: AtomicU32,
    pub replay: Mutex<Option<ReplayPlay>>,
    pub strokes: Mutex<Vec<Stroke>>,
    pub strokes_gen: AtomicU64,
    /// Processes started for this input. A source that keeps restarting
    /// shows here long before anyone notices a blink on air.
    pub launches: AtomicU64,
    /// The running decoder was asked to use the graphics card.
    pub hardware: AtomicBool,
    /// Only on a video call: what passes between the call and the desk.
    pub call: Option<Arc<crate::call::CallLink>>,
    /// Where each chapter starts, as the decoder announced them.
    pub chapters: Mutex<Vec<u64>>,
    /// What a DVD holds, read from the disc as it opens.
    pub titles: Mutex<Vec<crate::dvd::Title>>,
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

impl InputRt {
    pub(crate) fn new(with_audio: bool, playing: bool) -> Arc<Self> {
        Self::build(with_audio.then(|| Ring::new(1.0)), playing, None)
    }

    /// A video call's: it always runs, and passes sound both ways.
    pub(crate) fn for_call() -> Arc<Self> {
        // A conversation cannot wait: the sound loop keeps the guest's
        // sound near its margin, and sound that falls further behind than
        // the ring holds is dropped rather than heard late.
        Self::build(Some(Ring::new(0.3)), true, Some(Arc::default()))
    }

    fn build(audio: Option<Ring>, playing: bool, call: Option<Arc<crate::call::CallLink>>) -> Arc<Self> {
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
            showing: AtomicBool::new(true),
            end_ms: AtomicU64::new(0),
            completions: AtomicU64::new(0),
            audio: audio.map(Arc::new),
            peak: AtomicU32::new(0),
            replay: Mutex::new(None),
            strokes: Mutex::new(Vec::new()),
            strokes_gen: AtomicU64::new(0),
            launches: AtomicU64::new(0),
            hardware: AtomicBool::new(false),
            call,
            chapters: Mutex::new(Vec::new()),
            titles: Mutex::new(Vec::new()),
            last_pic_ms: AtomicU64::new(clock_ms()),
            signal_watched: AtomicBool::new(false),
            children: Mutex::new(Vec::new()),
            playout: None,
        })
    }

    /// A live network input, played by stream time. Its ring holds more than
    /// others', for the latency it may need (`playout`).
    pub(crate) fn for_network(fps: u32, buffer_ms: u32) -> Arc<Self> {
        let mut rt = Self::build(Some(Ring::new(2.5)), true, None);
        Arc::get_mut(&mut rt).unwrap().playout = Some(Mutex::new(Playout::new(fps, buffer_ms)));
        rt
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
            Some(p) => Playout::locked(p, |p| p.shown(playout::clock()))
                .or_else(|| self.frame.lock().unwrap().clone()),
            None => self.frame.lock().unwrap().clone(),
        }
    }

    /// `n` as RGBA on the processor, made once however many ask.
    pub fn rgba_of(&self, n: &Arc<Nv12>) -> Arc<Frame> {
        let mut slot = self.converted.lock().unwrap();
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

    pub fn seq(&self) -> u64 {
        let own = self.seq.load(Ordering::Acquire);
        own + self.playout.as_ref().map_or(0, |p| Playout::locked(p, |p| p.changes(playout::clock())))
    }

    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> Option<String> {
        self.status.lock().unwrap().clone()
    }

    pub fn note(&self) -> Option<String> {
        self.note.lock().unwrap().clone()
    }

    pub(crate) fn set_note(&self, note: Option<String>) {
        *self.note.lock().unwrap() = note;
    }

    pub(crate) fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap() = Some(s.into());
    }

    pub(crate) fn clear_status(&self) {
        *self.status.lock().unwrap() = None;
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Shows a picture made elsewhere, as a Video Delay's: nothing changes,
    /// and nothing is composed again, while it is the same one.
    pub fn show(&self, f: Option<Arc<Frame>>) {
        let mut slot = self.frame.lock().unwrap();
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
        if let Some(p) = &self.playout {
            // A picture arriving is what the no-signal watch counts, shown yet or not.
            self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
            return Playout::locked(p, |p| p.picture(playout::clock(), f));
        }
        let old = self.frame.lock().unwrap().replace(InputPicture::Rgba(Arc::new(f)));
        self.seq.fetch_add(1, Ordering::Release);
        self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
        match old {
            Some(InputPicture::Rgba(a)) => Arc::try_unwrap(a).ok(),
            _ => None,
        }
    }

    /// `publish` for a picture the decoder piped as NV12, read in the matrix
    /// its log named.
    pub(crate) fn publish_nv12(&self, mut n: Nv12) -> Option<Nv12> {
        n.matrix = self.matrix();
        let size = self.source_size.load(Ordering::Relaxed);
        if size != 0 {
            n.fit = crate::nv12::fitted((size >> 32) as usize, (size & 0xffff_ffff) as usize, n.w, n.h);
        }
        if let Some(p) = &self.playout {
            self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
            return Playout::locked(p, |p| p.picture_nv12(playout::clock(), n));
        }
        let old = self.frame.lock().unwrap().replace(InputPicture::Nv12(Arc::new(n)));
        self.seq.fetch_add(1, Ordering::Release);
        self.last_pic_ms.store(clock_ms(), Ordering::Relaxed);
        match old {
            Some(InputPicture::Nv12(a)) => Arc::try_unwrap(a).ok(),
            _ => None,
        }
    }

    /// Time left, up to the out point if there is one.
    pub fn remaining_ms(&self) -> u64 {
        let end = self.end_ms.load(Ordering::Relaxed);
        let end = if end > 0 { end } else { self.dur_ms.load(Ordering::Relaxed) };
        end.saturating_sub(self.pos_ms.load(Ordering::Relaxed))
    }

    /// Where this input stands, for a replacement source to carry on from.
    pub fn resume(&self) -> Resume {
        Resume {
            playing: self.is_playing(),
            pos_ms: self.pos_ms.load(Ordering::Relaxed),
            item: self.item.load(Ordering::Relaxed),
        }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.kill_children();
    }

    pub(crate) fn adopt(&self, child: Child) {
        self.launches.fetch_add(1, Ordering::Relaxed);
        self.children.lock().unwrap().push(child);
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
            if let Some(c) = self.children.lock().unwrap().iter_mut().find(|c| c.id() == pid) {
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
        let mut children = self.children.lock().unwrap();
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
        self.children.lock().unwrap().iter().map(Child::id).collect()
    }

    pub(crate) fn kill_children(&self) {
        for mut c in self.children.lock().unwrap().drain(..) {
            thread::spawn(move || {
                crate::platform::end_process_tree(&mut c);
                let _ = c.wait();
            });
        }
    }
}
