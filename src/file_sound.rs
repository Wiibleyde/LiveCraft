//! The sound of a file, decoded by an ffmpeg of its own beside the pictures'.
//! Choosing other channels of it (`ChannelPick`) starts that one again and no
//! other, at the place being heard, while what waits goes on playing.

use crate::clock::AUDIO_RATE;
use crate::model::ChannelPick;
use crate::playback::Spec;
use crate::sources::{InputRt, Log, Pumping, Ring, Session, join_within, pump_audio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub struct FileSound {
    ring: Arc<Ring>,
    pick: Option<ChannelPick>,
    /// Frame `from` of the ring's count plays what the file has at `at_ms`:
    /// counted, as the pictures' position is not exactly where the sound is.
    from: u64,
    at_ms: u64,
    decoder: Decoder,
}

/// One run of ffmpeg, piped into the ring.
struct Decoder {
    pid: u32,
    stop: Arc<AtomicBool>,
    pump: Option<thread::JoinHandle<()>>,
}

impl Decoder {
    /// `from`: the frame of the ring its sound takes over at, or none to follow
    /// what is there.
    fn start(
        rt: &Arc<InputRt>,
        ring: &Arc<Ring>,
        spec: &Spec,
        at_ms: u64,
        pick: Option<ChannelPick>,
        log: Log,
        from: Option<u64>,
    ) -> Option<Self> {
        let mut cmd = crate::ffmpeg::command();
        cmd.args(spec.sound_args(at_ms, pick));
        let session = Session::start(rt, cmd, log)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (rt, ring, flag) = (rt.clone(), ring.clone(), stop.clone());
        let pid = session.pid;
        let pump = thread::spawn(move || {
            let until = || flag.load(Ordering::Relaxed);
            pump_audio(&rt, &ring, session.out, Pumping { until, wide: false, from });
        });
        Some(Self { pid, stop, pump: Some(pump) })
    }

    /// Lets the pump finish, so nothing old lands in the ring after this.
    fn end(&mut self, rt: &InputRt) {
        self.stop.store(true, Ordering::Relaxed);
        rt.kill_child(self.pid);
        join_within(self.pump.take(), Duration::from_millis(500));
    }
}

impl FileSound {
    /// Decodes from `at_ms`, after what the ring still holds.
    pub fn start(rt: &Arc<InputRt>, ring: &Arc<Ring>, spec: &Spec, at_ms: u64, log: Log) -> Option<Self> {
        let (pick, from) = (rt.pick(), ring.pushed());
        let decoder = Decoder::start(rt, ring, spec, at_ms, pick, log, None)?;
        Some(Self { ring: ring.clone(), pick, from, at_ms, decoder })
    }

    /// Whether all of it was read.
    pub fn read_through(&self) -> bool {
        self.decoder.pump.as_ref().is_none_or(|p| p.is_finished())
    }

    /// Takes the channels now chosen, if they changed.
    pub fn follow(&mut self, rt: &Arc<InputRt>, spec: &Spec) {
        let pick = rt.pick();
        if pick == self.pick {
            return;
        }
        self.pick = pick;
        self.decoder.end(rt);
        // What plays next: this run's sound, or its first frame while the end
        // of the run before is still heard.
        let next = self.ring.left().max(self.from);
        let a_ms = AUDIO_RATE as f64 / 1000.0 / spec.rate as f64;
        // ffmpeg is told whole milliseconds: from the first one to come.
        let gone = ((next - self.from) as f64 / a_ms).ceil();
        self.from += (gone * a_ms).round() as u64;
        self.at_ms = spec.wrap(self.at_ms + gone as u64, rt.dur_ms());
        if let Some(d) = Decoder::start(rt, &self.ring, spec, self.at_ms, pick, Log::Sound, Some(self.from)) {
            self.decoder = d;
        }
    }

    pub fn end(mut self, rt: &InputRt) {
        self.decoder.end(rt);
    }
}
