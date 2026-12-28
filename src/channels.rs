//! Which channels of its source an input plays (`ChannelPick`): picking two of
//! them, in sound that comes with all of its channels, and as ffmpeg does it.

use crate::clock::AUDIO_RATE;
use crate::model::ChannelPick;

/// Frames over which one choice gives way to another, 5 ms: a jump from one
/// sound to another is a click.
pub const FADE: usize = AUDIO_RATE / 200;

/// Where a side comes from, counted from 0. None is silence.
type Side = Option<usize>;

/// What feeds the left and the right of a source of `channels`. With nothing
/// chosen, its first two, or its only one on both.
fn sides(pick: Option<ChannelPick>, channels: usize) -> [Side; 2] {
    match pick {
        None => [Some(0), Some(usize::from(channels > 1))],
        Some(p) => p.sides().map(|n| Some(n as usize - 1).filter(|c| *c < channels)),
    }
}

/// Picks an input's two sides out of all its source's channels, block after
/// block, and moves to another choice without a click.
#[derive(Default)]
pub struct Picker {
    now: Option<[Side; 2]>,
    /// What was played before, for `fading` more frames.
    before: [Side; 2],
    fading: usize,
}

impl Picker {
    /// Adds `frames` of interleaved stereo to `out`; `at` gives the sample of
    /// a frame on a channel.
    pub fn read(
        &mut self,
        pick: Option<ChannelPick>,
        channels: usize,
        frames: usize,
        at: impl Fn(usize, usize) -> f32,
        out: &mut Vec<f32>,
    ) {
        let want = sides(pick, channels);
        let mut now = *self.now.get_or_insert(want);
        // One change at a time: another made meanwhile waits for its end.
        if self.fading == 0 && now != want {
            (self.before, self.fading) = (now, FADE);
            (now, self.now) = (want, Some(want));
        }
        // The source may have fewer channels than when the side was chosen.
        let sample = |n: usize, side: Side| side.filter(|c| *c < channels).map_or(0.0, |c| at(n, c));
        let changing = self.fading.min(frames);
        for n in 0..changing {
            let t = 1.0 - (self.fading - n) as f32 / (FADE + 1) as f32;
            out.extend([0, 1].map(|s| {
                let (from, to) = (sample(n, self.before[s]), sample(n, now[s]));
                from + (to - from) * t
            }));
        }
        self.fading -= changing;
        out.extend((changing..frames).flat_map(|n| now.map(|side| sample(n, side))));
    }
}

/// ffmpeg's filter keeping the two chosen channels. One the source does not
/// have comes out silent.
pub fn pair_filter(p: ChannelPick) -> String {
    let [left, right] = p.sides().map(|n| n - 1);
    format!("pan=stereo|c0=c{left}|c1=c{right}")
}

/// ffmpeg's filter giving `ChannelPick::MOST` channels whatever the source has,
/// the ones it lacks silent. A live source is read so, and picked from here:
/// opening it again for each choice would cut it.
pub fn every_filter() -> String {
    let same: String = (0..ChannelPick::MOST).map(|n| format!("|c{n}=c{n}")).collect();
    format!("pan={}c{same}", ChannelPick::MOST)
}

/// Reads in ffmpeg's log how many channels the sound it plays has: its inputs'
/// streams are listed, then which one goes where.
#[derive(Default)]
pub struct SoundLog {
    streams: Vec<(String, usize)>,
}

impl SoundLog {
    pub fn line(&mut self, line: &str) -> Option<usize> {
        let line = line.trim_start().strip_prefix("Stream #")?;
        if let Some((from, _)) = line.split_once(" -> #") {
            return self.streams.iter().find(|(id, _)| id == from).map(|(_, n)| *n);
        }
        let (name, format) = line.split_once(": Audio: ")?;
        // The id, without the language and the like: `0:1(eng)`, `0:1[0x101]`.
        let id = name.split(['(', '[']).next()?;
        let layout = format.split(", ").skip_while(|f| !f.ends_with(" Hz")).nth(1)?;
        self.streams.push((id.to_string(), layout_channels(layout)?));
        None
    }
}

/// How many channels one of ffmpeg's channel layouts has: `stereo`,
/// `5.1(side)`, `16 channels (FL+FR+...)`.
fn layout_channels(layout: &str) -> Option<usize> {
    let name = layout.trim();
    if let Some((n, _)) = name.split_once(" channels") {
        return n.parse().ok();
    }
    if let Some(order) = name.strip_prefix("ambisonic ") {
        return order.parse::<usize>().ok().map(|n| (n + 1) * (n + 1));
    }
    match name.split('(').next()? {
        "mono" => Some(1),
        "stereo" | "downmix" | "binaural" => Some(2),
        "quad" => Some(4),
        "hexagonal" => Some(6),
        "octagonal" | "cube" => Some(8),
        "hexadecagonal" => Some(16),
        // 5.1, 7.1.4: each number counts speakers of its own.
        dotted if dotted.contains('.') => dotted.split('.').map(|n| n.parse::<usize>().ok()).sum(),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::channeltest::{heard, pitch};

    /// `channels` planes of a test source, each `level` loud at its pitch.
    pub(crate) fn planes(channels: usize, from: usize, frames: usize, level: f32) -> Vec<f32> {
        (0..channels)
            .flat_map(|c| {
                let w = std::f64::consts::TAU * pitch(c) as f64 / AUDIO_RATE as f64;
                (from..from + frames).map(move |n| (n as f64 * w).sin() as f32 * level)
            })
            .collect()
    }

    /// The steepest step from one frame to the next on either side.
    pub(crate) fn steepest(stereo: &[f32]) -> f32 {
        stereo.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0.0, f32::max)
    }

    fn side(stereo: &[f32], s: usize) -> Vec<f32> {
        stereo.iter().skip(s).step_by(2).copied().collect()
    }

    fn pick(left: u8, right: u8) -> Option<ChannelPick> {
        Some(ChannelPick { left, right })
    }

    #[test]
    fn nothing_chosen_is_the_first_pair_and_a_missing_channel_is_silence() {
        assert_eq!(sides(None, 8), [Some(0), Some(1)]);
        assert_eq!(sides(None, 1), [Some(0), Some(0)], "mono goes to both sides");
        assert_eq!(sides(pick(5, 6), 8), [Some(4), Some(5)]);
        assert_eq!(sides(pick(3, 3), 8), [Some(2), Some(2)], "one channel to both");
        assert_eq!(sides(pick(2, 5), 2), [Some(1), None]);
        // A number no one could choose, from a file edited by hand.
        assert_eq!(sides(pick(0, 200), 64), [Some(0), Some(15)]);
    }

    #[test]
    fn a_choice_changes_without_a_click_whatever_the_blocks() {
        let sound = planes(8, 0, 48_000, 0.2);
        for block in [64, 960, 1470] {
            let mut picker = Picker::default();
            let mut out = Vec::new();
            for from in (0..48_000).step_by(block) {
                let frames = block.min(48_000 - from);
                let choice = if from < 20_000 { pick(1, 2) } else { pick(5, 6) };
                picker.read(choice, 8, frames, |n, c| sound[c * 48_000 + from + n], &mut out);
            }
            assert_eq!(out.len(), 96_000);
            // The highest pitch there goes no faster than this.
            let most = 0.2 * std::f32::consts::TAU * pitch(5) / AUDIO_RATE as f32;
            assert!(steepest(&out) < most * 1.1, "blocks of {block}: {} for {most}", steepest(&out));
            assert_eq!(
                (heard(&side(&out[..38_400], 0)), heard(&side(&out[..38_400], 1))),
                (vec![1], vec![2])
            );
            let after = &out[48_000..];
            assert_eq!((heard(&side(after, 0)), heard(&side(after, 1))), (vec![5], vec![6]));
        }
    }

    #[test]
    fn a_source_that_loses_channels_goes_silent_where_they_were() {
        let mut picker = Picker::default();
        let mut out = Vec::new();
        picker.read(pick(5, 1), 8, 4, |_, c| c as f32 + 1.0, &mut out);
        assert_eq!(out, [5.0, 1.0].repeat(4));
        out.clear();
        picker.read(pick(5, 1), 2, 2 * FADE, |_, c| c as f32 + 1.0, &mut out);
        assert_eq!(out[2 * FADE..], [0.0, 1.0].repeat(FADE));
    }

    #[test]
    fn ffmpeg_is_asked_for_the_channels_counted_from_zero() {
        assert_eq!(pair_filter(ChannelPick { left: 5, right: 6 }), "pan=stereo|c0=c4|c1=c5");
        let every = every_filter();
        assert!(every.starts_with("pan=16c|c0=c0|c1=c1|") && every.ends_with("|c15=c15"), "{every}");
    }

    #[test]
    fn the_channels_of_the_sound_played_are_read_from_the_log() {
        let read = |log: &str| {
            let mut sound = SoundLog::default();
            log.lines().filter_map(|l| sound.line(l)).last()
        };
        let log = "  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p, 1920x1080, 25 fps\n  \
                   Stream #0:1[0x2](eng): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 128 kb/s\n  \
                   Stream #0:2[0x3](fra): Audio: pcm_s24le (in24 / 0x34326E69), 48000 Hz, 7.1, s32 (24 bit)\n\
                   Stream mapping:\n  \
                   Stream #0:2 -> #0:0 (pcm_s24le (native) -> pcm_s16le (native))\n\
                   Output #0, s16le, to 'pipe:1':\n  \
                   Stream #0:0(fra): Audio: pcm_s16le, 48000 Hz, stereo, s16, 1536 kb/s\n";
        assert_eq!(read(log), Some(8), "the stream played, not the first nor the output");
        assert_eq!(read(&log.replace("Stream #0:2 ->", "Stream #0:0 ->")), None, "a picture only");
        for (layout, count) in [
            ("mono", 1),
            ("5.1(side)", 6),
            ("7.1.4", 12),
            ("quad(side)", 4),
            ("22.2", 24),
            ("16 channels (FL+FR+FC)", 16),
            ("5 channels", 5),
            ("ambisonic 1", 4),
        ] {
            assert_eq!(layout_channels(layout), Some(count), "{layout}");
        }
        assert_eq!(layout_channels("fltp"), None);
    }
}
