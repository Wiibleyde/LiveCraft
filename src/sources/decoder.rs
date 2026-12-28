use super::*;
use std::process::{ChildStdout, Command};

/// How a decoder's log is read.
pub(crate) enum Log {
    /// On the side, for the file's length, its chapters and the last line.
    Read,
    /// The same, each line also shown to the closure as it arrives.
    Noting(Box<dyn Fn(&str) + Send>),
    /// For the channels of its sound alone: a second decoder of a file whose
    /// first one reads the rest.
    Sound,
}

/// One ffmpeg run for an input: started, its log read on the side, and
/// adopted by the input, so stopping the input ends it.
pub(crate) struct Session {
    /// What ffmpeg pipes: pictures or sound.
    pub(crate) out: ChildStdout,
    pub(crate) pid: u32,
    /// ffmpeg's last log line, as far as read.
    pub(crate) log: Arc<Mutex<String>>,
    /// Finishes once ffmpeg's last log line has been read.
    pub(crate) reader: Option<thread::JoinHandle<()>>,
}

impl Session {
    /// Starts `cmd` piping to this program. When ffmpeg cannot be started the
    /// input says so, and there is no session.
    pub(crate) fn start(rt: &Arc<InputRt>, mut cmd: Command, log: Log) -> Option<Session> {
        let mut child = match cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(_) => {
                rt.set_status(ffmpeg_missing());
                return None;
            }
        };
        let (log, reader) = match log {
            Log::Read => watch_log(rt, &mut child, |_| {}),
            Log::Noting(note) => watch_log(rt, &mut child, note),
            Log::Sound => {
                watch_channels(rt, &mut child);
                Default::default()
            }
        };
        let (out, pid) = (child.stdout.take(), child.id());
        // Adopted first: a child given up on is still ended with the input.
        rt.adopt(child);
        Some(Session { out: out?, pid, log, reader })
    }

    /// ffmpeg's last log line, as far as read.
    pub(crate) fn last_line(&self) -> String {
        lock(&self.log).clone()
    }
}

/// How a running decoder's pipe follows what the compositor works on (see
/// `Pipe`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Follow {
    /// A camera, stream or screen pipes what composes, whichever way it changed.
    Live,
    /// A file leaves NV12 when the card is lost. One piping RGBA has alpha, or
    /// started before the card was found, and stays so until it starts again.
    File,
}

impl Follow {
    /// Whether a decoder piping `pipe` must start again to pipe what composes now.
    pub(crate) fn stale(self, pipe: Pipe, on_card: bool, w: usize, h: usize) -> bool {
        match self {
            Follow::Live => pipe != Pipe::live(on_card, w, h),
            Follow::File => pipe == Pipe::Nv12 && !on_card,
        }
    }
}

/// A decoder's pictures, read one at a time into buffers the input hands back.
pub(crate) struct Pictures {
    slot: Slot,
    pipe: Pipe,
    follow: Follow,
    w: usize,
    h: usize,
    got_any: bool,
}

impl Pictures {
    pub(crate) fn new(pipe: Pipe, follow: Follow, w: usize, h: usize) -> Self {
        Self { slot: Slot::new(pipe, w, h), pipe, follow, w, h, got_any: false }
    }

    /// Whether a picture has come yet.
    pub(crate) fn got_any(&self) -> bool {
        self.got_any
    }

    /// The mixer found the card after this started on RGBA, or lost it after
    /// it started on NV12: the decoder must start again to pipe what the
    /// compositor now works on. The source itself loses a moment only.
    pub(crate) fn stale(&self, rt: &InputRt) -> bool {
        self.follow.stale(self.pipe, rt.on_card(), self.w, self.h)
    }

    /// Reads the next picture from `out` and shows it; false once the pipe
    /// closed. The first one clears whatever the input was saying.
    pub(crate) fn next(&mut self, rt: &InputRt, out: &mut impl Read) -> bool {
        let size = self.pipe.bytes(self.w, self.h);
        if out.read_exact(&mut self.slot.bytes()[..size]).is_err() {
            return false;
        }
        if !self.got_any {
            self.got_any = true;
            rt.clear_status();
        }
        let read = std::mem::replace(&mut self.slot, Slot::Rgba(Frame::new(0, 0)));
        self.slot = read.publish(rt, self.w, self.h);
        true
    }
}

/// Waits until `worker` has finished, at most `limit`, and says whether it
/// did. One still running is left to finish on its own.
pub(crate) fn join_within(worker: Option<thread::JoinHandle<()>>, limit: Duration) -> bool {
    let Some(worker) = worker else { return true };
    let deadline = Instant::now() + limit;
    while !worker.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = worker.join();
    true
}
