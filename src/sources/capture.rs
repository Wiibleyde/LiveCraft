use super::*;

/// Watches when a session's pictures arrive, to tell a source that is still
/// sending from one that went quiet and then closed. When a stream dies, ffmpeg
/// waits for its own timeout and then flushes the last picture again on the
/// way out; that late picture must not count as the signal coming back.
pub(super) struct QuietTail {
    last: Option<u64>,
    /// When the last picture before the latest quiet spell arrived.
    before_quiet: Option<u64>,
    since_quiet: u32,
}

/// A gap this long between two pictures is a quiet spell, not jitter.
pub(super) const QUIET_GAP_MS: u64 = 1_000;

impl QuietTail {
    pub(super) fn new() -> Self {
        Self { last: None, before_quiet: None, since_quiet: 0 }
    }

    pub(super) fn picture(&mut self, now: u64) {
        if let Some(last) = self.last.filter(|&l| now.saturating_sub(l) >= QUIET_GAP_MS) {
            (self.before_quiet, self.since_quiet) = (Some(last), 0);
        }
        self.since_quiet += 1;
        self.last = Some(now);
    }

    /// Once the session has ended: when its pictures really stopped, if all it
    /// sent after its last quiet spell was less than a second of pictures.
    pub(super) fn stopped_at(&self, fps: u32) -> Option<u64> {
        self.before_quiet.filter(|_| self.since_quiet <= fps.max(1))
    }
}

/// How long a stream on the graphics card may show nothing before the card is
/// blamed. A decoder failing there can go quiet instead of ending ffmpeg.
pub(super) const CARD_STALL: Duration = Duration::from_secs(5);

/// Ends the session when pictures stop for too long while ffmpeg still runs.
/// Returns whether that happened.
pub(super) fn stall_guard(rt: &Arc<InputRt>, over: Arc<AtomicBool>) -> Arc<AtomicBool> {
    let stalled = Arc::new(AtomicBool::new(false));
    let (rt, flag) = (rt.clone(), stalled.clone());
    thread::spawn(move || {
        let mut seq = rt.seq();
        let (mut seen, mut since) = (false, Instant::now());
        while !over.load(Ordering::Relaxed) && !rt.stopped() {
            thread::sleep(Duration::from_millis(100));
            if rt.seq() != seq {
                (seq, seen, since) = (rt.seq(), true, Instant::now());
            } else if seen && since.elapsed() > CARD_STALL {
                flag.store(true, Ordering::Relaxed);
                rt.kill_children();
                return;
            }
        }
    });
    stalled
}

/// Why a session ended, for the log: a restart should never be a mystery.
pub(super) fn restart_reason(stalled: bool, got_any: bool, exit: &str) -> String {
    if stalled {
        format!("no new picture for {} s (stall guard)", CARD_STALL.as_secs())
    } else if got_any {
        format!("the decoder closed its output ({exit})")
    } else {
        format!("the decoder ended before any picture ({exit})")
    }
}

/// Where a network input stands between the card and software.
///
/// A stream that shows nothing on the card is tried once in software at once.
/// If software shows nothing either, the stream is unreachable and the card
/// was not to blame: from then on there is one try per round, with a growing
/// wait, instead of two. A card whose session goes quiet is handed to
/// software for that round; it is blamed for the whole run only when that
/// happens twice in a row, as one quiet spell may just be the sender.
pub(super) struct CardState {
    pub(super) on_card: bool,
    /// The session running is software standing in for the card.
    trial: bool,
    pub(super) stalls: u32,
    unreachable: bool,
    misses: u32,
}

/// What to do after a session ended.
#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Now,
    After(Duration),
}

impl CardState {
    pub(super) fn new(card: bool) -> Self {
        Self { on_card: card, trial: false, stalls: 0, unreachable: false, misses: 0 }
    }

    fn backoff(&self) -> Duration {
        Duration::from_secs(2u64 << self.misses.min(4))
    }

    pub(super) fn after(&mut self, ran_on_card: bool, got_any: bool, stalled: bool) -> Next {
        let wait = Next::After(Duration::from_secs(2));
        if got_any {
            (self.unreachable, self.misses) = (false, 0);
        }
        if ran_on_card {
            if stalled {
                self.stalls += 1;
                (self.on_card, self.trial) = (false, true);
                Next::Now
            } else if got_any {
                self.stalls = 0;
                wait
            } else if self.unreachable {
                self.misses += 1;
                Next::After(self.backoff())
            } else {
                (self.on_card, self.trial) = (false, true);
                Next::Now
            }
        } else if self.trial {
            self.trial = false;
            if got_any {
                self.on_card = self.stalls < 2;
                wait
            } else {
                (self.on_card, self.unreachable) = (true, true);
                self.misses += 1;
                Next::After(self.backoff())
            }
        } else {
            wait
        }
    }
}

/// A camera, opened at the show's size and rate when it offers them. The
/// device is asked what it can do here, on the input's own thread: the mixer
/// never waits for it.
pub(super) fn run_camera(rt: &Arc<InputRt>, device: &str, mode: &str, w: usize, h: usize, fps: u32) {
    let plain = crate::platform::camera_input(device);
    // Only DirectShow lists modes; elsewhere the device is opened as before.
    if !cfg!(windows) {
        return run_capture_with(rt, plain, None, None, w, h, fps, None, Some(Origin::Capture));
    }
    rt.set_status(t!("sources.reading_modes"));
    let modes = crate::capture_mode::modes(device);
    rt.clear_status();
    if rt.stopped() {
        return;
    }
    let want = crate::capture_mode::Want { w: w as u32, h: h as u32, fps: fps as f64 };
    let plan = crate::capture_mode::plan(&modes, want, mode);
    let with_mode = crate::capture_mode::with_options(&plain, &plan.options);
    run_capture_with(rt, with_mode, Some(plain), plan.note, w, h, fps, None, Some(Origin::Capture));
}

pub(crate) fn run_capture(
    rt: &Arc<InputRt>,
    input_args: Vec<String>,
    w: usize,
    h: usize,
    fps: u32,
    card: Option<Hardware>,
) {
    run_capture_as(rt, input_args, w, h, fps, card, None);
}

/// `run_capture` for a source that may be interlaced: `origin` says how
/// its pictures can be told so (see `deinterlace`); none leaves them alone.
pub(crate) fn run_capture_as(
    rt: &Arc<InputRt>,
    input_args: Vec<String>,
    w: usize,
    h: usize,
    fps: u32,
    card: Option<Hardware>,
    origin: Option<Origin>,
) {
    run_capture_with(rt, input_args, None, None, w, h, fps, card, origin);
}

/// `fallback` is tried at once, once, when a session with `input_args` ends
/// before any picture; `note` is shown while `input_args` are in use.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_capture_with(
    rt: &Arc<InputRt>,
    input_args: Vec<String>,
    fallback: Option<Vec<String>>,
    note: Option<String>,
    w: usize,
    h: usize,
    fps: u32,
    card: Option<Hardware>,
    origin: Option<Origin>,
) {
    let mut state = CardState::new(card.is_some());
    let mut tries = crate::capture_mode::Fallback::new(fallback.is_some());
    // Set once a stream proves to carry no sound. It is kept until the input
    // starts again, which is when the URL or source may have changed. A stream
    // whose sound starts later than ffmpeg's probe also counts as silent, and
    // stays so until then.
    let mut no_audio = false;
    while !rt.stopped() {
        let pipe = Pipe::live(rt.on_card.load(Ordering::Relaxed), w, h);
        let size = pipe.bytes(w, h);
        let session_card = card.filter(|_| state.on_card);
        let plain = tries.plain();
        let input_args = match (&fallback, plain) {
            (Some(plain_args), true) => plain_args,
            _ => &input_args,
        };
        rt.set_note(if plain { Some(t!("sources.camera_mode_default").to_string()) } else { note.clone() });
        let mut cmd = crate::ffmpeg::command();
        cmd.args(session_card.unwrap_or_default());
        rt.hardware.store(session_card.is_some(), Ordering::Relaxed);
        cmd.args(input_args);
        // A network input played by stream time (`playout`) has its pictures
        // and sound laid on one clock from zero, gaps filled: picture n is
        // at n / fps and sound frame m at m / 48000, whatever the sender's
        // muxing, which is what the play position steers by.
        let timed = rt.playout.is_some();
        if let Some(p) = &rt.playout {
            // Together: the ring's counts and the playout's are one position.
            Playout::locked(p, |p| p.reset());
            if let Some(r) = &rt.audio {
                r.clear();
            }
        }
        let vf = input_filter(w, h, fps, pipe, rt.deinterlace(), origin, timed);
        cmd.args(["-map", "0:v:0", "-vf", &vf]);
        if timed {
            cmd.args(["-fps_mode", "cfr"]);
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", pipe.pix_fmt(), "pipe:1"]);
        // Sound leaves over a local socket: stdout already carries pictures.
        let audio_port =
            if rt.audio.is_some() && !no_audio { TcpListener::bind("127.0.0.1:0").ok() } else { None };
        let sends_audio = audio_port.is_some();
        if let Some(port) = audio_port.as_ref().and_then(|l| l.local_addr().ok()).map(|a| a.port()) {
            cmd.args(["-map", "0:a:0?"]);
            if timed {
                cmd.args(["-af", "aresample=async=1:first_pts=0"]);
            }
            cmd.args(["-f", "s16le", "-ar", "48000", "-ac", "2"]);
            cmd.arg(format!("tcp://127.0.0.1:{port}"));
        }
        let spawned = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(_) => {
                rt.set_status(ffmpeg_missing());
                return;
            }
        };
        let no_audio_seen = Arc::new(AtomicBool::new(false));
        let seen = no_audio_seen.clone();
        let (log, reader) = watch_log_noting(rt, &mut child, move |line| {
            if lacks_audio_stream(line) {
                seen.store(true, Ordering::Relaxed);
            }
        });
        let mut out = child.stdout.take().unwrap();
        rt.adopt(child);
        let over = Arc::new(AtomicBool::new(false));
        let stalled = session_card.map(|_| stall_guard(rt, over.clone()));
        let began = Instant::now();
        if let Some(listener) = audio_port {
            let worker = rt.clone();
            thread::spawn(move || {
                let _ = listener.set_nonblocking(true);
                let deadline = Instant::now() + Duration::from_secs(20);
                while Instant::now() < deadline && !worker.stopped() {
                    match listener.accept() {
                        Ok((sock, _)) => {
                            let _ = sock.set_nonblocking(false);
                            pump_audio(&worker, sock, None);
                            return;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(50)),
                    }
                }
            });
        }
        let mut buf = Slot::new(pipe, w, h);
        let (mut got_any, mut switched) = (false, false);
        let mut tail = QuietTail::new();
        while !rt.stopped() {
            if out.read_exact(&mut buf.bytes()[..size]).is_err() {
                break;
            }
            if !got_any {
                got_any = true;
                rt.clear_status();
            }
            tail.picture(clock_ms());
            buf = buf.publish(rt, w, h);
            // The mixer found the card after this started on RGBA, or lost it
            // after it started on NV12: start again to pipe what the
            // compositor now works on. The source itself loses a moment only.
            if pipe != Pipe::live(rt.on_card.load(Ordering::Relaxed), w, h) {
                switched = true;
                break;
            }
        }
        over.store(true, Ordering::Relaxed);
        let exit = rt.exit_note();
        rt.kill_children();
        if rt.stopped() {
            return;
        }
        if switched {
            continue;
        }
        if let Some(at) = tail.stopped_at(fps) {
            rt.picture_lost_at(at);
        }
        // The refusal is a line of the log, read on its own thread: the
        // pictures can end before that thread has seen it.
        if sends_audio {
            log_read_to_end(reader, Duration::from_secs(3));
        }
        if sends_audio && no_audio_seen.load(Ordering::Relaxed) {
            // The sound output was refused, so this session never sent a
            // picture. Start again with pictures alone. This is not a fault
            // of the card, the stream or the mode, so the card state and the
            // mode retries are left as they are.
            no_audio = true;
            continue;
        }
        if tries.after(got_any) {
            continue;
        }
        let stalled = stalled.is_some_and(|s| s.load(Ordering::Relaxed));
        let next = state.after(session_card.is_some(), got_any, stalled);
        eprintln!(
            "input restart (start #{}): {} (on card: {}, ran {:.1} s, next: {:?}); last ffmpeg line: {}",
            rt.launches.load(Ordering::Relaxed),
            restart_reason(stalled, got_any, &exit),
            session_card.is_some(),
            began.elapsed().as_secs_f32(),
            next,
            plain_line(&log.lock().unwrap()),
        );
        if next == Next::Now {
            continue;
        }
        let why = plain_line(&log.lock().unwrap());
        rt.set_status(t!("sources.source_lost", reason = why));
        if let Next::After(wait) = next {
            thread::sleep(wait);
        }
    }
}
