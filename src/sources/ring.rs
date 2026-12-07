use super::*;

/// Bounded queue of interleaved stereo samples.
pub struct Ring {
    q: Mutex<VecDeque<f32>>,
    cap: usize,
    /// Stereo frames pushed and taken out since the last `clear`, so the
    /// place of the next one in the stream is known (see `playout`).
    counts: [AtomicU64; 2],
}

impl Ring {
    pub fn new(seconds: f32) -> Self {
        let cap = (AUDIO_RATE as f32 * 2.0 * seconds) as usize;
        Self { q: Mutex::new(VecDeque::with_capacity(cap)), cap, counts: Default::default() }
    }

    /// Frames pushed in all, and frames that left it (pulled, discarded or dropped).
    pub fn pushed(&self) -> u64 {
        self.counts[0].load(Ordering::Relaxed)
    }

    pub fn left(&self) -> u64 {
        self.counts[1].load(Ordering::Relaxed)
    }

    pub fn room(&self) -> usize {
        self.cap.saturating_sub(self.q.lock().unwrap().len())
    }

    pub fn len(&self) -> usize {
        self.q.lock().unwrap().len()
    }

    /// Stereo frames waiting to be pulled.
    pub fn queued(&self) -> usize {
        self.q.lock().unwrap().len() / 2
    }

    /// Throws away up to `frames` of the oldest stereo frames.
    pub fn discard(&self, frames: usize) {
        let mut q = self.q.lock().unwrap();
        let n = (frames * 2).min(q.len());
        q.drain(..n);
        self.counts[1].fetch_add(n as u64 / 2, Ordering::Relaxed);
    }

    /// Adds samples, dropping the oldest if the reader fell behind.
    pub fn push(&self, s: &[f32]) {
        let mut q = self.q.lock().unwrap();
        q.extend(s.iter().copied());
        let extra = q.len().saturating_sub(self.cap);
        q.drain(..extra);
        self.counts[0].fetch_add(s.len() as u64 / 2, Ordering::Relaxed);
        self.counts[1].fetch_add(extra as u64 / 2, Ordering::Relaxed);
    }

    /// Fills `out`, padding with silence on underrun.
    pub fn pull(&self, out: &mut [f32]) {
        let mut q = self.q.lock().unwrap();
        let n = out.len().min(q.len());
        for v in out.iter_mut() {
            *v = q.pop_front().unwrap_or(0.0);
        }
        self.counts[1].fetch_add(n as u64 / 2, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        let mut q = self.q.lock().unwrap();
        q.clear();
        self.counts.iter().for_each(|c| c.store(0, Ordering::Relaxed));
    }

    pub fn is_empty(&self) -> bool {
        self.q.lock().unwrap().is_empty()
    }
}
