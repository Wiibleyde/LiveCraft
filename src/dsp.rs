//! Per-input sound treatment: channel select, noise suppression, noise gate,
//! compressor, graphic equaliser, gain and delay. Buses use the suppression
//! too. Works on interleaved stereo blocks.

use crate::clock::AUDIO_RATE;
use crate::model::{AudioCfg, NoiseCfg};
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

pub const EQ_BANDS: [f32; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z: [[f32; 2]; 2],
}

impl Biquad {
    /// Peaking filter of the audio cookbook.
    fn peaking(freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w = std::f32::consts::TAU * freq / AUDIO_RATE as f32;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * 1.4);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * c / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * c / a0,
            a2: (1.0 - alpha / a) / a0,
            z: [[0.0; 2]; 2],
        }
    }

    #[inline]
    fn run(&mut self, x: f32, ch: usize) -> f32 {
        let y = self.b0 * x + self.z[ch][0];
        self.z[ch][0] = self.b1 * x - self.a1 * y + self.z[ch][1];
        self.z[ch][1] = self.b2 * x - self.a2 * y;
        y
    }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn lin_to_db(v: f32) -> f32 {
    20.0 * v.max(1e-6).log10()
}

/// Frames the noise suppression works on at a time. Its sound comes out as many
/// late.
pub const NOISE_FRAMES: usize = DenoiseState::FRAME_SIZE;

/// Takes the noise out from under a voice, on a stereo block of whole
/// `NOISE_FRAMES`. Holds nothing while it is off.
#[derive(Default)]
pub struct Denoiser {
    on: Option<Box<Denoising>>,
}

struct Denoising {
    left: Box<DenoiseState<'static>>,
    /// Only once the two sides differ: a microphone is most often on both.
    right: Option<Box<DenoiseState<'static>>>,
    /// The last frames as they came, which come out with their treated sound.
    held: [[f32; 2]; NOISE_FRAMES],
    /// Frames treated since it was turned on, up to 2.
    started: u8,
    /// What the last frames were treated with, to move from without a jump.
    amount: f32,
}

/// From 0 to 1 over `NOISE_FRAMES`.
fn ramp(n: usize) -> f32 {
    (n + 1) as f32 / NOISE_FRAMES as f32
}

impl Denoiser {
    pub fn process(&mut self, block: &mut [f32], cfg: &NoiseCfg) {
        let pairs = block.as_chunks_mut::<2>().0;
        debug_assert!(!cfg.enabled || pairs.len().is_multiple_of(NOISE_FRAMES));
        let amount = cfg.amount.clamp(0.0, 1.0);
        if !cfg.enabled {
            // From the treated sound back to the one that comes, without a click.
            if let (Some(mut last), Some(frames)) = (self.on.take(), pairs.first_chunk_mut::<NOISE_FRAMES>())
            {
                let direct = *frames;
                last.step(frames, amount);
                for (n, (p, direct)) in frames.iter_mut().zip(&direct).enumerate() {
                    *p = [0, 1].map(|c| p[c] + (direct[c] - p[c]) * ramp(n));
                }
            }
            return;
        }
        let on = self.on.get_or_insert_with(|| {
            Box::new(Denoising {
                left: DenoiseState::new(),
                right: None,
                held: [[0.0; 2]; NOISE_FRAMES],
                started: 0,
                amount,
            })
        });
        for frames in pairs.as_chunks_mut::<NOISE_FRAMES>().0 {
            on.step(frames, amount);
        }
    }
}

impl Denoising {
    fn step(&mut self, frames: &mut [[f32; 2]; NOISE_FRAMES], amount: f32) {
        // One value that is no number, or beyond counting, would stay in its
        // memory for good.
        let wrong = |v: &&mut f32| !v.is_finite() || v.abs() > 1e6;
        frames.as_flattened_mut().iter_mut().filter(wrong).for_each(|v| *v = 0.0);
        if self.right.is_none() && frames.iter().any(|p| p[0] != p[1]) {
            self.right = Some(self.left.clone());
        }
        let mut clean = [[0f32; NOISE_FRAMES]; 2];
        // It works on the range of 16-bit samples.
        let side = |c: usize| std::array::from_fn::<f32, NOISE_FRAMES, _>(|n| frames[n][c] * 32768.0);
        self.left.process_frame(&mut clean[0], &side(0));
        match &mut self.right {
            Some(right) => {
                right.process_frame(&mut clean[1], &side(1));
            }
            None => clean[1] = clean[0],
        }
        let held = std::mem::replace(&mut self.held, *frames);
        let before = std::mem::replace(&mut self.amount, amount);
        for (n, p) in frames.iter_mut().enumerate() {
            let amount = before + (amount - before) * ramp(n);
            let late = [0, 1].map(|c| held[n][c] + (clean[c][n] / 32768.0 - held[n][c]) * amount);
            *p = match self.started {
                // What comes now goes out while the late sound is not there yet.
                0 => p.map(|v| v * (1.0 - ramp(n))),
                1 => late.map(|v| v * ramp(n)),
                _ => late,
            };
        }
        self.started = (self.started + 1).min(2);
    }
}

/// Filter state of one input.
pub struct Chain {
    noise: Denoiser,
    eq_set: [f32; 10],
    eq: Vec<(usize, Biquad)>,
    gate_level: f32,
    comp_level: f32,
    gate_gain: f32,
    delay: VecDeque<f32>,
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            noise: Denoiser::default(),
            eq_set: [0.0; 10],
            eq: Vec::new(),
            gate_level: 0.0,
            comp_level: 0.0,
            gate_gain: 1.0,
            delay: VecDeque::new(),
        }
    }
}

impl Chain {
    fn refresh_eq(&mut self, set: &[f32; 10]) {
        if self.eq_set == *set {
            return;
        }
        self.eq_set = *set;
        self.eq = set
            .iter()
            .enumerate()
            .filter(|(_, g)| g.abs() > 0.01)
            .map(|(i, g)| (i, Biquad::peaking(EQ_BANDS[i], *g)))
            .collect();
    }

    /// Treats one block in place. Nothing set means nothing computed.
    pub fn process(&mut self, block: &mut [f32], cfg: &AudioCfg) {
        match cfg.channel {
            1 => block.as_chunks_mut::<2>().0.iter_mut().for_each(|p| p[1] = p[0]),
            2 => block.as_chunks_mut::<2>().0.iter_mut().for_each(|p| p[0] = p[1]),
            _ => {}
        }
        self.noise.process(block, &cfg.noise);
        if cfg.gate_threshold > -89.0 {
            self.gate(block, cfg.gate_threshold);
        }
        if cfg.comp_ratio > 1.001 {
            self.compress(block, cfg.comp_ratio, cfg.comp_threshold);
        }
        self.refresh_eq(&cfg.eq);
        for (_, f) in &mut self.eq {
            for p in block.as_chunks_mut::<2>().0 {
                p[0] = f.run(p[0], 0);
                p[1] = f.run(p[1], 1);
            }
        }
        if cfg.gain_db.abs() > 0.01 {
            let g = db_to_lin(cfg.gain_db);
            block.iter_mut().for_each(|v| *v *= g);
        }
        self.apply_delay(block, cfg.delay_ms);
    }

    fn gate(&mut self, block: &mut [f32], threshold_db: f32) {
        let open = db_to_lin(threshold_db);
        for p in block.as_chunks_mut::<2>().0 {
            let level = p[0].abs().max(p[1].abs());
            self.gate_level = if level > self.gate_level { level } else { self.gate_level * 0.9995 };
            let target = if self.gate_level >= open { 1.0 } else { 0.0 };
            self.gate_gain += (target - self.gate_gain) * 0.002;
            p[0] *= self.gate_gain;
            p[1] *= self.gate_gain;
        }
    }

    fn compress(&mut self, block: &mut [f32], ratio: f32, threshold_db: f32) {
        for p in block.as_chunks_mut::<2>().0 {
            let level = p[0].abs().max(p[1].abs());
            let coef = if level > self.comp_level { 0.01 } else { 0.0005 };
            self.comp_level += (level - self.comp_level) * coef;
            let over = lin_to_db(self.comp_level) - threshold_db;
            if over > 0.0 {
                let g = db_to_lin(-over * (1.0 - 1.0 / ratio));
                p[0] *= g;
                p[1] *= g;
            }
        }
    }

    fn apply_delay(&mut self, block: &mut [f32], ms: f32) {
        let want = ((ms.max(0.0) / 1000.0) * AUDIO_RATE as f32) as usize * 2;
        if want == 0 {
            self.delay.clear();
            return;
        }
        while self.delay.len() < want {
            self.delay.push_back(0.0);
        }
        self.delay.truncate(want);
        for v in block.iter_mut() {
            self.delay.push_back(*v);
            *v = self.delay.pop_front().unwrap_or(0.0);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn tone(freq: f32, amp: f32) -> Vec<f32> {
        (0..4800)
            .flat_map(|n| {
                let v = (std::f32::consts::TAU * freq * n as f32 / AUDIO_RATE as f32).sin() * amp;
                [v, v]
            })
            .collect()
    }

    fn peak(b: &[f32]) -> f32 {
        b[4800..].iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    /// A sentence read aloud, silent for 0.4 s on both sides, then as much again:
    /// `fixtures/speech.wav` (public domain, see ATTRIBUTION.md) at our rate.
    fn speech() -> Vec<f32> {
        let wav = include_bytes!("../fixtures/speech.wav");
        let at = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let read = wav[at..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0);
        let low: Vec<f32> = read.collect();
        // From 24 to 48 kHz.
        let once: Vec<f32> = low.windows(2).flat_map(|w| [w[0], (w[0] + w[1]) / 2.0]).collect();
        let whole = once.len() / NOISE_FRAMES * NOISE_FRAMES;
        [&once[..whole], &once[..whole]].concat()
    }

    /// A steady rumble like a fan's, the same each time: mostly low, as the
    /// noise of a room is. White noise alone is barely taken out.
    pub(crate) fn fan(len: usize, level: f32) -> Vec<f32> {
        let (mut seed, mut low) = (88_172_645_463_325_252u64, 0f32);
        let made: Vec<f32> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                low += ((seed >> 40) as f32 / 8_388_608.0 - 1.0 - low) * 0.03;
                low
            })
            .collect();
        let k = level / rms(&made);
        made.iter().map(|v| v * k).collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|v| v * v).sum::<f32>() / v.len() as f32).sqrt()
    }

    fn denoised(mono: &[f32], amount: f32) -> Vec<f32> {
        let mut block: Vec<f32> = mono.iter().flat_map(|v| [*v, *v]).collect();
        let cfg = NoiseCfg { enabled: true, amount };
        let mut d = Denoiser::default();
        for b in block.chunks_mut(NOISE_FRAMES * 4) {
            d.process(b, &cfg);
        }
        block.as_chunks::<2>().0.iter().map(|p| p[0]).collect()
    }

    /// In dB: how much lower the noise is where nobody speaks, how much the
    /// voice's level moves, and what is left beside the voice while it speaks,
    /// before and after.
    #[test]
    fn noise_suppression_lowers_the_noise_and_keeps_the_voice() {
        let voice = speech();
        let noise = fan(voice.len(), rms(&voice) * db_to_lin(-15.0));
        let mixed: Vec<f32> = voice.iter().zip(&noise).map(|(v, n)| v + n).collect();
        let out = denoised(&mixed, 1.0);
        // The second time round, once it knows the noise. The sentence is
        // `NOISE_FRAMES` later in what comes out.
        let half = voice.len() / 2;
        let (quiet, spoken) = (half - 14_400..half + 14_400, half + 28_800..half + 129_600);
        let late = |r: &std::ops::Range<usize>| r.start + NOISE_FRAMES..r.end + NOISE_FRAMES;
        let floor = lin_to_db(rms(&out[late(&quiet)])) - lin_to_db(rms(&mixed[quiet.clone()]));
        let level = lin_to_db(rms(&out[late(&spoken)])) - lin_to_db(rms(&voice[spoken.clone()]));
        println!("noise floor {floor:.1} dB, voice {level:.1} dB");
        assert!(floor < -15.0, "the noise floor moves by {floor} dB");
        assert!(level.abs() < 3.0, "the voice moves by {level} dB");

        let half_way = denoised(&mixed, 0.5);
        let floor = lin_to_db(rms(&half_way[late(&quiet)])) - lin_to_db(rms(&mixed[quiet]));
        assert!((-7.0..-4.0).contains(&floor), "half of it leaves half the noise: {floor} dB");
    }

    /// The untreated part must come out with the treated one, not before it.
    #[test]
    fn noise_suppression_at_nothing_only_holds_the_sound_back() {
        let voice = speech();
        let out = denoised(&voice, 0.0);
        let from = 2 * NOISE_FRAMES;
        assert_eq!(out[from..], voice[from - NOISE_FRAMES..voice.len() - NOISE_FRAMES]);
        let clean = denoised(&voice, 1.0);
        let same = |by: usize| {
            let (a, b) = (&clean[48_000..96_000], &voice[48_000 - by..96_000 - by]);
            a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>()
        };
        let best = (0..2 * NOISE_FRAMES).max_by(|a, b| same(*a).total_cmp(&same(*b))).unwrap();
        assert!(best.abs_diff(NOISE_FRAMES) <= 4, "treated sound comes {best} frames late");
    }

    #[test]
    fn noise_suppression_turns_on_and_off_without_a_click() {
        let mut d = Denoiser::default();
        let sound = tone(200.0, 0.3);
        let steepest = |b: &[f32]| b.windows(4).map(|w| (w[2] - w[0]).abs()).fold(0.0, f32::max);
        let mut out = Vec::new();
        for (n, block) in sound.chunks(NOISE_FRAMES * 2).enumerate() {
            let mut b = block.to_vec();
            // Nothing of it is taken out: only the switching can be heard.
            d.process(&mut b, &NoiseCfg { enabled: (3..7).contains(&n), amount: 0.0 });
            out.extend(b);
        }
        assert_eq!(out[out.len() - 960..], sound[sound.len() - 960..], "off, it is out of the way");
        assert!(steepest(&out) < steepest(&sound) * 1.5, "{} {}", steepest(&out), steepest(&sound));
    }

    /// Turned off where it takes the most out: the sound must not jump back.
    #[test]
    fn the_noise_comes_back_without_a_click() {
        let noise = fan(48_000 * 4, 0.1);
        let mut d = Denoiser::default();
        let mut out = Vec::new();
        for (n, block) in noise.chunks(NOISE_FRAMES).enumerate() {
            let mut b: Vec<f32> = block.iter().flat_map(|v| [*v, *v]).collect();
            // Off for a tenth of a second, every half second.
            d.process(&mut b, &NoiseCfg { enabled: n % 50 < 40, amount: 1.0 });
            out.extend(b.as_chunks::<2>().0.iter().map(|p| p[0]));
        }
        let steepest = |b: &[f32]| b.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(steepest(&out) < steepest(&noise) * 1.2, "{} {}", steepest(&out), steepest(&noise));
    }

    /// The right side starts with what the left one learnt while both were alike.
    #[test]
    fn a_side_that_starts_to_differ_goes_on_as_it_was() {
        let noise = fan(96_000, 0.05);
        let mut block: Vec<f32> = noise
            .iter()
            .enumerate()
            .flat_map(|(n, v)| [*v, if n < 48_000 { *v } else { v * 0.999 }])
            .collect();
        Denoiser::default().process(&mut block, &NoiseCfg { enabled: true, amount: 1.0 });
        let after = &block.as_chunks::<2>().0[48_000..52_800];
        let apart = after.iter().map(|p| (p[0] - p[1]).abs()).fold(0.0, f32::max);
        assert!(apart < 0.005, "the sides are {apart} apart");
    }

    /// The gate judges what is left once the noise is out.
    #[test]
    fn noise_is_suppressed_before_the_gate() {
        let noise = fan(48_000 * 3, 0.05);
        let mut chain = Chain::default();
        let noise_cfg = NoiseCfg { enabled: true, amount: 1.0 };
        let left = |chain: &mut Chain, noise_cfg: NoiseCfg| {
            let cfg = AudioCfg { gate_threshold: -40.0, noise: noise_cfg, ..AudioCfg::default() };
            let mut block: Vec<f32> = noise.iter().flat_map(|v| [*v, *v]).collect();
            block.chunks_mut(NOISE_FRAMES * 4).for_each(|b| chain.process(b, &cfg));
            rms(&block[block.len() - 48_000..])
        };
        assert!(left(&mut chain, NoiseCfg::default()) > 0.03, "the noise alone opens the gate");
        let shut = left(&mut Chain::default(), noise_cfg);
        assert!(shut < 1e-5, "the gate stays open: {shut}");
    }

    #[test]
    fn noise_suppression_treats_each_side_and_outlives_a_bad_value() {
        let voice = speech();
        let noise = fan(voice.len(), 0.05);
        let mut block: Vec<f32> = voice.iter().zip(&noise).flat_map(|(v, n)| [*v, *n]).collect();
        block[1000] = f32::NAN;
        block[1003] = f32::INFINITY;
        let mut d = Denoiser::default();
        d.process(&mut block, &NoiseCfg { enabled: true, amount: 1.0 });
        assert!(block.iter().all(|v| v.is_finite()));
        let side = |c: usize| block.as_chunks::<2>().0[48_000..].iter().map(|p| p[c]).collect::<Vec<f32>>();
        assert!(rms(&side(1)) < 0.01, "the noise on the right is gone: {}", rms(&side(1)));
        assert!(rms(&side(0)) > rms(&voice[48_000..96_000]) * 0.7, "the voice on the left stays");
    }

    #[test]
    fn untouched_settings_leave_sound_alone() {
        let mut b = tone(440.0, 0.5);
        let before = b.clone();
        Chain::default().process(&mut b, &AudioCfg::default());
        assert_eq!(b, before);
    }

    #[test]
    fn gain_raises_by_the_right_amount() {
        let mut b = tone(440.0, 0.1);
        let cfg = AudioCfg { gain_db: 6.0, ..AudioCfg::default() };
        Chain::default().process(&mut b, &cfg);
        assert!((peak(&b) - 0.2).abs() < 0.01);
    }

    #[test]
    fn compressor_lowers_loud_sound() {
        let mut b = tone(440.0, 0.9);
        let cfg = AudioCfg { comp_ratio: 4.0, comp_threshold: -20.0, ..AudioCfg::default() };
        Chain::default().process(&mut b, &cfg);
        assert!(peak(&b) < 0.4);
    }

    #[test]
    fn gate_closes_on_quiet_sound() {
        let mut b = tone(440.0, 0.001);
        let cfg = AudioCfg { gate_threshold: -30.0, ..AudioCfg::default() };
        Chain::default().process(&mut b, &cfg);
        assert!(peak(&b) < 0.0002);
    }

    #[test]
    fn equaliser_boosts_its_band_only() {
        let mut eq = [0.0; 10];
        eq[5] = 12.0;
        let cfg = AudioCfg { eq, ..AudioCfg::default() };
        let mut near = tone(1000.0, 0.1);
        Chain::default().process(&mut near, &cfg);
        assert!(peak(&near) > 0.3);
        let mut far = tone(60.0, 0.1);
        Chain::default().process(&mut far, &cfg);
        assert!(peak(&far) < 0.13);
    }

    #[test]
    fn delay_holds_the_sound_back() {
        let mut b = vec![1.0; 200];
        let cfg = AudioCfg { delay_ms: 1.0, ..AudioCfg::default() };
        Chain::default().process(&mut b, &cfg);
        assert_eq!(b[0], 0.0);
        assert_eq!(b[199], 1.0);
    }

    #[test]
    fn left_only_copies_left_to_both() {
        let mut b = vec![0.5, 0.1];
        let cfg = AudioCfg { channel: 1, ..AudioCfg::default() };
        Chain::default().process(&mut b, &cfg);
        assert_eq!(b, [0.5, 0.5]);
    }
}
