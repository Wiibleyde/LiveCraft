//! Part of `--selftest`: a file with another tone on each of its eight
//! channels, played by two inputs at once, each on channels of its own. Both
//! are recorded side by side, one changing channels on the way: only the tones
//! chosen are heard, and the picture goes on.

use crate::clock::AUDIO_RATE;
use crate::engine::Engine;
use crate::functions::Args;
use crate::model::*;
use crate::playtest::{make, until};
use crate::tone_check::power_at;
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

/// The pitch channel `n`, from 0, of a test source plays: all apart, each a
/// whole number of periods in a tenth of a second.
pub(crate) fn pitch(n: usize) -> f32 {
    300.0 + 200.0 * n as f32
}

/// The channels, from 1, heard in one side of a test source, each at least a
/// tenth as loud as `LEVEL`.
pub(crate) fn heard(samples: &[f32]) -> Vec<usize> {
    let pieces = samples.as_chunks::<{ AUDIO_RATE / 10 }>().0.iter();
    let count = pieces.len().max(1) as f32;
    let power = |hz| pieces.clone().map(|p| power_at(p, hz, AUDIO_RATE)).sum::<f32>() / count;
    let least = (LEVEL / 10.0).powi(2) / 2.0;
    (1..=ChannelPick::MOST as usize).filter(|n| power(pitch(n - 1)) > least).collect()
}

/// How loud each channel of a test source is.
pub(crate) const LEVEL: f32 = 0.2;

/// ffmpeg's generator of a test source's sound.
fn tones(channels: usize) -> String {
    let each: Vec<String> = (0..channels).map(|n| format!("{LEVEL}*sin(2*PI*{}*t)", pitch(n))).collect();
    format!("aevalsrc=exprs={}:s={AUDIO_RATE}", each.join("|"))
}

/// A file of `seconds` with a picture and `channels` tones.
fn clip(dir: &str, channels: usize, seconds: u32) -> Result<String, String> {
    let sound = format!("{}:d={seconds}", tones(channels));
    let picture = format!("testsrc2=s=320x180:r=25:d={seconds}");
    let args = ["-f", "lavfi", "-i", &picture, "-f", "lavfi", "-i", &sound, "-c:v", "libx264", "-preset"];
    let rest = ["ultrafast", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le"];
    make(&[&args[..], &rest[..]].concat(), &format!("{dir}/canaux-{channels}.mkv"))
}

/// One side of a recording's sound track.
fn side(path: &str, track: usize, side: usize) -> Result<Vec<f32>, String> {
    let out = crate::ffmpeg::command()
        .args(["-v", "error", "-i", path, "-map", &format!("0:a:{track}")])
        .args(crate::pcm::s16_args())
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let mut samples = Vec::new();
    crate::pcm::read_s16le(&out.stdout, &mut samples);
    Ok(samples.into_iter().skip(side).step_by(2).collect())
}

pub(crate) fn check(dir: &str) -> Result<String, String> {
    let dir = format!("{dir}/canaux");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = clip(&dir, 8, 4)?;
    let mut p = Project::blank();
    (p.out_w, p.out_h, p.fps) = (320, 180, 25);
    let input = |id: u64, left, right| {
        let video = Kind::Video { path: path.clone(), looped: true, mark_in: 0, mark_out: 0, rate: 1.0 };
        let mut i = Input::new(id, format!("Canaux {id}"), video);
        i.audio.source = Some(ChannelPick { left, right });
        (i.audio.buses, i.audio.follow) = (1 << id, false);
        i
    };
    p.inputs = vec![input(1, 5, 6), input(2, 3, 3)];
    p.program = Some(1);
    let r = &mut p.records[0];
    (r.container, r.folder) = ("mkv".into(), dir.clone());
    r.audio = AudioPick::all().into_iter().find(|(n, _)| n == "AB").ok_or("pistes AB absentes")?.1;
    p.records[1].enabled = false;
    let engine = Engine::start(p);
    let recorded = (|| {
        let [one, two] = [1, 2].map(|id| engine.rt(id));
        let (one, two) = (one.ok_or("entrée absente")?, two.ok_or("entrée absente")?);
        for id in ["1", "2"] {
            engine.call("Play", &Args::new().input(id))?;
        }
        until(10.0, "les deux entrées jouent", || one.peak() > 0.1 && two.peak() > 0.1)?;
        until(5.0, "les canaux de la source comptés", || one.channels() == Some(8))?;
        let file = engine.start_recording(&dir)?;
        sleep(Duration::from_millis(2500));
        let (seq, launches, picture) = (one.seq(), one.launches(), one.child_ids()[0]);
        engine.state.lock().unwrap().audio_mut(1).ok_or("entrée absente")?.source =
            Some(ChannelPick { left: 7, right: 2 });
        sleep(Duration::from_millis(3000));
        let frames = one.seq() - seq;
        // Another decoder for the sound, the picture's never touched.
        if one.launches() != launches + 1 || !one.child_ids().contains(&picture) || frames < 65 {
            return Err(format!(
                "changer de canaux a relancé l'image : {} lancement(s), {frames} images en 3 s",
                one.launches() - launches
            ));
        }
        engine.stop_recording();
        until(10.0, "l'enregistrement terminé", || !engine.is_recording())?;
        Ok(file)
    })();
    // The files are whole once the engine has stopped.
    engine.shutdown();
    let file = recorded?;
    let mut said = Vec::new();
    for (track, at, want) in [
        (0, 0.5..2.0, [vec![5], vec![6]]),
        (0, 3.8..5.0, [vec![7], vec![2]]),
        (1, 0.5..5.0, [vec![3], vec![3]]),
    ] {
        let samples = |s: f64| (s * AUDIO_RATE as f64) as usize;
        let mut got = Vec::new();
        for n in 0..2 {
            let sound = side(&file, track, n)?;
            let part = sound.get(samples(at.start)..samples(at.end));
            got.push(heard(part.ok_or(format!("{file} : son trop court"))?));
        }
        if got != want {
            return Err(format!(
                "piste {track}, {at:?} s : canaux {got:?} entendus au lieu de {want:?} ({file})"
            ));
        }
        said.push(format!("{}+{}", got[0][0], got[1][0]));
    }
    Ok(format!(
        "canaux d'un fichier de 8 : {}, le même fichier deux fois, sans relancer l'image",
        said.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::timed_fill;
    use crate::channels::FADE;
    use crate::channels::tests::steepest;
    use crate::drift::Drift;
    use crate::sources::{self, InputRt, run_audio_capture, run_capture};
    use std::sync::Arc;
    use std::time::Instant;

    const BLOCK: usize = AUDIO_RATE / 50;

    fn have_ffmpeg() -> bool {
        let there = crate::ffmpeg::capabilities().answered();
        if !there {
            eprintln!("ignoré : pas de ffmpeg");
        }
        there
    }

    fn pick(left: u8, right: u8) -> Option<ChannelPick> {
        Some(ChannelPick { left, right })
    }

    /// A folder for a test's file, removed after it.
    struct Folder(String);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("livecraft-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.to_string_lossy().into_owned())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Takes an input's sound at the pace the sound loop does, and keeps it.
    struct Listener {
        rt: Arc<InputRt>,
        drift: Drift,
        next: Instant,
        all: Vec<f32>,
    }

    impl Listener {
        fn new(rt: &Arc<InputRt>) -> Self {
            Self { rt: rt.clone(), drift: Drift::default(), next: Instant::now(), all: Vec::new() }
        }

        /// Listens until `done`, at most 15 s. Says whether it came.
        fn until(&mut self, mut done: impl FnMut(&[f32]) -> bool) -> bool {
            let ring = self.rt.audio.clone().unwrap();
            let mut out = vec![0f32; 2 * BLOCK];
            for _ in 0..750 {
                if done(&self.all) {
                    return true;
                }
                std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
                self.next += Duration::from_millis(20);
                match &self.rt.playout {
                    Some(po) => {
                        timed_fill(po, &ring, &mut self.drift, 0.0, &mut out);
                    }
                    None => ring.pull(&mut out),
                }
                self.all.extend_from_slice(&out);
            }
            false
        }

        fn listen(&mut self, seconds: f64) {
            let blocks = self.all.len() + (seconds * 50.0) as usize * 2 * BLOCK;
            self.until(|all| all.len() >= blocks);
        }

        /// The channels heard on each side in the last tenths of a second.
        fn last(&self, tenths: usize) -> [Vec<usize>; 2] {
            let from = self.all.len() - tenths * 2 * AUDIO_RATE / 10;
            [0, 1].map(|s| heard(&self.all[from..].iter().skip(s).step_by(2).copied().collect::<Vec<_>>()))
        }
    }

    /// The most a sound of one channel moves from a frame to the next.
    fn slope(channel: usize) -> f32 {
        LEVEL * std::f32::consts::TAU * pitch(channel - 1) / AUDIO_RATE as f32
    }

    fn video(path: &str, source: Option<ChannelPick>) -> Input {
        let kind = Kind::Video { path: path.into(), looped: false, mark_in: 0, mark_out: 0, rate: 1.0 };
        let mut input = Input::new(1, "Canaux", kind);
        input.audio.source = source;
        input
    }

    fn play(path: &str, source: Option<ChannelPick>) -> Arc<InputRt> {
        let rt = sources::start(&video(path, source), 320, 180, 25, false);
        rt.control(sources::Transport::Play);
        rt
    }

    /// The channels change under a playing file: at the very sample, so the
    /// file lasts as long as it does and its sound stays with its picture, with
    /// no click, and only the sound's decoder starts again.
    #[test]
    fn a_playing_file_changes_channels_where_it_stands() {
        if !have_ffmpeg() {
            return;
        }
        let dir = Folder::new("canaux-joue");
        let path = clip(&dir.0, 8, 4).unwrap();
        let rt = play(&path, pick(5, 6));
        let mut ear = Listener::new(&rt);
        assert!(ear.until(|all| all.iter().any(|v| *v != 0.0)), "no sound");
        let first = ear.all.iter().position(|v| *v != 0.0).unwrap() / 2;
        ear.listen(1.0);
        assert_eq!(ear.last(5), [vec![5], vec![6]]);
        let (launches, picture, changed) = (rt.launches(), rt.child_ids()[0], ear.all.len());
        rt.set_pick(pick(3, 4));
        // A busy machine takes its time to start a decoder.
        for _ in 0..25 {
            ear.listen(0.1);
            if ear.last(5) == [vec![3], vec![4]] {
                break;
            }
        }
        assert_eq!(ear.last(5), [vec![3], vec![4]]);
        assert_eq!(rt.channels(), Some(8));
        assert_eq!(rt.launches(), launches + 1, "the sound's decoder alone");
        assert!(rt.child_ids().contains(&picture), "the picture's goes on");
        // The place in the file, by the wave itself, frames counted as they
        // leave the ring: a busy machine may have padded what was heard.
        let ring = rt.audio.clone().unwrap();
        let (heard, left) = (ear.all.len() / 2, ring.left() as usize);
        let off = (1..=3 * AUDIO_RATE / 10)
            .map(|back| {
                let t = (left - back) as f64 / AUDIO_RATE as f64;
                let want = (t * pitch(2) as f64 * std::f64::consts::TAU).sin() as f32 * LEVEL;
                (ear.all[2 * (heard - back)] - want).abs()
            })
            .fold(0f32, f32::max);
        assert!(off < 0.02, "the sound is not where the file is: {off} away");
        // Padding is a step of its own, and none of this change's doing.
        if heard - first < left {
            let step = steepest(&ear.all[2 * first..]);
            assert!(step < slope(6) * 1.2, "a step of {step} for {}", slope(6));
        } else {
            eprintln!("sound padded by a busy machine: steps not looked at");
        }
        assert!(ear.until(|all| all.len() > changed && rt.completions() == 1 && ring.is_empty()), "no end");
        let frames = ring.left() as i64;
        assert!((frames - 4 * AUDIO_RATE as i64).abs() <= 48, "{frames} frames of 4 s");
        rt.shutdown();
    }

    /// What a paused file holds ready is of the channels it had: chosen before
    /// it goes on air, the new ones play from its first sample.
    #[test]
    fn channels_chosen_on_a_paused_file_play_from_its_first_sample() {
        if !have_ffmpeg() {
            return;
        }
        let dir = Folder::new("canaux-pause");
        let path = clip(&dir.0, 8, 2).unwrap();
        for from in [None, pick(1, 2)] {
            let rt = sources::start(&video(&path, from), 320, 180, 25, false);
            let ring = rt.audio.clone().unwrap();
            until(10.0, "the ring full", || ring.room() < 4000).unwrap();
            rt.set_pick(pick(5, 6));
            until(10.0, "the sound decoded again", || rt.launches() == 3).unwrap();
            // Its first sound comes a few tenths of a second later.
            sleep(Duration::from_secs(2));
            rt.control(sources::Transport::Play);
            let mut ear = Listener::new(&rt);
            ear.listen(0.5);
            assert_eq!(ear.last(5), [vec![5], vec![6]], "from {from:?}");
            rt.shutdown();
        }
    }

    /// A channel the file does not have is silence, not a decoder that fails.
    #[test]
    fn a_stereo_or_mono_file_asked_for_channel_5_plays_on() {
        if !have_ffmpeg() {
            return;
        }
        let dir = Folder::new("canaux-absents");
        for channels in [1, 2] {
            let path = clip(&dir.0, channels, 3).unwrap();
            let rt = play(&path, pick(5, channels as u8));
            let mut ear = Listener::new(&rt);
            assert!(ear.until(|all| all.iter().any(|v| *v != 0.0)), "no sound of {channels}");
            ear.listen(0.6);
            assert_eq!(ear.last(5), [vec![], vec![channels]]);
            assert!(ear.all.iter().step_by(2).all(|v| *v == 0.0), "the left is not silent");
            assert!(rt.seq() > 5 && rt.status().is_none());
            assert_eq!(rt.channels(), Some(channels));
            rt.shutdown();
        }
    }

    /// The same file twice plays two different pairs at once.
    #[test]
    fn one_file_in_two_inputs_plays_two_pairs() {
        if !have_ffmpeg() {
            return;
        }
        let dir = Folder::new("canaux-deux");
        let path = clip(&dir.0, 8, 3).unwrap();
        let rts = [play(&path, pick(1, 2)), play(&path, pick(8, 7))];
        for (rt, want) in rts.iter().zip([[vec![1], vec![2]], [vec![8], vec![7]]]) {
            let mut ear = Listener::new(rt);
            assert!(ear.until(|all| all.iter().any(|v| *v != 0.0)), "no sound");
            ear.listen(0.6);
            assert_eq!(ear.last(5), want);
        }
        rts.iter().for_each(|rt| rt.shutdown());
    }

    /// A live source, as a stream played by stream time and as one that is
    /// not: choosing channels opens it again, once, its sound faded out and
    /// back in; changing them opens nothing.
    #[test]
    fn a_stream_is_opened_again_only_for_the_first_choice() {
        if !have_ffmpeg() {
            return;
        }
        for rt in [InputRt::for_network(25, 0), InputRt::new(true, true)] {
            let source = format!("testsrc2=s=320x180:r=25[out0];{}[out1]", tones(8));
            let args = ["-re", "-f", "lavfi", "-i", &source].map(String::from).to_vec();
            let worker = rt.clone();
            rt.set_pick(pick(5, 6));
            std::thread::spawn(move || run_capture(&worker, args, 320, 180, 25, None));
            let mut ear = Listener::new(&rt);
            assert!(ear.until(|all| all.iter().rev().take(96_000).filter(|v| **v != 0.0).count() > 80_000));
            assert_eq!(ear.last(5), [vec![5], vec![6]]);
            assert_eq!((rt.launches(), rt.channels()), (1, Some(8)));
            // Another choice: the same ffmpeg goes on.
            let changed = ear.all.len();
            rt.set_pick(pick(3, 3));
            ear.listen(2.5);
            assert_eq!((ear.last(5), rt.launches()), ([vec![3], vec![3]], 1));
            let step = steepest(&ear.all[changed - 4 * BLOCK..]);
            assert!(step < slope(6) * 1.2, "a step of {step} for {}", slope(6));
            // None any more: opened again, and silence comes gently.
            let cut = ear.all.len();
            rt.set_pick(None);
            assert!(ear.until(|_| rt.launches() == 2), "not opened again");
            let gone = &ear.all[cut..];
            let quiet = gone.windows(2 * FADE).position(|w| w.iter().all(|v| *v == 0.0)).expect("silence");
            let step = steepest(&gone[..quiet + 2 * FADE]);
            assert!(step < slope(3) * 1.5, "cut off with a step of {step} for {}", slope(3));
            ear.listen(4.0);
            let mix = ear.last(5);
            assert!(mix[0].len() > 2, "ffmpeg's own mix of all channels: {mix:?}");
            assert_eq!(rt.launches(), 2);
            rt.shutdown();
        }
    }

    /// A sound device goes the same way.
    #[test]
    fn a_sound_device_is_opened_again_only_for_the_first_choice() {
        if !have_ffmpeg() {
            return;
        }
        let rt = InputRt::new(true, true);
        let worker = rt.clone();
        std::thread::spawn(move || {
            let ring = worker.audio.clone().unwrap();
            let args = || vec!["-re".into(), "-f".into(), "lavfi".into(), "-i".into(), tones(8)];
            run_audio_capture(&worker, &ring, args, |why| why);
        });
        let mut ear = Listener::new(&rt);
        assert!(ear.until(|all| all.iter().any(|v| *v != 0.0)), "no sound");
        rt.set_pick(pick(5, 6));
        assert!(ear.until(|_| rt.launches() == 2), "not opened again");
        ear.listen(2.0);
        assert_eq!(ear.last(5), [vec![5], vec![6]]);
        rt.set_pick(pick(8, 1));
        ear.listen(2.0);
        assert_eq!((ear.last(5), rt.launches()), ([vec![8], vec![1]], 2));
        assert_eq!((rt.channels(), rt.status()), (Some(8), None), "never said to be lost");
        rt.shutdown();
    }
}
