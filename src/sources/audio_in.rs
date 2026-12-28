use super::*;

/// How long the sound loop is given to fade a source's sound out before the
/// source is opened again. It takes a block every 20 ms.
const HUSH_LIMIT: Duration = Duration::from_millis(100);

/// Tells when a live source must be opened again because channels are now
/// chosen, or no longer are: ffmpeg then gives all of them, or two. Going from
/// one choice to another opens nothing. Its sound is faded out first.
pub(super) struct Reopen {
    /// Every channel is asked for, as this session started.
    wide: bool,
    since: Option<Instant>,
}

impl Reopen {
    /// For the session that starts, its sound let through.
    pub(super) fn new(rt: &InputRt) -> Self {
        if let Some(ring) = rt.audio.as_ref().filter(|r| r.hushing()) {
            ring.rise();
        }
        Self { wide: rt.pick().is_some(), since: None }
    }

    pub(super) fn wide(&self) -> bool {
        self.wide
    }

    /// Whether it is time, the sound having faded out. Asked at each step.
    pub(super) fn due(&mut self, rt: &InputRt, ring: &Ring) -> bool {
        if rt.pick().is_some() == self.wide {
            if self.since.take().is_some() {
                ring.rise();
            }
            return false;
        }
        ring.hush();
        ring.hushed() || self.since.get_or_insert_with(Instant::now).elapsed() > HUSH_LIMIT
    }
}

/// Sound from a device through ffmpeg, started again when it is lost. The
/// arguments are asked for at each start, as the device may have moved.
pub(crate) fn run_audio_capture(
    rt: &Arc<InputRt>,
    ring: &Ring,
    input: impl Fn() -> Vec<String>,
    lost: impl Fn(String) -> String,
) {
    while !rt.stopped() {
        let mut reopen = Reopen::new(rt);
        let mut cmd = crate::ffmpeg::command();
        cmd.args(input());
        if reopen.wide() {
            cmd.args(["-vn", "-af", &channels::every_filter()]).args(crate::pcm::s16_every_args());
            cmd.arg("pipe:1");
        } else {
            cmd.args(audio_out_args());
        }
        let Some(mut session) = Session::start(rt, cmd, Log::Read) else { return };
        let wide = reopen.wide();
        let mut again = false;
        let until = || {
            again = reopen.due(rt, ring);
            again
        };
        pump_audio(rt, ring, &mut session.out, Pumping { until, wide, from: None });
        rt.kill_children();
        if rt.stopped() {
            return;
        }
        if again {
            ring.clear();
            continue;
        }
        rt.set_status(lost(session.last_line()));
        if !rt.rest(Duration::from_secs(2)) {
            return;
        }
    }
}

/// ffmpeg's options for sound alone, piped as the rings take it.
pub(crate) fn audio_out_args() -> Vec<String> {
    let mut args = vec!["-vn".to_string()];
    args.extend(crate::pcm::s16_args());
    args.push("pipe:1".into());
    args
}

/// How a pump goes about it.
pub(crate) struct Pumping<U> {
    /// Asked at each step: whether to stop there, beside the input's own stop.
    pub until: U,
    /// ffmpeg pipes every channel (`channels::every_filter`), and the two the
    /// input plays are picked here.
    pub wide: bool,
    /// The sound takes the place of what waits in the ring, from this frame of
    /// its count (`Ring::splice`), instead of following it.
    pub from: Option<u64>,
}

/// Moves samples from a pipe to the ring. Waits when the ring is full, so a
/// paused file holds ffmpeg back instead of losing sound.
pub(crate) fn pump_audio(
    rt: &InputRt,
    ring: &Ring,
    mut out: impl Read,
    Pumping { mut until, wide, mut from }: Pumping<impl FnMut() -> bool>,
) {
    let count = if wide { ChannelPick::MOST as usize } else { 2 };
    let mut bytes = vec![0u8; 1920 * count];
    let mut samples = Vec::with_capacity(960 * count);
    let mut picker = Picker::default();
    let mut picked = Vec::new();
    let mut done = || rt.stopped() || until();
    let mut filled = 0;
    // Enough at once to fade into, for sound taking over in the ring.
    let least = |from: Option<u64>| if from.is_some() { FADE * 2 * count } else { 1 };
    while !done() {
        match out.read(&mut bytes[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
        if filled < least(from) {
            continue;
        }
        // Whole frames, as their channels are told apart by their place.
        let whole = if wide { filled - filled % (2 * count) } else { filled & !1 };
        samples.clear();
        crate::pcm::read_s16le(&bytes[..whole], &mut samples);
        bytes.copy_within(whole..filled, 0);
        filled -= whole;
        let stereo = if wide {
            picked.clear();
            let at = |n: usize, c: usize| samples[n * count + c];
            picker.read(rt.pick(), count, samples.len() / count, at, &mut picked);
            &picked
        } else {
            &samples
        };
        if let Some(at) = from {
            from = (!ring.splice(at, stereo)).then_some(at + stereo.len() as u64 / 2);
            continue;
        }
        while ring.room() < stereo.len() {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        ring.push(stereo);
        if let Some(p) = &rt.playout {
            Playout::locked(p, |p| p.sound(playout::clock(), ring.pushed()));
        }
    }
}
