//! Moments of the instant replay as files: each angle's part of its recording,
//! from the first picture of the moment to its last, with its sound.
//!
//! The part is encoded again: a copy can only begin on a keyframe, up to two
//! seconds away from the mark.

use crate::decode::{Output, run_until};
use crate::engine::Engine;
use crate::playback::first_picture_s;
use crate::replay::Cut;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Which moments to export.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Which {
    Selected,
    Last,
    All,
}

/// How long the last pictures of a moment just marked may take to reach the file.
const PATIENCE: Duration = Duration::from_secs(5);

/// The exports asked for and not over yet.
#[derive(Default)]
pub(crate) struct Exports {
    jobs: Mutex<Vec<JoinHandle<()>>>,
    /// Held while encoding: one at a time, so a show on air never pays for
    /// several encodes.
    turn: Mutex<()>,
    stop: AtomicBool,
}

impl Exports {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// A note as part of a file name: what a system refuses in one is replaced.
fn as_file_name(note: &str) -> String {
    let refused = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    let name: String = note.chars().map(|c| if refused(c) { '-' } else { c }).take(40).collect();
    name.trim_matches([' ', '.']).to_string()
}

/// The file of one angle. It carries its recording's name, which holds the
/// session's time, so moments of two sessions never share one.
fn target(folder: &Path, cut: &Cut, number: usize, note: &str) -> PathBuf {
    let recording = Path::new(&cut.file).file_stem().map(|s| s.to_string_lossy().into_owned());
    let note = as_file_name(note);
    let dash = if note.is_empty() { "" } else { "-" };
    folder.join(format!("{}-{number:03}{dash}{note}.mp4", recording.unwrap_or_default()))
}

/// Writes one angle and returns how many pictures it holds.
fn encode(cut: &Cut, to: &Path, exports: &Exports) -> Result<u64, String> {
    let start = first_picture_s(&cut.file).map_err(|e| e.to_string())?;
    let start = start.ok_or(t!("replay.export_no_picture"))? + cut.first as f64 / cut.fps;
    let (half, length) = (0.5 / cut.fps, cut.count as f64 / cut.fps);
    // Decoding begins well before, past a keyframe, as for playing.
    let rough = (cut.first as f64 / cut.fps - 3.0).max(0.0);
    let mut cmd = crate::ffmpeg::command();
    cmd.args(["-y", "-v", "error", "-copyts", "-noaccurate_seek", "-ss", &format!("{rough:.6}")])
        .args(["-i", &cut.file, "-map", "0:v:0", "-map", "0:a:0?"])
        .args([
            "-vf",
            &format!("trim=start={:.6}:end={:.6},setpts=PTS-STARTPTS", start - half, start + length - half),
        ])
        .args(["-af", &format!("atrim=start={start:.6}:end={:.6},asetpts=PTS-STARTPTS", start + length)])
        .args(["-fps_mode", "passthrough", "-c:v", "libx264", "-preset", "veryfast", "-crf", "17"])
        .args(["-pix_fmt", "yuv420p", "-threads", "2", "-c:a", "aac", "-b:a", "192k"])
        .args(["-movflags", "+faststart", "-progress", "pipe:1", "-f", "mp4"])
        .arg(to);
    let limit = Duration::from_secs(60) + Duration::from_secs_f64(length * 4.0);
    let (status, said) =
        run_until(cmd, Output::Stdout, limit, || exports.stopped()).ok_or(t!("replay.export_no_answer"))?;
    if !status.success() {
        return Err(t!("replay.export_no_answer").into());
    }
    let frames = said.lines().rev().find_map(|l| l.strip_prefix("frame="));
    Ok(frames.and_then(|n| n.trim().parse().ok()).unwrap_or(0))
}

/// Exports one angle, waiting for the pictures of a moment that has just
/// ended. The file takes its name once it is whole.
fn export(cut: &Cut, to: &Path, exports: &Exports) -> Result<(), String> {
    let part = to.with_extension("mp4.part");
    let deadline = Instant::now() + PATIENCE;
    let done = loop {
        let held = encode(cut, &part, exports);
        let whole = held.as_ref().is_ok_and(|n| *n >= cut.count);
        if whole || exports.stopped() || Instant::now() >= deadline {
            break held;
        }
        thread::sleep(Duration::from_millis(300));
    };
    // The last few pictures may never have been recorded, as when recording
    // stopped on the mark.
    let enough = done.and_then(|held| {
        let most = (cut.count / 2).min((cut.fps / 2.0) as u64);
        match held {
            0 => Err(t!("replay.export_no_picture").to_string()),
            n if n + most < cut.count => Err(t!("replay.export_short").to_string()),
            _ => Ok(()),
        }
    });
    let kept = enough.and_then(|()| std::fs::rename(&part, to).map_err(|e| e.to_string()));
    if kept.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    kept
}

impl Engine {
    /// Writes moments to `folder`, a file per angle, on a thread of its own.
    /// It sends the files written once all are; the window says what failed.
    pub fn replay_export(
        self: &Arc<Self>,
        which: Which,
        folder: PathBuf,
    ) -> Result<mpsc::Receiver<Vec<PathBuf>>, String> {
        let jobs: Vec<(Cut, PathBuf)> = {
            let r = self.replay.lock().unwrap();
            let last = r.events.len().checked_sub(1);
            let list: Vec<usize> = match which {
                Which::Selected => r.selected.into_iter().collect(),
                Which::Last => last.into_iter().collect(),
                Which::All => (0..r.events.len()).collect(),
            };
            let of = |n: usize| {
                let note = r.events.get(n).map_or(String::new(), |e| e.text.clone());
                r.cuts_of(n).into_iter().map(move |cut| (cut, n + 1, note.clone()))
            };
            let cuts = list.into_iter().flat_map(of);
            cuts.map(|(cut, number, note)| (target(&folder, &cut, number, &note), cut))
                .map(|(to, cut)| (cut, to))
                .collect()
        };
        if jobs.is_empty() {
            return Err(t!("replay.no_event").into());
        }
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let engine = self.clone();
        let (tx, rx) = mpsc::channel();
        let job = thread::spawn(move || {
            let exports = &engine.exports;
            let _turn = exports.turn.lock().unwrap();
            let mut written = Vec::new();
            for (cut, to) in jobs {
                if exports.stopped() {
                    break;
                }
                match export(&cut, &to, exports) {
                    Ok(()) => written.push(to),
                    Err(reason) => {
                        *engine.output_error.lock().unwrap() =
                            Some(t!("replay.export_failed", reason = reason));
                        engine.ping();
                    }
                }
            }
            let _ = tx.send(written);
        });
        let mut running = self.exports.jobs.lock().unwrap();
        running.retain(|job| !job.is_finished());
        running.push(job);
        Ok(rx)
    }

    /// Gives the exports under way `patience` to finish, then ends them; what
    /// is not whole is removed.
    pub(crate) fn end_exports(&self, patience: Duration) {
        let jobs = std::mem::take(&mut *self.exports.jobs.lock().unwrap());
        let asked = Instant::now();
        while asked.elapsed() < patience && !jobs.iter().all(JoinHandle::is_finished) {
            thread::sleep(Duration::from_millis(20));
        }
        self.exports.stop.store(true, Ordering::Relaxed);
        for job in jobs {
            let _ = job.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::Project;
    use crate::replay::Event;
    use std::process::Stdio;

    const FPS: u64 = 30;

    #[test]
    fn a_note_makes_a_safe_file_name() {
        let cut = Cut { file: "C:/x/ralenti-1-cam2.ts".into(), first: 0, count: 1, fps: 30.0 };
        let name = |note: &str| target(Path::new("d"), &cut, 7, note).file_name().unwrap().to_os_string();
        assert_eq!(name("But n°3"), "ralenti-1-cam2-007-But n°3.mp4");
        assert_eq!(name("../a:b?"), "ralenti-1-cam2-007--a-b-.mp4");
        assert_eq!(name(" "), "ralenti-1-cam2-007.mp4");
    }

    /// The level of picture `n` of the test recording, told apart for 50 pictures.
    pub(crate) fn level(n: u64) -> u8 {
        (20 + 4 * (n % 50)) as u8
    }

    /// Six seconds as a replay camera records them: a keyframe every two
    /// seconds, each picture of its own grey, and a tone.
    pub(crate) fn record(path: &Path) -> bool {
        let made = crate::ffmpeg::command()
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", "sine=r=48000:d=6"])
            .args(["-f", "lavfi", "-i", "nullsrc=s=64x36:r=30:d=6,geq=lum='20+4*mod(N,50)':cb=128:cr=128"])
            .args(["-c:v", "libx264", "-tune", "zerolatency", "-g", "60", "-crf", "5"])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-f", "mpegts"])
            .arg(path)
            .stdin(Stdio::null())
            .status();
        made.is_ok_and(|s| s.success())
    }

    /// The grey of each picture of a file.
    pub(crate) fn greys(path: &Path) -> Vec<u8> {
        let out = crate::ffmpeg::command()
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-an", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", "pipe:1"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        out.stdout.as_chunks::<{ 64 * 36 * 3 / 2 }>().0.iter().map(|f| f[18 * 64 + 32]).collect()
    }

    /// Seconds of sound in a file.
    fn sound_s(path: &Path) -> f64 {
        let out = crate::ffmpeg::command()
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-vn", "-ac", "1", "-ar", "48000", "-f", "s16le", "pipe:1"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        out.stdout.len() as f64 / 2.0 / 48_000.0
    }

    /// Between two keyframes, the file still begins on the picture marked and
    /// lasts as long as the moment, for each angle.
    #[test]
    fn an_exported_moment_starts_on_its_first_picture_and_lasts_as_long() {
        let dir = std::env::temp_dir().join(format!("livecraft-replay-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let angles = [dir.join("cam1.ts"), dir.join("cam2.ts")];
        if !angles.iter().all(|a| record(a)) {
            eprintln!("ignoré : pas de ffmpeg");
            return;
        }
        let engine = Engine::start(Project::blank());
        let half = 0.5 / FPS as f64;
        let (first, last) = (37, 97);
        engine.replay.lock().unwrap().events.push(Event {
            start_s: first as f64 / FPS as f64 + half,
            end_s: last as f64 / FPS as f64 + half,
            text: "But".into(),
            files: angles.iter().map(|a| a.to_string_lossy().into_owned()).collect(),
            ..Event::default()
        });
        let out = dir.join("sortie");
        assert!(engine.replay_export(Which::Selected, out.clone()).is_err(), "nothing is selected");
        let files = engine.replay_export(Which::All, out.clone()).unwrap().recv().unwrap();
        assert_eq!(engine.output_error.lock().unwrap().clone(), None);
        assert_eq!(files, [out.join("cam1-001-But.mp4"), out.join("cam2-001-But.mp4")]);
        for file in &files {
            let seen = greys(file);
            assert_eq!(seen.len() as u64, last - first + 1);
            for (n, grey) in (first..=last).zip(&seen) {
                assert!(grey.abs_diff(level(n)) <= 1, "picture {n}: {grey}, not {}", level(n));
            }
            let marked = (last - first + 1) as f64 / FPS as f64;
            // AAC fills its last block of 1024 samples.
            assert!((sound_s(file) - marked).abs() < 0.05, "{} s of sound", sound_s(file));
        }
        let held = |dir: &Path| std::fs::read_dir(dir).unwrap().count();
        assert_eq!(held(&out), 2, "no partial file stays");

        // Past the end of the recordings there is nothing to keep.
        {
            let mut r = engine.replay.lock().unwrap();
            let files = r.events[0].files.clone();
            r.events.push(Event { start_s: 20.0, end_s: 20.2, files, ..Event::default() });
        }
        let empty = dir.join("vide");
        assert!(engine.replay_export(Which::Last, empty.clone()).unwrap().recv().unwrap().is_empty());
        assert!(engine.output_error.lock().unwrap().take().is_some(), "the operator is told");
        assert_eq!(held(&empty), 0);

        // Closing lets the export under way finish.
        engine.replay.lock().unwrap().selected = Some(0);
        let closing = dir.join("fermeture");
        engine.replay_export(Which::Selected, closing.clone()).unwrap();
        engine.shutdown();
        let names = ["cam1-001-But.mp4", "cam2-001-But.mp4"];
        assert!(names.iter().all(|n| closing.join(n).exists()));
        assert_eq!(held(&closing), 2);

        // Once told to stop, nothing half written stays.
        let stopped = dir.join("stop");
        let sent = engine.replay_export(Which::Selected, stopped.clone()).unwrap();
        assert!(sent.recv().unwrap().is_empty());
        assert_eq!(held(&stopped), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
