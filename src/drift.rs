//! Keeping live sound in step with the clock. A microphone, an NDI or OMT
//! sender or a video call guest runs on its own clock, a little faster or
//! slower than ours: `Drift` learns how fast each one runs and plays it at
//! that speed (`Smooth`), keeping what waits in its ring near a small margin.

use crate::clock::AUDIO_RATE;

/// Sound a live input holds beyond the block about to be taken, in frames:
/// enough to ride out uneven deliveries, little enough to stay with the picture.
const SPARE_TARGET: i64 = AUDIO_RATE as i64 / 100; // 10 ms
/// Beyond this, the input is cut back at once rather than eased back.
const SPARE_CUT: i64 = AUDIO_RATE as i64 / 10; // 100 ms
/// Blocks watched before deciding: devices deliver in bursts, and only the
/// least sound left over a whole second says how much is really extra.
const WINDOW: u32 = 50;
/// Seconds whose least sound is remembered: a device that runs late now and
/// then needs that margin, and easing it away would make it run dry again.
const MEMORY: usize = 10;
/// How strongly the speed follows the margin, per second: about a 40 s time
/// constant. The gains do not depend on how many windows the margin is the
/// least of: a device sees the least of `MEMORY` of them, a network input
/// played by stream time only the latest (`take_timed`), and both settle with
/// this time constant. The longer memory only adds the delay of having to
/// forget the old least: a step of 4000 frames in the position was worked off
/// in 39 s with ten windows and in 31 s with one (at most 3 frames a block
/// either way), and the lumpy 420 ms test kept the sound within 12.6 ms of the
/// position with one window against 17.3 ms with ten. Fast enough to follow a
/// device 300 ppm off, slow enough that the speed changes by a few dozen ppm at a time. A tone keeps its pitch, which a
/// whole second taken a frame per block off (a thousandth) would not.
const PULL: f64 = 0.05;
/// Frames per block of speed change per frame the margin is off.
const GAIN_P: f64 = PULL / WINDOW as f64;
/// Frames per block the learnt speed moves per frame off, each second: with
/// `GAIN_P`, critically damped, so it settles without swinging.
const GAIN_I: f64 = PULL * PULL / 4.0 / WINDOW as f64;
/// At most a frame more or less per block: 1/960, about 1041 ppm. A device
/// further off than that cannot be followed: a faster one is cut back at
/// `SPARE_CUT` now and then, a slower one runs dry and gets its margin back
/// as a moment of silence. Real devices are within a few hundred ppm.
const MOST_ADJUST: f64 = 1.0;
/// As `MOST_ADJUST` for a network input played by stream time, which plays at
/// its speed without steps (`Smooth`) and whose senders are further off: 3/960,
/// about 3100 ppm.
const MOST_ADJUST_SMOOTH: f64 = 3.0;

/// Which least of a window's levels, less what came early, the speed is learnt
/// from. After a hold-up, its late lumps land at once and all count as early
/// for a moment, though only the last is: the least would take that for a
/// margin run thin. It lasts a few blocks, and the usual jitter is seen in
/// many more.
const EVEN_RANK: usize = 6;

/// What of the sound waiting in a ring came early, in a lump, for
/// `Drift::lumped`. What has come less what has played at our rate, just
/// before each lump lands, is where the ring would be had the sound come as
/// it plays; above that, sound is early. That reference is the usual of the
/// last `EARLY_SPAN_S` seconds, not the least: a hold-up's late lumps land at
/// once and say nothing of it. How that usual level moves, minute by minute,
/// is the sender's speed against our clock, measured where whole blocks taken
/// from whole lumps hide it.
#[derive(Default)]
pub struct Early {
    /// What has come less what played at our rate, when the last lump came.
    level: f64,
    at: Option<f64>,
    /// The level just before each lump, and when.
    troughs: std::collections::VecDeque<(f64, f64)>,
    /// How fast the sender's sound comes beyond our rate, in frames a second,
    /// as measured when the last stretch ended, and which stretch that was.
    speed: Option<f64>,
    stretch: i64,
    /// The reference, at the sender's speed from its usual trough, at 0 s.
    usual: f64,
}

/// Seconds of lumps the reference is the usual of.
const EARLY_SPAN_S: f64 = 10.0;
/// Seconds of lumps kept to measure the sender's speed by, in stretches of
/// `EARLY_STRETCH_S`: the usual of each, against the one before.
const EARLY_KEEP_S: f64 = 60.0;
const EARLY_STRETCH_S: f64 = 5.0;
/// Pushes this close are one lump, split.
const EARLY_SAME_LUMP_S: f64 = 0.002;
/// Which of the troughs, lowest first, as a share: a few late ones (hold-ups)
/// are left out, the usual jitter is kept in.
const EARLY_RANK: f64 = 0.1;

impl Early {
    /// `frames` landed at `t` seconds.
    pub fn push(&mut self, t: f64, frames: usize) {
        let before = self.level_at(t);
        if self.at.is_none_or(|at| t - at > EARLY_SAME_LUMP_S) {
            self.troughs.push_back((t, before));
            while self.troughs.front().is_some_and(|&(when, _)| t - when > EARLY_KEEP_S) {
                self.troughs.pop_front();
            }
            let stretch = (t / EARLY_STRETCH_S).floor() as i64;
            if stretch != self.stretch {
                (self.stretch, self.speed) = (stretch, self.measure(stretch));
            }
            // A fast sender's oldest troughs are its least: each is moved on
            // at its speed.
            let speed = self.speed.unwrap_or(0.0);
            let lows = self.troughs.iter().rev().take_while(|&&(when, _)| t - when <= EARLY_SPAN_S);
            self.usual = usual(lows.map(|&(when, l)| l - speed * when).collect()).unwrap_or(0.0);
        }
        (self.level, self.at) = (before + frames as f64, Some(t));
    }

    fn level_at(&self, t: f64) -> f64 {
        self.at.map_or(0.0, |at| self.level - (t - at) * AUDIO_RATE as f64)
    }

    /// Frames of what waits at `t` that came early, and how fast the sender's
    /// sound comes beyond our rate, in frames a second, once measured.
    pub fn ahead(&self, t: f64) -> (usize, Option<f64>) {
        if self.troughs.is_empty() {
            return (0, None);
        }
        let usual = self.usual + self.speed.unwrap_or(0.0) * t;
        ((self.level_at(t) - usual).max(0.0) as usize, self.speed)
    }

    /// The usual trough of each whole stretch before `stretch` against the
    /// one before it: a lost lump lowers every trough after it for good, a
    /// step one stretch shows and the middle of them all leaves out.
    fn measure(&self, stretch: i64) -> Option<f64> {
        let first = self.troughs.front()?.0;
        let mut ends = Vec::new();
        for k in (0..stretch).rev() {
            let from = k as f64 * EARLY_STRETCH_S;
            if first > from {
                break;
            }
            let span =
                self.troughs.iter().filter(|&&(when, _)| when >= from && when < from + EARLY_STRETCH_S);
            ends.extend(usual(span.map(|&(_, l)| l).collect()));
        }
        if ends.len() < 3 {
            return None;
        }
        let mut steps: Vec<f64> = ends.windows(2).map(|w| (w[0] - w[1]) / EARLY_STRETCH_S).collect();
        let mid = steps.len() / 2;
        Some(*steps.select_nth_unstable_by(mid, f64::total_cmp).1)
    }
}

/// The `EARLY_RANK` share of `lows`, lowest first.
fn usual(mut lows: Vec<f64>) -> Option<f64> {
    if lows.is_empty() {
        return None;
    }
    let k = ((lows.len() as f64 * EARLY_RANK) as usize).min(lows.len() - 1);
    Some(*lows.select_nth_unstable_by(k, f64::total_cmp).1)
}

/// What to take from a live input's ring for one block.
#[derive(Debug, PartialEq)]
pub struct Take {
    /// Old frames to throw away first.
    pub discard: usize,
    /// Frames to take and spread over the block after its silence: one more
    /// or one less than that changes the speed by a thousandth, which nobody
    /// hears.
    pub frames: usize,
    /// Frames of silence the block starts with: the margin the input lacked,
    /// rebuilt at once.
    pub silence: usize,
}

/// Keeps a live input in step with the clock. A microphone or a network
/// stream runs on its own clock, a little faster or slower than ours: left
/// alone, a fast one piles up sound that is heard later and later, up to a
/// second behind the picture, and a slow one runs dry and clicks.
pub struct Drift {
    low: i64,
    /// The least that waited in this window less what had come early in a
    /// lump (`lumped`), what the speed is learnt from: the `EVEN_RANK`th
    /// least, lowest first.
    evens: [i64; EVEN_RANK],
    /// What of the input's latest lumps is not due yet, for the next block,
    /// when it comes in lumps; and whether it does.
    ahead: Option<i64>,
    lumpy: bool,
    /// The sender's speed beyond ours, measured from when its lumps land, in
    /// frames a second, once it is.
    measured: Option<f64>,
    seen: u32,
    held: bool,
    /// Some sound was waiting in this window.
    heard: bool,
    lows: Vec<i64>,
    /// The input's speed against our clock as learnt, in frames per block.
    rate: f64,
    /// Frames per block taken beyond the block: the speed, plus a pull back
    /// towards the margin.
    adjust: f64,
    /// The part of a frame not taken yet.
    owed: f64,
    resync: bool,
    /// The next block is made behind time, the sound loop catching up.
    hurried: bool,
    /// Only for sound sent beside pictures shown as they arrive.
    beside: Option<Beside>,
    /// Source frames per output frame the last block is played at, and the
    /// resampler that plays it at that speed (`play_timed`).
    speed: f64,
    smooth: Smooth,
    /// The most frames more or less than a block `adjust` may take.
    most: f64,
    /// Windows decided since the sound started, up to `START_WINDOWS`. A
    /// window with no sound at all starts the count again.
    windows: u32,
}

impl Default for Drift {
    fn default() -> Self {
        Self {
            low: i64::MAX,
            evens: [i64::MAX; EVEN_RANK],
            ahead: None,
            lumpy: false,
            measured: None,
            seen: 0,
            held: false,
            heard: false,
            lows: Vec::new(),
            rate: 0.0,
            adjust: 0.0,
            owed: 0.0,
            resync: false,
            hurried: false,
            beside: None,
            speed: 1.0,
            smooth: Smooth::default(),
            most: MOST_ADJUST,
            windows: 0,
        }
    }
}

/// Plays sound from a source whose speed against ours is not exactly one, at
/// the speed it has: a resampler whose read position moves a fraction of a
/// frame more or less than one per output frame, through a cubic
/// interpolation, and carries on from block to block. Taking a whole frame
/// more or less now and then instead, as `Drift::take` says, is a change of
/// speed by a thousandth for one block: a tone then wobbles in phase each
/// time, which measures as distortion (-29 dB for a 1 kHz tone from a sender
/// 1000 ppm fast) where a steady speed measures as none.
#[derive(Default)]
struct Smooth {
    /// Source frames: one before the read position, the ones after it.
    buf: Vec<[f32; 2]>,
    /// Where the next output frame reads, in `buf`; 1.0 once begun.
    pos: f64,
    begun: bool,
}

impl Smooth {
    /// Forget what was played: the next frame is the next one pulled.
    fn reset(&mut self) {
        self.begun = false;
        self.buf.clear();
    }

    /// Fills `out` (stereo) reading `speed` source frames per output frame,
    /// calling `pull` for the source frames it needs, in whole stereo samples.
    fn render(&mut self, speed: f64, out: &mut [f32], pull: &mut dyn FnMut(&mut [f32])) {
        let n = out.len() / 2;
        if n == 0 {
            return;
        }
        let speed = speed.clamp(0.5, 2.0);
        // The last frame read, and the one after it that the cubic needs.
        let last = if self.begun { self.pos } else { 1.0 } + (n - 1) as f64 * speed;
        let need = last.floor() as usize + 3;
        let have = if self.begun { self.buf.len() } else { 1 };
        let mut fresh = vec![0f32; need.saturating_sub(have) * 2];
        pull(&mut fresh);
        let fresh = fresh.as_chunks::<2>().0.iter().copied();
        if self.begun {
            self.buf.extend(fresh);
        } else {
            // No history yet: the first frame stands in for the one before it.
            self.buf.clear();
            self.buf.extend(fresh);
            if let Some(&first) = self.buf.first() {
                self.buf.insert(0, first);
            }
            (self.begun, self.pos) = (true, 1.0);
        }
        for (j, pair) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let x = self.pos + j as f64 * speed;
            let (i, t) = (x.floor() as usize, (x - x.floor()) as f32);
            for (c, v) in pair.iter_mut().enumerate() {
                let y = |k: usize| self.buf.get(k).map_or(0.0, |f| f[c]);
                let (y0, y1, y2, y3) = (y(i - 1), y(i), y(i + 1), y(i + 2));
                let a = 1.5 * (y1 - y2) + 0.5 * (y3 - y0);
                let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let c = 0.5 * (y2 - y0);
                *v = ((a * t + b) * t + c) * t + y1;
            }
        }
        self.pos += n as f64 * speed;
        let gone = (self.pos.floor() as usize - 1).min(self.buf.len());
        self.buf.drain(..gone);
        self.pos -= gone as f64;
    }
}

/// Sound waiting this much beyond where the ring usually is just after a
/// delivery, beside pictures shown as they arrive, is cut back at once rather
/// than at the end of the second: a burst after a network stall would
/// otherwise be heard up to a second behind its pictures.
const MOST_WAITING: i64 = AUDIO_RATE as i64 / 4; // 250 ms
/// Blocks after running short before what waits says whether the margin came
/// back, and during which late sound is still looked for: a delivery or two,
/// or a backlog trickling in.
const SETTLING: u32 = 10;
/// Windows after the sound starts during which what waits beyond `START_CUT`
/// is cut back at once. An NDI or OMT receiver hands over a backlog as it
/// connects, tens of ms of it: eased away it is taken for the sender's speed,
/// played as far off as the clamp lets (about 1000 ppm, a pitch a tone shows)
/// for a minute or two, and the speed learnt from it then swings the other way.
/// The count starts again after a whole window with no sound, as while the
/// sender is searched for or lost: a backlog arrives with it when it is found
/// or comes back. A short gap on air, with sound in the window either side of
/// it, does not start it again, as a cut there would be heard.
const START_WINDOWS: u32 = 5;
/// What may wait beyond a block at the start before it is cut: the margin and
/// as much again, as a delivery's jitter can leave.
const START_CUT: i64 = 2 * SPARE_TARGET;

/// What `Drift` also watches of sound sent beside pictures that are shown as
/// they arrive, as an NDI or OMT sender's or a video call guest's are. When
/// the network or the page holds such a source up, its pictures stop, then
/// jump to the latest; meanwhile its sound ran short and silence was played.
/// The sound that then comes late is skipped as its pictures were, so the two
/// stay together: heard, it would trail them for a minute or more, and the
/// margin rebuilt on top of it as silence would cost a second gap. Only sound
/// that lifts the ring above where it usually is counts as late: sound lost
/// on the way never comes, and what comes after it is on time. A source held
/// up again within `MEMORY` seconds needs that margin, and keeps it.
struct Beside {
    /// The most that waited beyond a block, in this window and in the last one
    /// that ran normally: where the ring usually is just after a delivery.
    high: i64,
    usual_high: i64,
    /// The least that waited in that window.
    usual_low: i64,
    /// Frames of silence played for sound that had not come, to skip if it
    /// comes late; whether some came late and was skipped since the ring last
    /// ran short; and what is still to skip of it once the ring has settled.
    behind: i64,
    repaid: bool,
    trim: i64,
    /// What it ran short of never came: it was lost, not late.
    lost: bool,
    /// The hold-up under way is the first for a while: its late sound is skipped.
    skipping: bool,
    /// Blocks since the ring last ran short, the sound loop being on time.
    since_short: u32,
    /// This window ran short, and the least waiting since it last did.
    short: bool,
    low_after: i64,
}

impl Default for Beside {
    fn default() -> Self {
        Self {
            high: 0,
            usual_high: 0,
            usual_low: 0,
            behind: 0,
            repaid: false,
            trim: 0,
            lost: false,
            skipping: false,
            since_short: u32::MAX,
            short: false,
            low_after: i64::MAX,
        }
    }
}

impl Beside {
    /// Where the ring usually is just after a delivery: cutting back further
    /// at an unlucky moment would make it run short before the next one.
    fn top(&self) -> i64 {
        self.usual_high.max(SPARE_TARGET)
    }

    /// What to skip now of what waits beyond the block, `spare`, never below
    /// where the ring usually is: of late sound, at most as much as the
    /// silence played for it, which puts the sound back where it was before
    /// the hold-up; and `MOST_WAITING` beyond that, all of it. Sound that was
    /// lost rather than late never lifts the ring above its usual place, so
    /// nothing that came on time is skipped for it. Nothing while the sound
    /// loop catches up: what waits is what it is behind on.
    fn skip(&mut self, spare: i64, hurried: bool) -> i64 {
        // Until its rhythm is known, a ring that is usually high is not yet
        // told from a burst.
        let known = self.usual_high > 0;
        let skip = if hurried {
            0
        } else if known && spare > self.top() + MOST_WAITING {
            self.behind = 0;
            spare - self.top()
        } else {
            let late = self.behind.min(spare - self.top());
            self.repaid |= late > 0;
            late.max(std::mem::take(&mut self.trim).min(spare - SPARE_TARGET))
        };
        if skip > 0 {
            self.behind = (self.behind - skip).max(0);
        } else if !hurried {
            // A burst after a hold-up says nothing of the usual rhythm.
            self.high = self.high.max(spare);
        }
        skip.max(0)
    }

    /// At the end of a window whose least waiting was `low`: whether it only
    /// ran short for a moment, its sound back since, which is a hold-up and
    /// says nothing of the source's speed nor of a margin too thin; if so, the
    /// least that waited since, when known. Running short just before the
    /// end, it is left to the next window to say.
    fn window_done(&mut self, low: i64) -> Option<Option<i64>> {
        // Late sound skipped gave the margin back. Late sound kept gave it
        // back too, which shows once the ring has settled. Sound lost rather
        // than late took the margin with it, and so does a ring still short:
        // it is rebuilt as for a microphone. Silence added while short falls
        // in the gap, and late sound skipped when it lands takes it back out.
        let passing = self.short
            && (self.repaid
                || (self.since_short >= SETTLING && !self.lost && self.low_after >= SPARE_TARGET));
        let after = (self.since_short >= SETTLING && self.low_after != i64::MAX).then_some(self.low_after);
        if !self.short && (0..=SPARE_CUT).contains(&low) {
            (self.usual_high, self.usual_low) = (self.high, low);
        }
        self.high = 0;
        (self.short, self.lost) = (false, false);
        passing.then_some(after)
    }

    /// After a block took `frames` of the `have` waiting, `spare` beyond it.
    fn taken(&mut self, have: i64, frames: usize, spare: i64, hurried: bool) {
        let short = frames as i64 - have;
        if short > 0 {
            (self.short, self.low_after) = (true, i64::MAX);
            // Running short while the sound loop catches up is its doing.
            if !hurried {
                // Blocks short in a row are one hold-up.
                if self.since_short > 2 {
                    self.skipping = self.since_short > MEMORY as u32 * WINDOW;
                }
                (self.since_short, self.repaid) = (0, false);
                // Once its usual rhythm is known: at the start nothing came
                // late, the source had not begun.
                if self.skipping && self.usual_high > 0 {
                    self.behind += short;
                }
            }
        } else {
            self.low_after = self.low_after.min(spare);
            self.since_short = self.since_short.saturating_add(1);
            // Settled, the ring shows what is left of the late sound: what
            // it holds above its usual least. What has not come by now was
            // lost, not late: the sound that follows is on time.
            if self.since_short == SETTLING && self.behind > 0 {
                self.trim = self.behind.min(self.low_after - self.usual_low).max(0);
                self.repaid |= self.trim > 0;
                self.lost = !self.repaid;
            }
            if self.since_short >= SETTLING {
                self.behind = 0;
            }
        }
    }
}

impl Drift {
    /// For sound sent beside pictures shown as they arrive: NDI, OMT and video
    /// call guests. See `Beside`.
    pub fn beside_pictures() -> Self {
        Self { beside: Some(Beside::default()), ..Self::default() }
    }

    /// After the sound loop skipped ahead, whatever waited is old: the next
    /// block cuts back to the margin straight away.
    pub fn resync(&mut self) {
        self.resync = true;
    }

    /// The next block is made behind time, as the sound loop catches up after
    /// a stall: the sound it finds waiting, or lacks, is not the source's doing.
    pub fn hurry(&mut self) {
        self.hurried = true;
    }

    /// For a network input played by stream time (`playout`): `behind` is how
    /// many frames the next sound in its ring is behind the play position,
    /// None before it has begun. What the ring holds beyond the block is not
    /// the margin here, as lumps of sound arrive when they will; the margin is
    /// the sound's distance from the position, and `take` keeps it at the same
    /// target, its speed following the position's. Sound never plays ahead of
    /// the position: it is held, as silence. Far behind it, as at the start,
    /// it is skipped to it at once.
    pub fn take_timed(&mut self, behind: Option<i64>, block: usize) -> Take {
        self.speed = 1.0;
        self.most = MOST_ADJUST_SMOOTH;
        match behind {
            Some(b) if b > SPARE_CUT => {
                self.restart_window(SPARE_TARGET);
                Take { discard: b as usize, frames: block, silence: 0 }
            }
            Some(b) if b >= -SPARE_TARGET => {
                // The position moves smoothly, so the distance to it is no
                // burst to ride out: the latest window says where the sound is,
                // not the least of the last ten seconds, which kept a step in
                // the position (a skip) out of sight for ten seconds. `GAIN_P`
                // and `GAIN_I` act the same on either (see `PULL`).
                let old = self.lows.len().saturating_sub(1);
                self.lows.drain(..old);
                self.take_at((b + SPARE_TARGET) as usize + block, block, false)
            }
            _ => Take { discard: 0, frames: 0, silence: block },
        }
    }

    /// The speed the last block was played at, for a trace in a measuring test.
    #[cfg(test)]
    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// Makes the block `take` or `take_timed` just decided on in `out`: old sound is the
    /// caller's to throw away first, then silence, then the rest played at the
    /// speed learnt, whole or fractions of a frame more or less than a block
    /// being taken, through `pull`.
    pub fn play_timed(&mut self, take: &Take, out: &mut [f32], pull: &mut dyn FnMut(&mut [f32])) {
        if take.discard > 0 || take.silence > 0 || take.frames == 0 {
            self.smooth.reset();
        }
        let (quiet, rest) = out.split_at_mut((take.silence * 2).min(out.len()));
        quiet.fill(0.0);
        let speed = if take.silence > 0 { 1.0 } else { self.speed };
        self.smooth.render(speed, rest, pull);
    }

    /// `queued` is what the input's ring holds before taking a block of
    /// `block`. `held` says the source is waiting for room in it, as a sender
    /// streaming a recording faster than it plays does: that is sound still to
    /// come, like a file's, and none of it is cut.
    pub fn take(&mut self, queued: usize, block: usize, held: bool) -> Take {
        // A Drift that served a network input played by stream time may be
        // reused for a device: its clamp is the device's again, and what it
        // had learnt beyond it is cut to it at once.
        self.most = MOST_ADJUST;
        self.rate = self.rate.clamp(-MOST_ADJUST, MOST_ADJUST);
        self.adjust = self.adjust.clamp(-MOST_ADJUST, MOST_ADJUST);
        self.take_at(queued, block, held)
    }

    /// For the next block: `ahead` frames of what waits came early, in a
    /// lump, and would not be there yet had the sound come as it plays
    /// (`Ring::ahead`). Sound sent with each picture, as an NDI sender's, lands
    /// a picture's worth at a time, and the sound loop takes it a block at a
    /// time: what waits at each block then says only whether the latest lump
    /// came before that block or after it. A sender a few dozen ppm off went
    /// unseen for minutes, until a lump came after a block it used to beat:
    /// the ring ran short, the next lump was cut, and the margin was rebuilt a
    /// few hundred ppm off. Less what came early, what waits shows the margin
    /// at any phase; `speed`, measured from when the lumps land (`Early`), is
    /// followed as it is rather than learnt from the margin. None when the
    /// input's sound does not come in lumps, or no longer does.
    pub fn lumped(&mut self, early: Option<(usize, Option<f64>)>) {
        self.lumpy = early.is_some();
        self.ahead = early.map(|(ahead, _)| ahead as i64);
        self.measured = early.and_then(|(_, speed)| speed);
    }

    /// `take` with the clamp as it is: `take_timed` has widened it.
    fn take_at(&mut self, queued: usize, block: usize, held: bool) -> Take {
        let mut spare = queued as i64 - block as i64;
        let mut take = Take { discard: 0, frames: block, silence: 0 };
        self.speed = 1.0;
        let hurried = std::mem::take(&mut self.hurried);
        let ahead = std::mem::take(&mut self.ahead);
        if std::mem::take(&mut self.resync) && !held {
            // The device's clock did not change: its speed is kept.
            self.restart_window(SPARE_TARGET);
            let keep = self.beside.as_ref().map_or(SPARE_TARGET, Beside::top);
            take.discard = (spare - keep).max(0) as usize;
            if let Some(b) = &mut self.beside {
                b.behind = 0;
            }
            return take;
        }
        if let Some(b) = self.beside.as_mut().filter(|_| !held) {
            let skip = b.skip(spare, hurried);
            take.discard = skip as usize;
            spare -= skip;
        }
        self.low = self.low.min(spare);
        // Less what came early, what waits is the level a source sending as
        // it plays would leave, at the moment of the block. The loop takes
        // whole blocks of it, so that reads from a block below what waits at
        // its least to none, by where the blocks fall between the lumps: a
        // quarter of a block is put back. Half, the average, left the ring a
        // few ms from running short where they fall worst.
        let even = ahead.map_or(spare, |a| spare - a + block as i64 / 4);
        if even < self.evens[EVEN_RANK - 1] {
            let at = self.evens.partition_point(|&e| e <= even);
            self.evens.copy_within(at..EVEN_RANK - 1, at + 1);
            self.evens[at] = even;
        }
        self.held |= held;
        self.heard |= queued > 0;
        self.seen += 1;
        if self.seen == WINDOW {
            let (low, held, heard) = (self.low, self.held, self.heard);
            let low_even = if self.lumpy { self.evens[EVEN_RANK - 1] } else { low };
            (self.low, self.evens, self.seen, self.held, self.heard) =
                (i64::MAX, [i64::MAX; EVEN_RANK], 0, false, false);
            let passing = self.beside.as_mut().and_then(|b| b.window_done(low));
            let starting = self.beside.is_some() && self.windows < START_WINDOWS;
            self.windows = if heard { (self.windows + 1).min(START_WINDOWS) } else { 0 };
            if held {
                self.adjust = 0.0;
                self.lows.clear();
            } else if let Some(after) = passing {
                // Its margin is back by itself: a second silence would only
                // be a second gap. More than came back is cut, as below.
                if let Some(after) = after.filter(|&a| a > SPARE_CUT) {
                    take.discard += (after - SPARE_TARGET) as usize;
                    self.restart_window(SPARE_TARGET);
                }
            } else if low > SPARE_CUT || (starting && low > START_CUT) {
                take.discard += (low - SPARE_TARGET) as usize;
                self.restart_window(SPARE_TARGET);
            } else if low < 0 {
                // It ran dry, at the start or after a late delivery: that gap
                // is there already, and taking the margin with it spares the
                // seconds a frame per block would take to build it up.
                // Sound in lumps is kept where its usual least is: a whole
                // margin on top would be trimmed back as late sound.
                let usual = self.beside.as_ref().filter(|_| self.lumpy).map(|b| b.usual_low);
                let rebuild = usual.map_or(SPARE_TARGET, |u| u.clamp(0, SPARE_TARGET));
                take.silence = (rebuild as usize).min(block);
                take.frames = block - take.silence;
                self.restart_window(SPARE_TARGET);
            } else {
                // Whether it ran dry or piled up is what waited; for sound in
                // lumps, what waited less what came early. Its speed is
                // measured as it comes, where known.
                let low = low_even;
                self.lows.push(low);
                if self.lows.len() > MEMORY {
                    self.lows.remove(0);
                }
                let off = (self.lows.iter().min().copied().unwrap_or(low) - SPARE_TARGET) as f64;
                let most = self.most;
                self.rate = match self.measured {
                    Some(speed) => (speed * block as f64 / AUDIO_RATE as f64).clamp(-most, most),
                    None => (self.rate + GAIN_I * off).clamp(-most, most),
                };
                self.adjust = (self.rate + GAIN_P * off).clamp(-most, most);
            }
        }
        if take.silence == 0 {
            // Played at this speed (`play_timed`); the whole frames taken
            // are what `Take` says, which is what the ring is accounted by.
            self.speed = 1.0 + self.adjust / block as f64;
            self.owed += self.adjust;
            let step = self.owed.trunc();
            self.owed -= step;
            take.frames = (block as i64 + step as i64) as usize;
        }
        if let Some(b) = &mut self.beside {
            b.taken(queued as i64 - take.discard as i64, take.frames, spare, hurried);
        }
        take
    }

    fn restart_window(&mut self, margin: i64) {
        (self.low, self.evens, self.seen, self.held, self.heard) =
            (i64::MAX, [i64::MAX; EVEN_RANK], 0, false, false);
        self.lows = vec![margin];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{FrameLine, NS, Pace, SampleLine};
    use std::collections::VecDeque;

    const MS: u64 = 1_000_000;
    const FPS: u32 = 30;
    const BLOCK: usize = AUDIO_RATE / 50;

    /// The same numbers on every run.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    /// How far sound strays from picture in what the encoder received.
    #[derive(Debug)]
    struct Report {
        /// Lowest and highest offset, sound after picture, in ms, over the
        /// show and after its first half hour, once the speed is learnt.
        span: (f64, f64),
        settled: (f64, f64),
        first_hour_mean: f64,
        last_hour_mean: f64,
        picture_s: f64,
        sound_s: f64,
        /// After the first half hour, each hour: times the ring ran short and
        /// silence was played, the input was cut back or skipped ahead, and
        /// silence was added to rebuild its margin; seconds its sound came more
        /// than 50 ms later than it usually does, and more than 125 ms after
        /// its picture, where people start to notice (ITU-R BT.1359).
        gaps: f64,
        cuts: f64,
        silences: f64,
        late_s: f64,
        noticed_s: f64,
        /// After the first half hour: the most the speed played, over 10 s,
        /// was off the source's own, in ppm.
        swing_ppm: f64,
    }

    /// A pipe that stops reading for a moment now and then, as an encoder
    /// does while the disk or the processor is busy: 250 ms every three
    /// minutes, and 3 s, longer than the sound queue, every fifty.
    fn pipe_stalled(t: u64) -> bool {
        t % (181 * NS) < 250 * MS || t % (3001 * NS) < 3 * NS
    }

    struct Pipe<T> {
        queue: VecDeque<T>,
        cap: usize,
    }

    impl<T> Pipe<T> {
        /// What the writer gets to see now, in order; a full queue drops the
        /// newest, as `try_send` does.
        fn push(&mut self, now: u64, item: T) -> Vec<T> {
            if pipe_stalled(now) {
                if self.queue.len() < self.cap {
                    self.queue.push_back(item);
                }
                return Vec::new();
            }
            let mut out: Vec<T> = self.queue.drain(..).collect();
            out.push(item);
            out
        }
    }

    /// How a live input's sound reaches its ring.
    #[derive(Clone, Copy)]
    struct Feed {
        /// How far the sender's clock is off ours.
        ppm: f64,
        /// Frames in each delivery.
        chunk: u64,
        /// Each delivery is up to this many ms late, at random.
        jitter_ms: u64,
        /// Every 30 to 120 s, the network or the page holds a delivery up 30
        /// to 80 ms, and those behind it with it, as Wi-Fi or a busy page does.
        holds: bool,
        /// Deliveries come at least this many ms apart: what was held up then
        /// trickles in rather than landing at once.
        apart_ms: u64,
        /// Every 30 to 120 s, a delivery is lost and never comes, as when a
        /// busy page drops a buffer of its sound.
        losses: bool,
        /// Frames the input's ring holds; beyond, it drops the oldest.
        ring: u64,
        /// The sender's pictures come with its sound and the mixer shows the
        /// latest, as an NDI or OMT input's do. Otherwise a picture is of the
        /// moment the mixer takes it, as a camera's or a web page's is.
        pictures: bool,
        /// Kept in step as sound beside pictures shown as they arrive.
        beside: bool,
        /// Its sound comes in whole lumps, a picture's worth at a time, as an
        /// NDI or OMT sender's does, and Drift is told what came early.
        lumps: bool,
    }

    impl Feed {
        /// A microphone delivering 10 ms at a time.
        fn microphone(ppm: f64) -> Self {
            Self {
                ppm,
                chunk: 480,
                jitter_ms: 0,
                holds: false,
                apart_ms: 0,
                losses: false,
                ring: AUDIO_RATE as u64,
                pictures: false,
                beside: false,
                lumps: false,
            }
        }

        /// An NDI or OMT sender at 30 pictures a second, sending the sound of
        /// each picture with it, with a few ms of network jitter.
        fn network_video(ppm: f64) -> Self {
            let ring = AUDIO_RATE as u64;
            Self {
                chunk: 1600,
                jitter_ms: 4,
                holds: true,
                ring,
                pictures: true,
                beside: true,
                lumps: true,
                ..Self::microphone(ppm)
            }
        }

        /// An NDI sender at 25 pictures a second on a LAN, as measured live:
        /// the sound of each picture with it (1920 frames), a few ms of
        /// jitter, never held up.
        fn ndi(ppm: f64) -> Self {
            Self { chunk: 1920, holds: false, ..Self::network_video(ppm) }
        }

        /// A video call guest, as the browser receiving the call hands their
        /// sound over: 2048 frames at a time, up to 15 ms late while the page
        /// or the connection is busy, into a ring of 0.3 s. The page shows
        /// their picture with the sound it plays, which it then hands over.
        fn guest(ppm: f64) -> Self {
            let ring = AUDIO_RATE as u64 * 3 / 10;
            Self {
                chunk: 2048,
                jitter_ms: 15,
                holds: true,
                ring,
                pictures: true,
                beside: true,
                ..Self::microphone(ppm)
            }
        }

        /// The same, its late sound trickling in a delivery every 25 ms, over
        /// several blocks, after each hold-up.
        fn trickling(self) -> Self {
            Self { apart_ms: 25, ..self }
        }

        /// The same, never held up, but losing a delivery now and then.
        fn losing(self) -> Self {
            Self { holds: false, losses: true, ..self }
        }

        /// The same, kept as a microphone is.
        fn as_before(self) -> Self {
            Self { beside: false, lumps: false, ..self }
        }
    }

    /// A live source on its own clock, and what waits in its input's ring:
    /// `queued` frames, in runs of frames that follow each other, from the
    /// first frame of each.
    struct Source {
        feed: Feed,
        rate: f64,
        dice: Dice,
        delivered: u64,
        runs: VecDeque<(u64, u64)>,
        queued: u64,
        /// When the next piece lands, and when the next hold-up or loss comes.
        due: u64,
        hitch_at: u64,
        /// When the latest picture delivered was taken.
        picture: Option<i64>,
        /// What of the lumps landed came early (`Ring::ahead`).
        early: Early,
    }

    impl Source {
        fn new(feed: Feed) -> Self {
            let rate = AUDIO_RATE as f64 * (1.0 + feed.ppm * 1e-6);
            let (dice, hitch_at, runs) = (Dice(7), 60 * NS, VecDeque::new());
            let mut source = Self {
                feed,
                rate,
                dice,
                delivered: 0,
                runs,
                queued: 0,
                due: 0,
                hitch_at,
                picture: None,
                early: Early::default(),
            };
            source.due = source.captured(feed.chunk) as u64;
            source
        }

        /// When the source took `frame`, on our clock.
        fn captured(&self, frame: u64) -> i64 {
            (frame as f64 / self.rate * NS as f64) as i64
        }

        /// What of the lumps landed is not due yet at `t`, as `Ring::ahead`.
        fn ahead(&self, t: u64) -> (usize, Option<f64>) {
            self.early.ahead(t as f64 / NS as f64)
        }

        /// Everything that has landed by `t`, in order.
        fn deliver_until(&mut self, t: u64) {
            let feed = self.feed;
            while self.due <= t {
                // When the piece after this one is due.
                let next = self.captured(self.delivered + 2 * feed.chunk) as u64;
                let mut late = if feed.jitter_ms > 0 { self.dice.below(feed.jitter_ms * MS) } else { 0 };
                let hitch = (feed.holds || feed.losses) && next >= self.hitch_at;
                if hitch && feed.holds {
                    late += (30 + self.dice.below(51)) * MS;
                }
                if hitch {
                    self.hitch_at = next + (30_000 + self.dice.below(90_001)) * MS;
                }
                if hitch && feed.losses {
                    self.delivered += feed.chunk;
                } else {
                    self.early.push(self.due as f64 / NS as f64, feed.chunk as usize);
                    self.give(feed.chunk);
                }
                self.picture = Some(self.captured(self.delivered));
                self.due = (self.due + feed.apart_ms * MS).max(next + late);
            }
        }

        /// Puts the next `frames` in the ring, which drops the oldest beyond
        /// what it holds.
        fn give(&mut self, frames: u64) {
            match self.runs.back_mut() {
                Some((first, len)) if *first + *len == self.delivered => *len += frames,
                _ => self.runs.push_back((self.delivered, frames)),
            }
            (self.delivered, self.queued) = (self.delivered + frames, self.queued + frames);
            self.drop_oldest(self.queued.saturating_sub(self.feed.ring));
        }

        fn drop_oldest(&mut self, mut frames: u64) -> Option<u64> {
            while frames > 0 {
                let Some((first, len)) = self.runs.front_mut() else { break };
                let gone = frames.min(*len);
                (*first, *len, frames, self.queued) =
                    (*first + gone, *len - gone, frames - gone, self.queued - gone);
                if *len == 0 {
                    self.runs.pop_front();
                }
            }
            self.runs.front().map(|r| r.0)
        }

        /// Takes a block from the ring as `take` says, and gives the first
        /// frame heard when the block starts with sound.
        fn take(&mut self, take: &Take) -> Option<u64> {
            let first = self.drop_oldest(take.discard as u64);
            let have = (take.frames as u64).min(self.queued);
            self.drop_oldest(have);
            (have > 0 && take.silence == 0).then_some(first).flatten()
        }
    }

    /// Hours of a show through the real pacing, drift and placing code: a
    /// live source off our clock, pictures that take too long one tick in
    /// fifty, a sound loop that stalls now and then, and an encoder whose
    /// pipes stop reading for a while.
    fn simulate(hours: u64, feed: Feed) -> Report {
        let end = hours * 3600 * NS;
        let origin = 5 * NS + 370_000;
        let settled = origin + 1800 * NS;
        let mut dice = Dice(42);
        let mut source = Source::new(feed);

        let (mut sound_pace, mut picture_pace) = (Pace::new(0, 50), Pace::new(0, FPS));
        let (mut sound_at, mut picture_at) = (0u64, 0u64);
        let mut drift = if feed.beside { Drift::beside_pictures() } else { Drift::default() };
        let (mut resynced, mut hurried) = (false, false);
        let (mut short_stall, mut long_stall) = (1201 * NS, 4001 * NS);

        let mut pictures = Pipe { queue: VecDeque::new(), cap: 6 };
        let mut sound = Pipe { queue: VecDeque::new(), cap: 100 };
        let mut frames = FrameLine::new(origin, FPS);
        let mut samples = SampleLine::new(origin);
        let mut picture_lag: Option<i64> = None;

        let (mut span, mut settled_span) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
        let mut hours_seen: Vec<(f64, u64)> = vec![(0.0, 0); hours as usize];
        let (mut gaps, mut cuts, mut silences) = (0u64, 0u64, 0u64);
        let mut offsets: Vec<f32> = Vec::new();
        let (mut was_short, mut was_cut) = (false, false);
        let (mut speed_sum, mut speed_blocks, mut swing, mut stalled, mut quiet_from) =
            (0f64, 0u64, 0f64, false, 0u64);

        while sound_at.min(picture_at) < end {
            if sound_at <= picture_at {
                let t = sound_at;
                source.deliver_until(t);
                if hurried {
                    drift.hurry();
                }
                drift.lumped(feed.lumps.then(|| source.ahead(t)));
                let take = drift.take(source.queued as usize, BLOCK, false);
                let short = take.frames as u64 > source.queued.saturating_sub(take.discard as u64);
                // A cut right after the sound loop skipped ahead is not the
                // source's doing.
                let cut = take.discard > 0 && !resynced;
                if t >= settled {
                    gaps += (short && !was_short) as u64;
                    cuts += (cut && !was_cut) as u64;
                    silences += (take.silence > 0) as u64;
                }
                // A step (cut, silence) is a 10 s cycle off by its own length;
                // a cycle the sound loop stalled or caught up in says nothing.
                // Nor the minutes after, while the margin is rebuilt.
                if hurried || resynced {
                    quiet_from = t + 180 * NS;
                }
                stalled |= t < quiet_from;
                (was_short, was_cut, resynced) = (short, cut, false);
                let took = take.discard as f64 + take.frames as f64 - take.silence as f64;
                speed_sum += took / BLOCK as f64 - 1.0;
                speed_blocks += 1;
                if speed_blocks == 500 {
                    if t >= settled && !stalled {
                        swing = swing.max((speed_sum / 500.0 * 1e6 - feed.ppm).abs());
                    }
                    (speed_sum, speed_blocks, stalled) = (0.0, 0, false);
                }
                let first = source.take(&take);

                let mut done = t + 200_000;
                if done >= short_stall {
                    short_stall += 1201 * NS;
                    done += 300 * MS;
                }
                if done >= long_stall {
                    long_stall += 4001 * NS;
                    done += 1200 * MS;
                }
                let stamp = sound_pace.stamp();
                if done >= origin {
                    for (at, first, took) in sound.push(done, (stamp, first, take.frames)) {
                        let fit = samples.place(at, BLOCK);
                        let (Some(first), Some(picture)) = (first, picture_lag) else { continue };
                        if fit.skip == BLOCK || at < origin + 10 * NS {
                            continue;
                        }
                        let pos = samples.written() - (BLOCK - fit.skip) as u64;
                        let frame = first + fit.skip as u64 * took as u64 / BLOCK as u64;
                        let heard = (origin + pos * NS / AUDIO_RATE as u64) as i64 - source.captured(frame);
                        let offset = (heard - picture) as f64 / MS as f64;
                        span = (span.0.min(offset), span.1.max(offset));
                        if at >= settled {
                            settled_span = (settled_span.0.min(offset), settled_span.1.max(offset));
                        }
                        let hour = &mut hours_seen[(at / (3600 * NS)) as usize];
                        *hour = (hour.0 + offset, hour.1 + 1);
                        if at >= settled {
                            offsets.push(offset as f32);
                        }
                    }
                }
                let step = sound_pace.advance(done, 500 * MS);
                if step.skipped > 0 {
                    drift.resync();
                    resynced = true;
                }
                hurried = sound_pace.late_by(done) > 10 * MS;
                sound_at = done + step.wait.as_nanos() as u64 + dice.below(1_500_000);
            } else {
                let t = picture_at;
                source.deliver_until(t);
                let shown = if feed.pictures { source.picture } else { Some(t as i64) };
                let stamp = picture_pace.stamp();
                let busy = if dice.below(50) == 0 { 35 + dice.below(85) } else { 3 + dice.below(10) };
                let done = t + busy * MS;
                if done >= origin {
                    for (at, shown) in pictures.push(done, (stamp, shown)) {
                        if frames.place(at).is_some()
                            && let Some(shown) = shown
                        {
                            let slot = frames.written() - 1;
                            picture_lag = Some((origin + slot * NS / FPS as u64) as i64 - shown);
                        }
                    }
                }
                let step = picture_pace.advance(done, 0);
                picture_at = done + step.wait.as_nanos() as u64 + dice.below(1_000_000);
            }
        }
        let mean = |h: &(f64, u64)| h.0 / h.1.max(1) as f64;
        let per_hour = |n: u64| n as f64 / (hours as f64 - 0.5);
        let blocks_s = |n: usize| per_hour(n as u64) * BLOCK as f64 / AUDIO_RATE as f64;
        let mut sorted = offsets.clone();
        sorted.sort_by(f32::total_cmp);
        let usual = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
        Report {
            span,
            settled: settled_span,
            first_hour_mean: mean(&hours_seen[0]),
            last_hour_mean: mean(&hours_seen[hours as usize - 1]),
            picture_s: frames.written() as f64 / FPS as f64,
            sound_s: samples.written() as f64 / AUDIO_RATE as f64,
            gaps: per_hour(gaps),
            cuts: per_hour(cuts),
            silences: per_hour(silences),
            late_s: blocks_s(offsets.iter().filter(|&&o| o > usual + 50.0).count()),
            noticed_s: blocks_s(offsets.iter().filter(|&&o| o > 125.0).count()),
            swing_ppm: swing,
        }
    }

    /// Sound comes after its picture by up to `behind` ms, and before it by
    /// less than `ahead`; what matters is that it stays there, however long
    /// the show.
    fn check_within(what: &str, r: &Report, ahead: f64, behind: f64) {
        let frame_ms = 1000.0 / FPS as f64;
        assert!(r.span.0 > -ahead && r.span.1 < behind, "{what}: {r:?}");
        assert!((r.last_hour_mean - r.first_hour_mean).abs() < 2.0, "{what}: {r:?}");
        assert!((r.picture_s - r.sound_s).abs() * 1000.0 < frame_ms, "{what}: {r:?}");
    }

    /// Sound comes a block and the device's delivery after the picture.
    fn check(r: &Report) {
        let frame_ms = 1000.0 / FPS as f64;
        check_within("microphone", r, frame_ms, 2.0 * frame_ms + 20.0);
    }

    const FEEDS: [(&str, fn(f64) -> Feed); 2] = [("NDI/OMT", Feed::network_video), ("guest", Feed::guest)];

    #[test]
    fn hours_with_a_fast_microphone_and_late_pictures_stay_in_step() {
        check(&simulate(6, Feed::microphone(300.0)));
    }

    #[test]
    fn hours_with_a_slow_microphone_and_late_pictures_stay_in_step() {
        check(&simulate(6, Feed::microphone(-300.0)));
    }

    /// An NDI or OMT sender, or the browser a guest is heard through, 300 ppm
    /// off our clock as devices can be, held up 30 to 80 ms every minute or
    /// so: its speed is followed for hours and its sound stays in lip sync.
    /// Less than a second an hour beyond the 125 ms where people notice
    /// (ITU-R BT.1359), or 50 ms later than usual: a hold-up's late sound is
    /// skipped as its pictures are. Right after one, sound is back to now a
    /// picture before the pictures are, so it may come up to two pictures early.
    #[test]
    fn hours_of_network_video_or_a_guest_off_as_devices_are_stay_in_lip_sync() {
        let frame_ms = 1000.0 / FPS as f64;
        for (name, feed) in FEEDS {
            for ppm in [300.0, -300.0] {
                let r = simulate(6, feed(ppm));
                let what = format!("{name} {ppm} ppm");
                check_within(&what, &r, 2.0 * frame_ms, 150.0);
                assert!(r.noticed_s < 1.0 && r.late_s < 10.0 && r.silences < 20.0, "{what}: {r:?}");
            }
        }
    }

    /// 0.1 % off, further than devices drift, at the edge of what `Drift`
    /// follows: a margin grown by a hold-up is eased back a frame per block at
    /// most, less the speed itself, so the sound may creep a few ms an hour,
    /// up to `SPARE_CUT`. It still stays near lip sync for hours.
    #[test]
    fn hours_of_network_video_or_a_guest_a_thousandth_off_stay_near_lip_sync() {
        let frame_ms = 1000.0 / FPS as f64;
        for (name, feed) in FEEDS {
            for ppm in [1000.0, -1000.0] {
                let r = simulate(6, feed(ppm));
                let what = format!("{name} {ppm} ppm: {r:?}");
                assert!(r.settled.0 > -2.0 * frame_ms && r.settled.1 < 160.0, "{what}");
                assert!((r.last_hour_mean - r.first_hour_mean).abs() < 12.0, "{what}");
                assert!(r.noticed_s < 10.0 && r.silences < 10.0, "{what}");
            }
        }
    }

    /// What came early is what waits above where the ring usually is just
    /// before a lump: a whole lump as it lands, none just before the next, a
    /// lump split into pushes counted once, and a hold-up's late lumps not
    /// taken for early once they have landed.
    #[test]
    fn what_came_early_is_measured_from_where_the_ring_usually_is_before_a_lump() {
        let mut e = Early::default();
        let lump = |n: u32| n as f64 * 0.04;
        for n in 0..250 {
            e.push(lump(n), 960);
            e.push(lump(n) + 0.0005, 960);
        }
        let last = lump(249) + 0.0005;
        assert!((1880..=1900).contains(&e.ahead(last).0), "{}", e.ahead(last).0);
        assert!((920..=940).contains(&e.ahead(last + 0.02).0), "{}", e.ahead(last + 0.02).0);
        assert!(e.ahead(last + 0.0399).0 < 20, "{}", e.ahead(last + 0.0399).0);
        // Held up 80 ms: the next two lumps and this one land at once.
        let t = lump(252);
        e.push(t, 1920 * 3);
        assert!(e.ahead(t).0 <= 1920, "a hold-up's burst counted as early: {}", e.ahead(t).0);
        assert_eq!(Early::default().ahead(1.0).0, 0);
    }

    /// The sender's speed, from when its lumps land: 50 ppm fast is 2.4
    /// frames a second, through 4 ms of jitter, a lump lost for good and a
    /// hold-up. Not before three stretches have been seen.
    #[test]
    fn a_senders_speed_is_measured_from_when_its_lumps_land() {
        let mut e = Early::default();
        let mut dice = Dice(3);
        let period = 0.04 / (1.0 + 50e-6);
        for n in 0..1500u32 {
            let late = dice.below(4000) as f64 * 1e-6 + if n == 900 { 0.08 } else { 0.0 };
            let t = n as f64 * period + late;
            if n != 600 {
                e.push(t, 1920);
            }
            if n == 300 {
                assert_eq!(e.ahead(t).1, None, "measured after 12 s");
            }
        }
        let speed = e.ahead(60.0).1.expect("measured after a minute");
        assert!((speed - 2.4).abs() < 0.5, "{speed} frames a second, not 2.4");
    }

    /// An NDI sender a few dozen ppm off our clock, as real ones are, its
    /// sound in a lump per picture. Taking whole blocks from whole lumps, what
    /// waits at each block says only whether the last lump came before it or
    /// after, so the sender's speed went unseen for minutes, until a lump came
    /// after a block it used to beat: then the ring ran short, the next lump
    /// was cut, and the margin was rebuilt about 500 ppm off for ~12 s. Live
    /// that came back again and again: a slide, then a 10 ms snap. Its speed
    /// is now measured from when its lumps land (`Early`), and followed.
    #[test]
    fn ndi_a_few_dozen_ppm_off_is_followed_without_steps() {
        let mut bad = Vec::new();
        for ppm in [-60.0, -50.0, -20.0, 20.0, 50.0] {
            let r = simulate(2, Feed::ndi(ppm));
            if r.swing_ppm > 100.0 || r.cuts + r.silences > 0.0 {
                bad.push((ppm, r.swing_ppm.round(), r.cuts, r.silences));
            }
        }
        assert!(bad.is_empty(), "(ppm, swing ppm, cuts/h, silences/h): {bad:?}");
    }

    /// An input that turns from an NDI sender into a video call guest, as when
    /// another project opens, does not keep the sender's speed.
    #[test]
    fn sound_no_longer_in_lumps_forgets_the_senders_speed() {
        let mut d = Drift::beside_pictures();
        let queued = BLOCK + SPARE_TARGET as usize;
        d.lumped(Some((0, Some(24.0))));
        for _ in 0..WINDOW {
            d.take(queued, BLOCK, false);
        }
        assert!(d.rate > 0.4, "the measured speed is followed: {}", d.rate);
        d.rate = 0.0;
        for _ in 0..WINDOW {
            d.lumped(None);
            d.take(queued, BLOCK, false);
        }
        assert_eq!(d.rate, 0.0, "learnt from the margin again");
    }

    /// The same hold-ups on our clock: each costs the silence it played and
    /// nothing after, where kept as a microphone is, its late sound trailed
    /// the pictures and the margin was rebuilt on top as a second silence.
    /// Late sound that trickles in over several blocks is skipped as well.
    #[test]
    fn a_hold_up_beside_pictures_costs_one_gap_not_a_minute_behind() {
        for (name, feed) in FEEDS {
            for (how, feed) in [("bursts", feed(0.0)), ("trickles", feed(0.0).trickling())] {
                let (now, before) = (simulate(6, feed), simulate(6, feed.as_before()));
                let what = format!("{name}, {how}: {now:?} against {before:?}");
                assert!(2.0 * (now.gaps + now.silences) < before.gaps + before.silences, "{what}");
                assert!(now.late_s * 4.0 < before.late_s && now.noticed_s < 1.0, "{what}");
                assert!(now.settled.1 < before.settled.1, "{what}");
            }
        }
    }

    /// A delivery lost, never to come, as when a busy page drops a buffer of
    /// its sound: nothing that comes on time after it is skipped for it, and
    /// it costs no more gaps or silences than for a microphone.
    #[test]
    fn a_lost_delivery_costs_no_more_than_for_a_microphone() {
        for (name, feed) in FEEDS {
            let (now, before) =
                (simulate(6, feed(0.0).losing()), simulate(6, feed(0.0).losing().as_before()));
            let what = format!("{name}: {now:?} against {before:?}");
            assert!(now.gaps + now.silences <= before.gaps + before.silences, "{what}");
            assert!(now.cuts < 2.0 && now.noticed_s < 1.0, "{what}");
        }
    }

    /// 1 % off is more than a frame per block can follow: a fast sender is
    /// cut back to the margin now and then, and a slow one given it back as
    /// a moment of silence. That is not lip sync, which such a sender cannot
    /// keep: hours later its sound must only still be where it was, and never
    /// pile up past a quarter of a second.
    #[test]
    fn hours_of_network_video_or_a_guest_a_hundredth_off_stay_near_the_margin() {
        for (name, feed) in FEEDS {
            for ppm in [10_000.0, -10_000.0] {
                let r = simulate(6, feed(ppm));
                // A cut while the sound loop catches up after a stall puts
                // sound of now in a block stamped earlier: for a moment, it
                // comes before its picture.
                check_within(&format!("{name} {ppm} ppm"), &r, 100.0, 250.0);
                assert!(r.cuts + r.silences > 0.0, "{name} {ppm}: {r:?}");
            }
        }
    }

    /// After a network stall the ring fills at once, up to all it holds. Sound
    /// beside pictures is cut back to the margin as it lands, rather than
    /// heard up to a second behind them until the end of the second.
    #[test]
    fn a_burst_after_a_stall_is_cut_back_at_once() {
        let most = |mut d: Drift| {
            let (mut queued, mut sent, mut most) = (0usize, 0usize, 0usize);
            for n in 0..50 * 6 {
                // Thirty 1600-frame pieces a second, held up for 1.5 s from
                // 3 s on, then all at once, as much as the ring holds.
                if !(150..225).contains(&n) {
                    let due = (n + 1) * 30 / 50;
                    queued = (queued + (due - sent) * 1600).min(AUDIO_RATE);
                    sent = due;
                }
                let take = d.take(queued, BLOCK, false);
                queued -= (take.discard + take.frames).min(queued);
                if n >= 225 {
                    most = most.max(queued);
                }
            }
            most * 1000 / AUDIO_RATE
        };
        let (beside, kept) = (most(Drift::beside_pictures()), most(Drift::default()));
        assert!(beside < 80, "{beside} ms waiting");
        assert!(kept > 250, "as a microphone, {kept} ms waiting");
    }

    /// A sender bundling 300 ms of sound with each of three pictures a second
    /// fills the ring that much at every delivery: that is its rhythm, not a
    /// burst, and none of it is cut once the rhythm is known.
    #[test]
    fn big_steady_deliveries_are_not_taken_for_bursts() {
        let mut d = Drift::beside_pictures();
        let (mut queued, mut sent, mut cut) = (0usize, 0usize, 0usize);
        for n in 0..50 * 60 {
            let due = (n + 1) / 15;
            queued += (due - sent) * 14_400;
            sent = due;
            let take = d.take(queued, BLOCK, false);
            if n >= 50 * 10 {
                cut += take.discard;
            }
            queued -= (take.discard + take.frames).min(queued);
        }
        assert_eq!(cut, 0);
    }

    #[test]
    fn a_live_input_that_piled_up_is_cut_back_then_eased() {
        let block = Take { discard: 0, frames: 960, silence: 0 };
        let mut d = Drift::default();
        let mut takes: Vec<Take> = (0..WINDOW).map(|_| d.take(960 + 9600, 960, false)).collect();
        let last = takes.pop().unwrap();
        assert!(takes.iter().all(|t| *t == block));
        assert_eq!(last, Take { discard: 9600 - SPARE_TARGET as usize, ..block });
        let eased: Vec<usize> =
            (0..WINDOW * 2 * MEMORY as u32).map(|_| d.take(960 + 1000, 960, false).frames).collect();
        assert!(eased.iter().all(|&f| f == 960 || f == 961), "a frame at a time at most");
        assert!(eased[eased.len() - WINDOW as usize..].contains(&961), "a little extra is eased away");
        let dry: Vec<Take> = (0..WINDOW).map(|_| d.take(900, 960, false)).collect();
        let margin = SPARE_TARGET as usize;
        assert_eq!(dry[WINDOW as usize - 1], Take { discard: 0, frames: 960 - margin, silence: margin });
    }

    /// Plays `secs` s of an NDI sender on time, 1600 frames (a picture's sound
    /// at 30 a second) every 1/30 s, or of none when `sending` is false, as
    /// while it is searched for or lost. Returns the speed it was played at,
    /// in ppm, over each 10 s.
    fn play_sender(d: &mut Drift, queued: &mut usize, secs: usize, sending: bool) -> Vec<f64> {
        let (mut sent, mut played, mut speeds) = (0usize, 0f64, Vec::new());
        for n in 1..=50 * secs {
            if sending {
                let due = n * 3 / 5;
                *queued += (due - sent) * 1600;
                sent = due;
            }
            let take = d.take(*queued, BLOCK, false);
            *queued -= (take.discard + take.frames).min(*queued);
            played += BLOCK as f64 * d.speed() - BLOCK as f64;
            if n % 500 == 0 {
                speeds.push(played / (500 * BLOCK) as f64 * 1e6);
                played = 0.0;
            }
        }
        speeds
    }

    /// The speed an NDI sender on time is played at, in ppm, over each 10 s of
    /// the first three minutes after it connects with `backlog` frames in its
    /// ring beyond what a delivery brings. Before that the input played
    /// `lead_s` s of the sender, then `silent_s` s of none.
    fn start_speeds(lead_s: usize, silent_s: usize, backlog: usize) -> Vec<f64> {
        let (mut d, mut queued) = (Drift::beside_pictures(), 0);
        play_sender(&mut d, &mut queued, lead_s, true);
        play_sender(&mut d, &mut queued, silent_s, false);
        queued += backlog;
        play_sender(&mut d, &mut queued, 180, true)
    }

    /// An NDI or OMT sender's ring holds a backlog when it connects. Learnt as
    /// the sender's speed, it was played about 1000 ppm fast for a minute or
    /// two, as far off as the clamp lets it, which a tone's pitch shows. Cut
    /// back at once at the start instead, before anyone hears it, the sound is
    /// played at the sender's speed from the first seconds. That holds when
    /// the sender is found only after a while (a show opened before it runs,
    /// slow discovery) and when it comes back after being lost mid-show.
    #[test]
    fn a_backlog_beside_pictures_at_connect_is_cut_not_played_fast() {
        let cases = [
            ("at start", 0, 0),
            ("after 3 s", 0, 3),
            ("after 10 s", 0, 10),
            ("back after 10 s lost (60 s in)", 60, 10),
            ("back after 10 s lost (6 s in)", 6, 10),
        ];
        let mut fast = Vec::new();
        for (name, lead_s, silent_s) in cases {
            for backlog_ms in [0, 30, 60, 90] {
                let speeds = start_speeds(lead_s, silent_s, backlog_ms * AUDIO_RATE / 1000);
                let shown: Vec<_> = speeds.iter().map(|s| s.round()).collect();
                println!("connect {name}, {backlog_ms} ms backlog: {shown:?}");
                let worst = speeds[1..].iter().fold(0f64, |w, &s| w.max(s));
                if worst >= 100.0 {
                    fast.push(format!("connect {name}, {backlog_ms} ms: up to {worst:.0} ppm"));
                }
            }
        }
        assert!(fast.is_empty(), "played fast after the first 10 s: {fast:?}");
    }

    /// The start cut is armed again only by a whole window with no sound, as
    /// while a sender is searched for or lost, not by a short gap on air, where
    /// a 20 ms cut would be heard.
    #[test]
    fn only_a_window_with_no_sound_arms_the_start_cut_again() {
        let (mut d, mut queued) = (Drift::beside_pictures(), 0);
        play_sender(&mut d, &mut queued, 30, true);
        assert_eq!(d.windows, START_WINDOWS);
        // 300 ms with nothing delivered, then on time again.
        for _ in 0..15 {
            let take = d.take(queued, BLOCK, false);
            queued -= (take.discard + take.frames).min(queued);
        }
        play_sender(&mut d, &mut queued, 10, true);
        assert_eq!(d.windows, START_WINDOWS, "a short gap on air armed the start cut again");
        play_sender(&mut d, &mut queued, 3, false);
        assert_eq!(d.windows, 0, "seconds with no sound left the start cut off");
    }

    /// A stereo tone of `hz` as the source frames `0..frames`.
    fn tone_source(frames: usize, hz: f64) -> Vec<f32> {
        (0..frames * 2)
            .map(|i| {
                (0.1 * (2.0 * std::f64::consts::PI * hz * (i / 2) as f64 / AUDIO_RATE as f64).sin()) as f32
            })
            .collect()
    }

    /// Plays `blocks` blocks of `source` at the speeds `speed` gives for each.
    fn play_blocks(source: &[f32], blocks: usize, speed: impl Fn(usize) -> f64) -> (Vec<f32>, Vec<f64>) {
        let (mut at, mut smooth) = (0usize, Smooth::default());
        let (mut heard, mut places) = (Vec::new(), Vec::new());
        let mut place = 0.0;
        for b in 0..blocks {
            let mut out = vec![0f32; 2 * BLOCK];
            let s = speed(b);
            smooth.render(s, &mut out, &mut |dst| {
                let n = dst.len().min(source.len() - at);
                dst[..n].copy_from_slice(&source[at..at + n]);
                at += n;
            });
            heard.extend(out.as_chunks::<2>().0.iter().map(|p| p[0]));
            places.extend((0..BLOCK).map(|j| place + j as f64 * s));
            place += BLOCK as f64 * s;
        }
        (heard, places)
    }

    #[test]
    fn smooth_plays_a_source_at_its_own_speed_without_steps() {
        // A tone from a sender 1000 ppm fast, played a block at a time: each
        // output frame is the tone where it should be, all through, as the
        // read position carries on from one block to the next.
        let source = tone_source(60 * BLOCK, 1000.0);
        for speed in [1.0, 1.001, 0.999, 1.0004] {
            let (heard, places) = play_blocks(&source, 50, |_| speed);
            let worst = heard
                .iter()
                .zip(&places)
                .skip(4)
                .map(|(h, x)| {
                    let want = 0.1 * (2.0 * std::f64::consts::PI * 1000.0 * x / AUDIO_RATE as f64).sin();
                    (*h as f64 - want).abs()
                })
                .fold(0f64, f64::max);
            // Under -74 dB of a tone at -20 dBFS.
            assert!(worst < 2e-5, "speed {speed}: off by {worst}");
        }
    }

    #[test]
    fn smooth_changing_speed_between_blocks_stays_continuous() {
        let source = tone_source(60 * BLOCK, 1000.0);
        let (heard, _) = play_blocks(&source, 50, |b| 1.0 + 0.001 * (b % 2) as f64);
        // The tone moves 0.131 rad a frame at most: a step in the sound is a gap.
        let step = heard.windows(2).skip(4).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(step < 0.0135, "largest step {step}");
    }

    #[test]
    fn smooth_starts_with_the_first_frame_pulled_and_passes_it_unchanged() {
        let source: Vec<f32> = (0..2 * 3 * BLOCK).map(|i| (i / 2) as f32 * 1e-3).collect();
        let (heard, _) = play_blocks(&source, 2, |_| 1.0);
        assert!((0..2 * BLOCK).all(|j| (heard[j] - j as f32 * 1e-3).abs() < 1e-6), "{:?}", &heard[..4]);
    }

    /// The speed moves a few dozen ppm at a time, never a frame per block for
    /// a whole second: a microphone 300 ppm fast, delivering 10 ms at a time,
    /// is followed within a minute and then kept to the margin.
    #[test]
    fn a_fast_device_is_followed_without_swinging() {
        let per_block = AUDIO_RATE as f64 * 1.0003 / 50.0;
        let mut d = Drift::default();
        let (mut queued, mut sent, mut delivered) = (0usize, 0f64, 0usize);
        let mut extra = Vec::new();
        for n in 0..50 * 600 {
            sent += per_block;
            while delivered + 480 <= sent as usize {
                (delivered, queued) = (delivered + 480, queued + 480);
            }
            let take = d.take(queued, BLOCK, false);
            queued -= take.discard.min(queued);
            queued -= take.frames.min(queued);
            if n % WINDOW as usize == 0 {
                extra.push(0);
            }
            *extra.last_mut().unwrap() += take.frames as i64 - BLOCK as i64 + take.silence as i64;
            if n >= 50 * 590 {
                let spare_ms = queued as i64 * 1000 / AUDIO_RATE as i64;
                assert!((0..30).contains(&spare_ms), "{spare_ms} ms waiting");
            }
        }
        // 300 ppm is 14.4 frames a second.
        let late: Vec<i64> = extra[60..].to_vec();
        assert!(late.iter().all(|&e| (0..=40).contains(&e)), "{late:?}");
        let mean = late.iter().sum::<i64>() as f64 / late.len() as f64;
        assert!((mean - 14.4).abs() < 1.0, "{mean}");
    }

    /// The most frames one block's take differs from the block by, over
    /// `blocks` blocks.
    fn widest_take(d: &mut Drift, blocks: u32, mut take: impl FnMut(&mut Drift) -> Take) -> usize {
        (0..blocks).map(|_| take(d).frames.abs_diff(BLOCK)).max().unwrap()
    }

    /// A Drift that served a network input played by stream time, then a
    /// device, is held to the device's clamp: one frame per block, not three.
    #[test]
    fn a_drift_used_by_stream_time_then_by_a_device_has_the_devices_clamp() {
        let wide = |d: &mut Drift| widest_take(d, 50 * 10, |d| d.take_timed(Some(4000), BLOCK));
        let mut d = Drift::default();
        assert_eq!(wide(&mut d), 3, "the timed clamp lets it take three frames");
        assert_eq!(d.most, MOST_ADJUST_SMOOTH);
        let normal = widest_take(&mut d, 50 * 10, |d| d.take(BLOCK + 4480, BLOCK, false));
        assert_eq!(d.most, MOST_ADJUST);
        assert!(normal <= 1, "a frame at most, took {normal}");
    }

    /// The play position of a network input skips ahead by 4000 frames (83 ms,
    /// with its margin just under the 4800 at which sound is cut to it, as a latency change
    /// does): the sound is then worked off at the most a block may take, and
    /// must be back before the distance grows past the cut.
    #[test]
    fn a_step_in_the_position_is_worked_off_without_a_cut() {
        let mut d = Drift::default();
        let mut behind = 0i64;
        let (mut worst, mut back_at) = (0i64, None);
        for n in 0..50 * 90 {
            if n == 50 * 20 {
                behind += 4000;
            }
            let take = d.take_timed(Some(behind), BLOCK);
            assert_eq!(take.discard, 0, "cut at block {n}, {behind} behind");
            behind -= take.frames as i64 - BLOCK as i64 + take.silence as i64;
            worst = worst.max(behind);
            if n > 50 * 20 && back_at.is_none() && behind < SPARE_TARGET {
                back_at = Some((n - 50 * 20) / 50);
            }
        }
        println!("step: worst {worst} frames behind, back to the margin after {back_at:?} s");
        assert!(worst < SPARE_CUT, "{worst}");
        assert!(back_at.is_some_and(|s| s < 80), "{back_at:?}");
    }

    /// A sender streaming a recording runs ahead until its ring is full and
    /// then waits: what it holds is sound to come, which must all be heard.
    #[test]
    fn a_sender_waiting_for_room_is_left_alone() {
        let mut d = Drift::default();
        let block = Take { discard: 0, frames: 960, silence: 0 };
        for n in 0..3 * WINDOW {
            assert_eq!(d.take(48_000, 960, n % 7 == 0), block);
        }
        d.resync();
        assert_eq!(d.take(48_000, 960, true), block);
    }
}
