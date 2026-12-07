use super::*;

/// Sound from a device through ffmpeg, started again when it is lost. The
/// arguments are asked for at each start, as the device may have moved.
pub(super) fn run_audio_capture(
    rt: &Arc<InputRt>,
    input: impl Fn() -> Vec<String>,
    lost: impl Fn(String) -> String,
) {
    while !rt.stopped() {
        let spawned = crate::ffmpeg::command()
            .args(input())
            .args(audio_out_args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(_) => {
                rt.set_status(ffmpeg_missing());
                return;
            }
        };
        let log = watch_log(rt, &mut child);
        let out = child.stdout.take().unwrap();
        rt.adopt(child);
        pump_audio(rt, out, None);
        rt.kill_children();
        if rt.stopped() {
            return;
        }
        rt.set_status(lost(log.lock().unwrap().to_string()));
        thread::sleep(Duration::from_secs(2));
    }
}

pub(crate) fn audio_out_args() -> [&'static str; 8] {
    ["-vn", "-f", "s16le", "-ar", "48000", "-ac", "2", "pipe:1"]
}

/// Moves samples from a pipe to the ring. Waits when the ring is full, so a
/// paused file holds ffmpeg back instead of losing sound.
pub(crate) fn pump_audio(rt: &InputRt, mut out: impl Read, session_stop: Option<&AtomicBool>) {
    let ring = rt.audio.as_ref().unwrap();
    let mut bytes = [0u8; 3840];
    let mut samples = Vec::with_capacity(1920);
    let done = || rt.stopped() || session_stop.is_some_and(|s| s.load(Ordering::Relaxed));
    let mut filled = 0;
    while !done() {
        match out.read(&mut bytes[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
        let whole = filled & !1;
        samples.clear();
        samples.extend(
            bytes[..whole]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
        );
        bytes.copy_within(whole..filled, 0);
        filled -= whole;
        while ring.room() < samples.len() {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        ring.push(&samples);
        if let Some(p) = &rt.playout {
            Playout::locked(p, |p| p.sound(playout::clock(), ring.pushed()));
        }
    }
}
