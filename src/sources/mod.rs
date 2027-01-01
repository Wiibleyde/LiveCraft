//! Live inputs. Each runs on its own thread and publishes its latest frame;
//! nothing waits on a slow source. Files, cameras, the screen and microphones
//! are decoded by an ffmpeg process that already scales to the output size.

mod audio_in;
mod capture;
mod decoder;
mod ffmpeg_log;
mod pipe;
mod ring;
mod rt;
mod synth;
#[cfg(test)]
mod tests;

pub(crate) use audio_in::*;
pub(crate) use capture::*;
pub(crate) use decoder::*;
pub(crate) use ffmpeg_log::*;
pub(crate) use pipe::*;
pub(crate) use ring::*;
pub(crate) use rt::*;
use synth::*;
pub(crate) use synth::{PastEnd, Viewer};

use crate::channels::{self, FADE, Picker, SoundLog};
use crate::clock::AUDIO_RATE;
use crate::decode::{self, Hardware};
use crate::deinterlace::{self, Origin};
use crate::frame::Frame;
use crate::model::{ChannelPick, Deinterlace, Input, Kind, ListItem, TitleObject, TitleStyle};
use crate::netvideo::{self, Net};
use crate::nv12::{Matrix, Nv12};
use crate::playout::{self, Playout};
use crate::titles::{self, Stroke};
use crate::{playback, text};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) fn ffmpeg_missing() -> &'static str {
    t!("sources.ffmpeg_missing")
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    pub playing: bool,
    pub pos_ms: u64,
    pub item: u64,
}

/// `hardware` allows decoding on the graphics card where it pays off.
pub fn start(input: &Input, w: usize, h: usize, fps: u32, hardware: bool) -> Arc<InputRt> {
    start_seeded(input, w, h, fps, hardware, None, None)
}

/// Like `start`, showing `seed` until the source has its first picture, and
/// carrying on from `resume` when it replaces a source that was running.
pub fn start_seeded(
    input: &Input,
    w: usize,
    h: usize,
    fps: u32,
    hardware: bool,
    seed: Option<Arc<Frame>>,
    resume: Option<Resume>,
) -> Arc<InputRt> {
    // A delay's sound is made in the sound loop, from its source's.
    let has_audio = input.kind.has_audio() && !matches!(input.kind, Kind::VideoDelay { .. });
    // Files and countdowns wait until something starts them.
    let countdown = matches!(input.kind, Kind::Title { style: TitleStyle::Countdown, .. });
    let waits = input.kind.has_timeline() || countdown;
    let rt = if let Kind::VideoCall { .. } = input.kind {
        InputRt::for_call()
    } else if let Kind::Ndi { .. } | Kind::Omt { .. } = input.kind {
        InputRt::for_lumps()
    } else if let Kind::Network { url, buffer_ms } = &input.kind
        && !crate::audio::may_run_ahead(url)
    {
        InputRt::for_network(fps, *buffer_ms)
    } else {
        InputRt::new(has_audio, !waits)
    };
    rt.set_deinterlace(input.deinterlacing());
    rt.set_pick(input.audio.source);
    rt.seed(seed);
    if let Some(r) = resume {
        if waits {
            rt.playing.store(r.playing, Ordering::Relaxed);
            rt.set_position(r.pos_ms);
        }
        // A presentation stays on its slide when its source is started again.
        if waits || matches!(input.kind, Kind::PowerPoint { .. }) {
            rt.set_item(r.item);
        }
    }
    let kind = input.kind.clone();
    let (worker, watched) = (rt.clone(), rt.clone());
    thread::spawn(move || guarded(&watched, || run(worker, kind, w, h, fps, hardware)));
    rt
}

/// Runs an input's source thread. A source that panics must not leave a
/// frozen picture nobody can explain: the input says it stopped, and the
/// processes it started are ended.
pub(super) fn guarded(rt: &InputRt, run: impl FnOnce()) {
    if let Err(why) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        let why = why
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| why.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        eprintln!("input source stopped on a panic: {why}");
        rt.kill_children();
        rt.set_status(t!("sources.crashed"));
    }
}

fn run(rt: Arc<InputRt>, kind: Kind, w: usize, h: usize, fps: u32, hardware: bool) {
    let card = hardware.then_some(decode::CARD).flatten();
    match kind {
        Kind::Bars => {
            rt.publish(titles::test_card(w, h));
        }
        Kind::Solid { color } => {
            rt.publish(Frame::solid(w, h, color));
        }
        // These are built by the mixer, which sees all the inputs.
        Kind::Scene | Kind::Mix { .. } | Kind::VirtualSet { .. } | Kind::VideoDelay { .. } => {}
        // Drawn by the engine, which reads the clocks (`production_clock.rs`).
        Kind::ProductionClock { .. } => {}
        Kind::Tone => {
            if let Some(ring) = &rt.audio {
                run_tone(&rt, ring);
            }
        }
        Kind::SystemAudio => {
            if let Some(ring) = &rt.audio {
                run_system_audio(&rt, ring);
            }
        }
        Kind::Motion => run_motion(&rt, w, h, fps),
        Kind::Clock => run_clock(&rt, w, h),
        Kind::Image { path } => match titles::load_image(&path, w, h) {
            Ok(f) => {
                rt.publish(f);
            }
            Err(e) => rt.set_status(t!("sources.unreadable_image", error = e)),
        },
        Kind::Photos { folder, seconds } => run_photos(&rt, &folder, seconds, w, h),
        Kind::PowerPoint { path } => crate::slides::run(&rt, &path, w, h),
        Kind::Title { text, sub, style, color, accent, ticker_speed, countdown_ms, font, size, .. } => {
            match style {
                TitleStyle::Ticker => run_ticker(&rt, &text, color, accent, ticker_speed, w, h, fps),
                TitleStyle::Countdown => run_countdown(&rt, countdown_ms, color, w, h),
                TitleStyle::LowerThird => {
                    rt.publish(titles::lower_third(&text, &sub, color, accent, w, h));
                }
                TitleStyle::Centered => {
                    rt.publish(titles::centered(&text, &sub, color, &font, size, w, h));
                }
            }
        }
        Kind::Designed { objects, .. } => run_designed(&rt, &objects, w, h),
        Kind::Video { path, looped, mark_in, mark_out, rate } => {
            rt.end_ms.store(mark_out, Ordering::Relaxed);
            let spec = playback::Spec::file(path, looped, mark_in, mark_out, rate, true);
            playback::run_file(&rt, spec, w, h, fps, card);
        }
        Kind::ImageSequence { first, fps: seq_fps, looped } => {
            match playback::Spec::sequence(&first, seq_fps, looped) {
                Some(spec) => playback::run_file(&rt, spec, w, h, fps, None),
                None => rt.set_status(t!("sources.sequence_needs_number")),
            }
        }
        Kind::AudioFile { path, looped } => {
            if let Some(ring) = &rt.audio {
                playback::run_audio_file(&rt, ring, &path, looped);
            }
        }
        Kind::Dvd { path, title } => playback::run_dvd(&rt, &path, title, w, h, fps),
        Kind::List { items, auto_next, looped, shuffle, .. } => {
            let enabled: Vec<ListItem> = items.into_iter().filter(|i| i.enabled).collect();
            playback::run_list(&rt, enabled, auto_next, looped, shuffle, w, h, fps, card);
        }
        Kind::Camera { device, mode, .. } => run_camera(&rt, &device, &mode, w, h, fps),
        Kind::Network { url, buffer_ms } => {
            let mut args: Vec<String> = Vec::new();
            if url.starts_with("rtsp://") {
                args.extend(["-rtsp_transport".into(), "tcp".into()]);
            }
            if buffer_ms == 0 {
                args.extend(["-fflags".into(), "nobuffer".into(), "-flags".into(), "low_delay".into()]);
            }
            args.extend(live_probe().map(String::from));
            args.extend(["-i".into(), url]);
            run_capture_as(&rt, args, w, h, fps, card, Some(Origin::Stream));
        }
        Kind::Ndi { source } => netvideo::run_input(&rt, Net::Ndi, &source, w, h),
        Kind::Omt { source } => netvideo::run_input(&rt, Net::Omt, &source, w, h),
        Kind::Screen => match crate::platform::screen_input(fps) {
            Ok(args) => run_capture(&rt, args, w, h, fps, None),
            Err(why) => rt.set_status(why),
        },
        Kind::Microphone { device } => {
            if let Some(ring) = &rt.audio {
                run_audio_capture(
                    &rt,
                    ring,
                    || crate::platform::microphone_input(&device),
                    |why| t!("sources.mic_lost", reason = why),
                );
            }
        }
        Kind::Replay => playback::run_replay(&rt, w, h, fps),
        Kind::Browser { url, alpha } => crate::browser::run_browser(&rt, &url, alpha, w, h, fps),
        Kind::Telestrator { .. } => run_telestrator(&rt, w, h),
        Kind::VideoCall { stun, turn, turn_user, turn_password, .. } => {
            let ice = crate::call::ice_servers(&stun, &turn, &turn_user, &turn_password);
            crate::call::run_call(&rt, &ice, w, h, fps);
        }
    }
}
