//! NDI and OMT: pictures and sound over the local network, in and out (what is
//! sent out is `net_out.rs`). Both runtimes are loaded the first time
//! someone uses them, so LiveCraft starts and works without them, and says
//! what is missing when one is asked for.

use crate::channels::Picker;
use crate::clock::AUDIO_RATE;
use crate::frame::{Frame, ROWS};
use crate::model::ChannelPick;
use crate::sources::{InputRt, Ring};
use crate::{ndi, omt};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Net {
    Ndi,
    Omt,
}

impl Net {
    pub const ALL: [Net; 2] = [Net::Ndi, Net::Omt];

    pub fn label(self) -> &'static str {
        match self {
            Net::Ndi => "NDI",
            Net::Omt => "OMT",
        }
    }

    pub fn input(self, source: String) -> crate::model::Kind {
        match self {
            Net::Ndi => crate::model::Kind::Ndi { source },
            Net::Omt => crate::model::Kind::Omt { source },
        }
    }

    /// Whether the runtime loads. The first call loads it, which takes a moment.
    pub fn available(self) -> Result<(), String> {
        match self {
            Net::Ndi => ndi::available(),
            Net::Omt => omt::available(),
        }
    }

    pub fn sources(self) -> Result<Vec<String>, String> {
        match self {
            Net::Ndi => ndi::sources(),
            Net::Omt => omt::sources(),
        }
    }

    pub(crate) fn receiver(self, source: &str) -> Result<Box<dyn Receiver>, String> {
        Ok(match self {
            Net::Ndi => Box::new(ndi::Receiver::new(source)?),
            Net::Omt => Box::new(omt::Receiver::new(source)?),
        })
    }

    pub(crate) fn sender(self, name: &str) -> Result<Box<dyn Sender>, String> {
        Ok(match self {
            Net::Ndi => Box::new(ndi::Sender::new(name)?),
            Net::Omt => Box::new(omt::Sender::new(name)?),
        })
    }
}

/// Where a runtime library may be, as full paths only, in order: the given
/// folders (a variable the installer sets), the folder of the program, then
/// each folder of the `PATH`. Relative and empty entries are left out, so the
/// current folder is never searched.
pub(crate) fn runtime_candidates(file: &str, env_vars: &[&str]) -> Vec<PathBuf> {
    let dirs: Vec<std::ffi::OsString> = env_vars.iter().filter_map(std::env::var_os).collect();
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from));
    candidates_from(file, dirs, exe_dir, std::env::var_os("PATH"))
}

fn candidates_from(
    file: &str,
    dirs: Vec<std::ffi::OsString>,
    exe_dir: Option<PathBuf>,
    path: Option<std::ffi::OsString>,
) -> Vec<PathBuf> {
    let from_path = path.iter().flat_map(std::env::split_paths);
    dirs.into_iter()
        .map(PathBuf::from)
        .chain(exe_dir)
        .chain(from_path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(file))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Order {
    Rgba,
    Bgra,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alpha {
    Opaque,
    Straight,
    Premultiplied,
}

/// A received picture, still in the runtime's memory.
pub struct Picture<'a> {
    pub data: &'a [u8],
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub order: Order,
    pub alpha: Alpha,
}

/// Received sound: `channels` planes of `samples` floats, `plane` floats apart.
pub struct Sound<'a> {
    pub data: &'a [f32],
    pub channels: usize,
    pub samples: usize,
    pub plane: usize,
    pub rate: u32,
}

pub enum Got<'a> {
    Picture(Picture<'a>),
    Sound(Sound<'a>),
}

pub(crate) trait Receiver: Send {
    /// Waits up to `timeout_ms` for a picture or some sound, and hands it to `on`.
    fn capture(&mut self, timeout_ms: u32, on: &mut dyn FnMut(Got<'_>));
}

pub(crate) trait Sender: Send {
    fn video(&mut self, f: &Frame, fps: u32);
    /// Interleaved stereo at `AUDIO_RATE`.
    fn audio(&mut self, stereo: &[f32]);
    fn connections(&self) -> u32;
}

/// An NDI or OMT input: the latest picture fitted to the output size, and
/// the sound in stereo at the mixer's rate. The runtime reconnects by itself.
pub fn run_input(rt: &Arc<InputRt>, net: Net, source: &str, w: usize, h: usize) {
    let label = net.label();
    let source = source.trim();
    if source.is_empty() {
        rt.set_status(t!("netvideo.choose_source", label = label));
        return;
    }
    let mut receiver = match net.receiver(source) {
        Ok(r) => r,
        Err(e) => {
            rt.set_status(e);
            return;
        }
    };
    rt.set_status(t!("netvideo.searching", label = label, source = source));
    let mut spare: Option<Frame> = None;
    let mut scratch: Option<Frame> = None;
    let mut resampler = Resampler::default();
    let mut stereo = Vec::new();
    let mut heard: Option<Instant> = None;
    let mut lost = false;
    while !rt.stopped() {
        let mut got_any = false;
        receiver.capture(100, &mut |got| {
            got_any = true;
            match got {
                Got::Picture(p) => {
                    let mut out =
                        spare.take().filter(|f| (f.w, f.h) == (w, h)).unwrap_or_else(|| Frame::new(w, h));
                    fit(&p, &mut out, &mut scratch);
                    spare = rt.publish(out);
                }
                Got::Sound(s) => {
                    rt.set_channels(s.channels);
                    if let Some(ring) = &rt.audio {
                        hear(&s, rt.pick(), &mut resampler, &mut stereo, ring);
                    }
                }
            }
        });
        if got_any {
            if heard.is_none() || lost {
                rt.clear_status();
                lost = false;
            }
            heard = Some(Instant::now());
        } else if !lost && heard.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            lost = true;
            rt.set_status(t!("netvideo.lost", label = label, source = source));
        }
    }
}

/// Puts received sound in the input's ring, all of it. The sender runs on its
/// own clock: the sound loop keeps what waits there in step with the pictures
/// (`Drift::beside_pictures`), taking a frame more or less now and then, and
/// cutting back sound that came late or piled up, oldest first, at once when
/// a burst lands. Dropping the newest sound here instead would leave a sender
/// that runs a little fast behind its picture for good.
pub(crate) fn hear(
    s: &Sound,
    pick: Option<ChannelPick>,
    rs: &mut Resampler,
    stereo: &mut Vec<f32>,
    ring: &Ring,
) {
    to_stereo(s, pick, rs, stereo);
    ring.push(stereo);
}

/// Fills `out` with the picture, letterboxed when its shape differs.
pub(crate) fn fit(p: &Picture, out: &mut Frame, scratch: &mut Option<Frame>) {
    if (p.w, p.h) == (out.w, out.h) {
        convert(p, out);
        return;
    }
    let mut src = scratch.take().filter(|f| (f.w, f.h) == (p.w, p.h)).unwrap_or_else(|| Frame::new(p.w, p.h));
    convert(p, &mut src);
    let scale = (out.w as f32 / p.w as f32).min(out.h as f32 / p.h as f32);
    let dw = ((p.w as f32 * scale).round() as usize).clamp(1, out.w);
    let dh = ((p.h as f32 * scale).round() as usize).clamp(1, out.h);
    out.data.fill(0);
    out.blit_scaled(&src, ((out.w - dw) / 2) as i32, ((out.h - dh) / 2) as i32, dw, dh, 255);
    *scratch = Some(src);
}

/// Into RGBA with premultiplied alpha, as every picture here is.
fn convert(p: &Picture, out: &mut Frame) {
    let row_bytes = p.w * 4;
    out.data.par_chunks_mut(row_bytes).with_min_len(ROWS).enumerate().for_each(|(y, row)| {
        let src = &p.data[y * p.stride..y * p.stride + row_bytes];
        for (d, s) in row.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
            let [r, g, b] = match p.order {
                Order::Rgba => [s[0], s[1], s[2]],
                Order::Bgra => [s[2], s[1], s[0]],
            };
            *d = match p.alpha {
                Alpha::Opaque => [r, g, b, 255],
                Alpha::Premultiplied => [r, g, b, s[3]],
                Alpha::Straight => {
                    let a = s[3] as u32;
                    let times = |c: u8| ((c as u32 * a + 127) / 255) as u8;
                    [times(r), times(g), times(b), s[3]]
                }
            };
        }
    });
}

pub(crate) fn swap_red_blue(src: &[u8], out: &mut Vec<u8>) {
    out.resize(src.len(), 0);
    out.par_chunks_mut(1 << 16).zip(src.par_chunks(1 << 16)).for_each(|(d, s)| {
        for (d, s) in d.as_chunks_mut::<4>().0.iter_mut().zip(s.as_chunks::<4>().0) {
            *d = [s[2], s[1], s[0], s[3]];
        }
    });
}

/// Interleaved stereo to one plane per channel.
pub(crate) fn to_planar(stereo: &[f32], out: &mut Vec<f32>) {
    out.clear();
    out.extend(stereo.iter().step_by(2));
    out.extend(stereo.iter().skip(1).step_by(2));
}

/// Carries the channels picked and a rate change across blocks, so their
/// joins make no click.
#[derive(Default)]
pub(crate) struct Resampler {
    picker: Picker,
    /// The two sides picked, at the sender's rate.
    picked: Vec<f32>,
    /// Where the next output sample falls in the next block; -1 is the last
    /// sample of the previous block.
    pos: f64,
    last: [f32; 2],
}

/// Interleaved stereo at the mixer's rate, of the two channels picked. With
/// none picked, mono goes to both sides and channels past the second are left
/// out.
pub(crate) fn to_stereo(s: &Sound, pick: Option<ChannelPick>, rs: &mut Resampler, out: &mut Vec<f32>) {
    out.clear();
    let n = s.samples;
    if n == 0 {
        return;
    }
    let at = |i: usize, c: usize| s.data[c * s.plane + i];
    if s.rate as usize == AUDIO_RATE {
        rs.picker.read(pick, s.channels, n, at, out);
        (rs.pos, rs.last) = (0.0, [out[2 * n - 2], out[2 * n - 1]]);
        return;
    }
    rs.picked.clear();
    rs.picker.read(pick, s.channels, n, at, &mut rs.picked);
    let step = s.rate as f64 / AUDIO_RATE as f64;
    let (last, picked) = (rs.last, &rs.picked);
    let at = |i: isize, c: usize| if i < 0 { last[c] } else { picked[i as usize * 2 + c] };
    let mut pos = rs.pos;
    while pos < (n - 1) as f64 {
        let i = pos.floor();
        let t = (pos - i) as f32;
        let i = i as isize;
        for c in 0..2 {
            out.push(at(i, c) * (1.0 - t) + at(i + 1, c) * t);
        }
        pos += step;
    }
    (rs.pos, rs.last) = (pos - n as f64, [picked[2 * n - 2], picked[2 * n - 1]]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_candidates_are_full_paths_only() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let at = |name: &str| format!("{root}{name}");
        let path = format!("rel{sep}{sep}{}{sep}.{sep}{}", at("bin"), at("tools"));
        let got = candidates_from(
            "x.dll",
            vec!["relatif".into(), at("ndi").into(), "".into()],
            Some(PathBuf::from(at("app"))),
            Some(path.into()),
        );
        assert!(got.iter().all(|p| p.is_absolute()), "{got:?}");
        assert!(got.iter().all(|p| p.file_name().unwrap() == "x.dll"));
        assert!(!got.contains(&PathBuf::from("x.dll")), "never the bare name");
        let order: Vec<PathBuf> = got.iter().map(|p| p.parent().unwrap().to_path_buf()).collect();
        let want: Vec<PathBuf> =
            ["ndi", "app", "bin", "tools"].iter().map(|n| PathBuf::from(at(n))).collect();
        assert_eq!(order, want);
    }

    use super::*;

    fn picture(data: &[u8], w: usize, h: usize, stride: usize, order: Order, alpha: Alpha) -> Frame {
        let mut out = Frame::new(w, h);
        fit(&Picture { data, w, h, stride, order, alpha }, &mut out, &mut None);
        out
    }

    #[test]
    fn received_pixels_come_out_rgba_premultiplied() {
        // One pixel per row and padding after it, which must be skipped.
        let rows = [10, 20, 30, 128, 9, 9, 9, 9, 200, 100, 50, 255, 9, 9, 9, 9];
        let straight = picture(&rows, 1, 2, 8, Order::Rgba, Alpha::Straight);
        assert_eq!(straight.data, [5, 10, 15, 128, 200, 100, 50, 255]);
        let bgr = picture(&rows, 1, 2, 8, Order::Bgra, Alpha::Opaque);
        assert_eq!(bgr.data, [30, 20, 10, 255, 50, 100, 200, 255]);
        let kept = picture(&rows, 1, 2, 8, Order::Rgba, Alpha::Premultiplied);
        assert_eq!(kept.data, [10, 20, 30, 128, 200, 100, 50, 255]);
    }

    #[test]
    fn another_shape_is_letterboxed_in_the_middle() {
        let red = [255u8, 0, 0, 255].repeat(4 * 4);
        let mut out = Frame::new(8, 4);
        fit(
            &Picture { data: &red, w: 4, h: 4, stride: 16, order: Order::Rgba, alpha: Alpha::Opaque },
            &mut out,
            &mut None,
        );
        let px = |x: usize, y: usize| &out.data[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        assert_eq!(px(0, 2), [0, 0, 0, 0], "the sides stay clear");
        assert_eq!(px(7, 2), [0, 0, 0, 0]);
        assert_eq!(px(2, 0), [255, 0, 0, 255]);
        assert_eq!(px(5, 3), [255, 0, 0, 255]);
    }

    #[test]
    fn mono_sound_reaches_both_sides() {
        let plane = [0.1f32, 0.2, 0.3];
        let mut out = Vec::new();
        let s = Sound { data: &plane, channels: 1, samples: 3, plane: 3, rate: 48_000 };
        to_stereo(&s, None, &mut Resampler::default(), &mut out);
        assert_eq!(out, [0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
    }

    /// Eight channels as an NDI or OMT sender gives them, at our rate and at
    /// another, in planes with room between them: only the two picked are
    /// heard, from the first block after they are, and with no click.
    #[test]
    fn only_the_picked_channels_of_a_sender_are_heard() {
        for (rate, frames) in [(48_000u32, 1600), (96_000, 3200), (44_100, 1470)] {
            let mut rs = Resampler::default();
            let (mut all, mut out) = (Vec::new(), Vec::new());
            for block in 0..90 {
                let plane = frames + 32;
                let mut data = vec![9f32; plane * 8];
                for (n, v) in data.iter_mut().enumerate().filter(|(n, _)| n % plane < frames) {
                    let t = (block * frames + n % plane) as f64 / rate as f64;
                    let hz = crate::channeltest::pitch(n / plane) as f64;
                    *v = (t * hz * std::f64::consts::TAU).sin() as f32 * 0.2;
                }
                let s = Sound { data: &data, channels: 8, samples: frames, plane, rate };
                // Not at a tenth of a second, where every tone is at zero.
                let pick = (block >= 47).then_some(ChannelPick { left: 5, right: 6 });
                to_stereo(&s, pick, &mut rs, &mut out);
                all.extend_from_slice(&out);
            }
            let heard = |stereo: &[f32]| {
                [0, 1].map(|c| {
                    let side: Vec<f32> = stereo.iter().skip(c).step_by(2).copied().collect();
                    crate::channeltest::heard(&side)
                })
            };
            assert_eq!(heard(&all[..2 * 48_000]), [vec![1], vec![2]], "{rate}: nothing chosen");
            assert_eq!(heard(&all[2 * 80_000..]), [vec![5], vec![6]], "{rate}: 5 and 6");
            let most = 0.2 * std::f32::consts::TAU * crate::channeltest::pitch(5) / 48_000.0;
            let step = crate::channels::tests::steepest(&all);
            assert!(step < most * 1.1, "{rate}: a step of {step} for {most}");
        }
    }

    #[test]
    fn a_channel_the_sender_does_not_have_is_silence() {
        let data = [0.1f32, 0.2, 0.3, 0.4];
        let s = Sound { data: &data, channels: 2, samples: 2, plane: 2, rate: 48_000 };
        let mut out = Vec::new();
        to_stereo(&s, Some(ChannelPick { left: 5, right: 2 }), &mut Resampler::default(), &mut out);
        assert_eq!(out, [0.0, 0.3, 0.0, 0.4]);
    }

    #[test]
    fn another_rate_keeps_its_length_and_joins_blocks_smoothly() {
        // A rising ramp at 44.1 kHz, cut into blocks: the result must rise
        // all along, block joins included, and last as long.
        let mut rs = Resampler::default();
        let (mut all, mut out) = (Vec::new(), Vec::new());
        for block in 0..100 {
            let planes: Vec<f32> =
                (0..2).flat_map(|_| (0..441).map(move |i| (block * 441 + i) as f32 / 44_100.0)).collect();
            let s = Sound { data: &planes, channels: 2, samples: 441, plane: 441, rate: 44_100 };
            to_stereo(&s, None, &mut rs, &mut out);
            all.extend_from_slice(&out);
        }
        let left: Vec<f32> = all.iter().step_by(2).copied().collect();
        assert!((left.len() as i64 - 48_000).abs() <= 2, "{} échantillons", left.len());
        assert!(left.windows(2).all(|w| w[1] > w[0]), "la rampe doit monter sans saut");
    }

    #[test]
    fn sent_sound_and_pictures_are_laid_out_as_the_protocols_want() {
        let mut planar = Vec::new();
        to_planar(&[1.0, -1.0, 2.0, -2.0], &mut planar);
        assert_eq!(planar, [1.0, 2.0, -1.0, -2.0]);
        let mut bgra = Vec::new();
        swap_red_blue(&[1, 2, 3, 4, 5, 6, 7, 8], &mut bgra);
        assert_eq!(bgra, [3, 2, 1, 4, 7, 6, 5, 8]);
    }
}
