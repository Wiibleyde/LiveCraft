use super::*;

/// Reads ffmpeg's log on the side: keeps the file length, its chapters and
/// the last line, and shows every line to `note` as it arrives. The reader's
/// handle tells when ffmpeg's last line has been seen: the log closes after
/// the pictures do, so a decision made from a noted line waits for it with
/// `join_within`.
pub(crate) fn watch_log(
    rt: &Arc<InputRt>,
    child: &mut Child,
    note: impl Fn(&str) + Send + 'static,
) -> (Arc<Mutex<String>>, Option<thread::JoinHandle<()>>) {
    let last = Arc::new(Mutex::new(String::new()));
    let mut reader = None;
    // A new process may open another source: its log says again.
    rt.matrix.store(MATRIX_UNKNOWN, Ordering::Relaxed);
    rt.source_size.store(0, Ordering::Relaxed);
    if let Some(err) = child.stderr.take() {
        let (rt, sink) = (rt.clone(), last.clone());
        reader = Some(thread::spawn(move || {
            // The output is described too, with chapters shifted by any seek.
            let mut in_output = false;
            let mut sound = SoundLog::default();
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Some(ms) = parse_duration(&line) {
                    rt.dur_ms.store(ms, Ordering::Relaxed);
                }
                note(&line);
                if let Some(n) = sound.line(&line) {
                    rt.set_channels(n);
                }
                in_output |= line.starts_with("Output #");
                // The first picture stream opened tells what the pipe's NV12 is in.
                if !in_output
                    && rt.matrix.load(Ordering::Relaxed) == MATRIX_UNKNOWN
                    && let Some(m) = Matrix::from_stream_line(&line)
                {
                    rt.set_matrix(m);
                    if let Some((sw, sh)) = crate::nv12::stream_size(&line) {
                        rt.source_size.store(((sw as u64) << 32) | sh as u64, Ordering::Relaxed);
                    }
                }
                if let (false, Some((n, ms))) = (in_output, parse_chapter(&line)) {
                    let mut chapters = lock(&rt.chapters);
                    if n == 0 {
                        chapters.clear();
                    }
                    if n == chapters.len() {
                        chapters.push(ms);
                    }
                }
                *lock(&sink) = line;
            }
        }));
    }
    (last, reader)
}

/// Reads the log of a file's sound decoder on the side, for the channels the
/// sound has only: the picture's decoder says the rest. A file with no sound
/// has none.
pub(crate) fn watch_channels(rt: &Arc<InputRt>, child: &mut Child) {
    let Some(err) = child.stderr.take() else { return };
    let rt = rt.clone();
    thread::spawn(move || {
        let mut sound = SoundLog::default();
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            if let Some(n) = sound.line(&line) {
                rt.set_channels(n);
            } else if line.contains("does not contain any stream") {
                rt.set_channels(0);
            }
        }
    });
}

/// ffmpeg's answer when the sound output was given a map that matched nothing:
/// the stream has no sound. The output is empty, and an empty output is fatal.
pub(crate) fn lacks_audio_stream(line: &str) -> bool {
    line.contains("[out#1/") && line.contains("does not contain any stream")
}

/// `Chapter #0:2: start 3.800000, end 6.000000` gives (2, 3800).
pub(crate) fn parse_chapter(line: &str) -> Option<(usize, u64)> {
    let rest = line.trim_start().strip_prefix("Chapter #")?;
    let (_, rest) = rest.split_once(':')?;
    let (n, rest) = rest.split_once(':')?;
    let start = rest.trim_start().strip_prefix("start ")?.split(',').next()?;
    Some((n.parse().ok()?, (start.trim().parse::<f64>().ok()? * 1000.0).round() as u64))
}

pub(crate) fn parse_duration(line: &str) -> Option<u64> {
    let rest = line.trim_start().strip_prefix("Duration: ")?;
    let stamp = rest.split(',').next()?;
    let mut p = stamp.split(':');
    let h: f64 = p.next()?.parse().ok()?;
    let m: f64 = p.next()?.parse().ok()?;
    let s: f64 = p.next()?.parse().ok()?;
    Some(((h * 3600.0 + m * 60.0 + s) * 1000.0) as u64)
}

/// An ffmpeg log line without a passphrase or an address's user and password
/// in it: ffmpeg names the address it failed on, secrets included.
pub(super) fn plain_line(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("passphrase=") {
        out.push_str(&rest[..i]);
        out.push_str("passphrase=***");
        let tail = &rest[i..];
        rest = tail.find(['&', ' ', '\'', '"']).map_or("", |j| &tail[j..]);
    }
    out.push_str(rest);
    let mut plain = String::new();
    let mut rest = out.as_str();
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        plain.push_str(head);
        let host_end = tail.find(['/', '?', ' ', '\'', '"']).unwrap_or(tail.len());
        match tail[..host_end].rfind('@') {
            Some(at) => {
                plain.push_str("***");
                rest = &tail[at..];
            }
            None => rest = tail,
        }
    }
    plain.push_str(rest);
    plain
}
