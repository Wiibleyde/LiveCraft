use super::*;

/// Sound from a device through ffmpeg, started again when it is lost. The
/// arguments are asked for at each start, as the device may have moved.
pub(super) fn run_audio_capture(
    rt: &Arc<InputRt>,
    ring: &Ring,
    input: impl Fn() -> Vec<String>,
    lost: impl Fn(String) -> String,
) {
    while !rt.stopped() {
        let mut cmd = crate::ffmpeg::command();
        cmd.args(input()).args(audio_out_args());
        let Some(mut session) = Session::start(rt, cmd, Log::Read) else { return };
        pump_audio(rt, ring, &mut session.out, None);
        rt.kill_children();
        if rt.stopped() {
            return;
        }
        rt.set_status(lost(session.last_line()));
        if !rt.rest(Duration::from_secs(2)) {
            return;
        }
    }
}

/// ffmpeg's options for sound alone, piped as the rings take it.
pub(crate) fn audio_out_args() -> Vec<String> {
    let mut args = vec!["-vn".to_string()];
    args.extend(crate::pcm::s16_args());
    args.push("pipe:1".into());
    args
}

/// Moves samples from a pipe to the ring. Waits when the ring is full, so a
/// paused file holds ffmpeg back instead of losing sound.
pub(crate) fn pump_audio(rt: &InputRt, ring: &Ring, mut out: impl Read, session_stop: Option<&AtomicBool>) {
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
        crate::pcm::read_s16le(&bytes[..whole], &mut samples);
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
