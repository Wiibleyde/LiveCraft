use super::*;

/// A steady 1 kHz tone at -20 dB, for checking levels.
pub(super) fn run_tone(rt: &InputRt, ring: &Ring) {
    let step = 1000.0 * std::f32::consts::TAU / AUDIO_RATE as f32;
    let mut phase = 0f32;
    let mut block = [0f32; 1920];
    while !rt.stopped() {
        if ring.room() < block.len() {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        for pair in block.as_chunks_mut::<2>().0 {
            let v = phase.sin() * 0.1;
            pair[0] = v;
            pair[1] = v;
            phase = (phase + step) % std::f32::consts::TAU;
        }
        ring.push(&block);
    }
}

/// Everything the computer plays: from the default output's monitor where
/// the system offers one, else from the default output device.
pub(super) fn run_system_audio(rt: &Arc<InputRt>, ring: &Arc<Ring>) {
    if let Some(args) = crate::platform::system_audio_input() {
        return run_audio_capture(
            rt,
            ring,
            || args.clone(),
            |why| t!("sources.system_audio_lost", reason = why),
        );
    }
    let opened = cpal::default_host().default_output_device().and_then(|device| {
        let config: cpal::StreamConfig = device.default_output_config().ok()?.into();
        let channels = config.channels.max(1) as usize;
        let step = config.sample_rate as f64 / AUDIO_RATE as f64;
        let (rt, ring) = (rt.clone(), ring.clone());
        rt.set_channels(channels);
        let mut phase = 0f64;
        let mut picker = Picker::default();
        let mut picked = Vec::new();
        let stream = device
            .build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    let frames = data.len() / channels;
                    let mut out = Vec::with_capacity(frames * 2);
                    picked.clear();
                    picker.read(rt.pick(), channels, frames, |n, c| data[n * channels + c], &mut picked);
                    while (phase as usize) < frames {
                        let i = phase as usize * 2;
                        out.extend_from_slice(&picked[i..i + 2]);
                        phase += step;
                    }
                    phase -= frames as f64;
                    ring.push(&out);
                },
                |_| {},
                None,
            )
            .ok()?;
        stream.play().ok()?;
        Some(stream)
    });
    if opened.is_none() {
        rt.set_status(t!("sources.system_audio_unavailable"));
    }
    while !rt.stopped() {
        thread::sleep(Duration::from_millis(100));
    }
}

pub(super) fn run_motion(rt: &InputRt, w: usize, h: usize, fps: u32) {
    let mut base = Frame::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            base.data[i] = (14.0 + 26.0 * u) as u8;
            base.data[i + 1] = (42.0 + 34.0 * (1.0 - v)) as u8;
            base.data[i + 2] = (42.0 + 30.0 * v) as u8;
            base.data[i + 3] = 255;
        }
    }
    let t0 = Instant::now();
    let period = Duration::from_secs_f32(2.0 / fps as f32);
    let mut buf = Some(base.clone());
    while !rt.stopped() {
        let mut f = buf.take().unwrap_or_else(|| base.clone());
        f.copy_from(&base);
        let secs = t0.elapsed().as_secs_f32();
        let band_w = w / 10;
        let span = (w + band_w) as f32;
        let bx = (secs * span / 4.0) % span - band_w as f32;
        // A faint full-height sweep shows the picture is alive.
        let (x0, x1) = (bx.max(0.0) as usize, ((bx + band_w as f32).max(0.0) as usize).min(w));
        for y in 0..h {
            for c in &mut f.data[(y * w + x0) * 4..(y * w + x1) * 4] {
                *c = c.saturating_add(9);
            }
            for x in x0..x1 {
                f.data[(y * w + x) * 4 + 3] = 255;
            }
        }
        let stamp = format!("{:02}:{:02}", (secs / 60.0) as u32, secs as u32 % 60);
        let px = h as f32 * 0.04;
        let tw = text::measure(&stamp, px);
        text::draw(&mut f, &stamp, w as f32 - tw - px, h as f32 - px * 2.0, px, [150, 190, 190], false);
        buf = rt.publish(f);
        thread::sleep(period);
    }
}

pub(super) fn run_clock(rt: &InputRt, w: usize, h: usize) {
    let mut shown = String::new();
    while !rt.stopped() {
        let now = chrono::Local::now().format("%H:%M:%S").to_string();
        if now != shown {
            let mut f = Frame::solid(w, h, [14, 16, 22]);
            let px = h as f32 * 0.26;
            let tw = text::measure(&now, px);
            text::draw(&mut f, &now, (w as f32 - tw) / 2.0, (h as f32 - px) / 2.2, px, [255, 255, 255], true);
            rt.publish(f);
            shown = now;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Orders names as a person would: img2 before img10.
pub(super) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| {
        let mut parts: Vec<(String, u64)> = Vec::new();
        let mut text = String::new();
        let mut digits = String::new();
        for c in s.to_lowercase().chars() {
            if c.is_ascii_digit() {
                digits.push(c);
            } else {
                if !digits.is_empty() {
                    parts.push((std::mem::take(&mut text), digits.parse().unwrap_or(u64::MAX)));
                    digits.clear();
                }
                text.push(c);
            }
        }
        let number = digits.parse().unwrap_or(0);
        parts.push((text, number));
        parts
    };
    split(a).cmp(&split(b))
}

pub(super) fn run_photos(rt: &InputRt, folder: &str, seconds: f32, w: usize, h: usize) {
    let mut files: Vec<_> =
        std::fs::read_dir(folder).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.retain(|p: &std::path::PathBuf| {
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase());
        matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "bmp"))
    });
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    if files.is_empty() {
        rt.set_status(t!("sources.no_photos"));
        return;
    }
    let viewer = Viewer {
        count: files.len(),
        past_end: PastEnd::Wrap,
        every: (seconds > 0.0).then(|| Duration::from_secs_f32(seconds)),
        tick: Duration::from_millis(50),
    };
    viewer.run(rt, 0, |index| match titles::load_image(&files[index].to_string_lossy(), w, h) {
        Ok(f) => {
            rt.publish(f);
        }
        Err(e) => rt.set_status(t!("sources.unreadable_photo", error = e)),
    });
}

/// Where a jump past the last item lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PastEnd {
    /// Round to the start again, as photos go.
    Wrap,
    /// On the last item, as a presentation stays on its last slide when a
    /// clicker is held too long.
    Clamp,
}

impl PastEnd {
    fn place(self, n: u64, count: usize) -> usize {
        let count = count.max(1) as u64;
        match self {
            PastEnd::Wrap => (n % count) as usize,
            PastEnd::Clamp => n.min(count - 1) as usize,
        }
    }
}

/// Photos and slides: one of `count` items shown at a time, moved by
/// `Transport::Select` and, when it says `every`, on to the next by itself.
pub(crate) struct Viewer {
    pub(crate) count: usize,
    pub(crate) past_end: PastEnd,
    pub(crate) every: Option<Duration>,
    /// How often a jump asked for is looked for.
    pub(crate) tick: Duration,
}

impl Viewer {
    /// Shows item `first` (kept inside the list), then each item moved to,
    /// through `show`, until the input stops.
    pub(crate) fn run(&self, rt: &InputRt, first: usize, mut show: impl FnMut(usize)) {
        self.run_each(rt, first, |index, moved| {
            if moved {
                show(index);
            }
        });
    }

    /// `run`, with `each` told at every look whether the item shown moved.
    pub(crate) fn run_each(&self, rt: &InputRt, first: usize, mut each: impl FnMut(usize, bool)) {
        if self.count == 0 {
            return;
        }
        rt.set_items(self.count as u64);
        let mut index = first.min(self.count - 1);
        let mut shown = None;
        let mut since = Instant::now();
        while !rt.stopped() {
            if let Some(n) = rt.take_select() {
                index = self.past_end.place(n, self.count);
                since = Instant::now();
            }
            if self.every.is_some_and(|every| since.elapsed() >= every) {
                index = (index + 1) % self.count;
                since = Instant::now();
            }
            let moved = shown != Some(index);
            if moved {
                shown = Some(index);
                rt.set_item(index as u64);
            }
            each(index, moved);
            thread::sleep(self.tick);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_ticker(
    rt: &InputRt,
    msg: &str,
    color: [u8; 3],
    accent: [u8; 3],
    speed: f32,
    w: usize,
    h: usize,
    fps: u32,
) {
    let band = (h as f32 * 0.075) as usize;
    let px = band as f32 * 0.6;
    let gap = w as f32 * 0.25;
    let strip_w = ((text::measure(msg, px) + gap) as usize).max(w);
    let mut strip = Frame::solid(strip_w, band, accent);
    text::draw(&mut strip, msg, gap / 2.0, band as f32 * 0.14, px, color, true);
    let top = h - band - (h as f32 * 0.04) as usize;
    let per_second = speed.max(0.1) * fps as f32;
    let t0 = Instant::now();
    let period = Duration::from_secs_f32(1.0 / fps as f32);
    let mut buf = None;
    while !rt.stopped() {
        let mut f = buf.take().unwrap_or_else(|| Frame::new(w, h));
        let off = (t0.elapsed().as_secs_f32() * per_second) as usize % strip_w;
        for row in 0..band {
            let src = &strip.data[row * strip_w * 4..(row + 1) * strip_w * 4];
            let dst = &mut f.data[(top + row) * w * 4..(top + row + 1) * w * 4];
            let first = (strip_w - off).min(w);
            dst[..first * 4].copy_from_slice(&src[off * 4..(off + first) * 4]);
            dst[first * 4..].copy_from_slice(&src[..(w - first) * 4]);
        }
        buf = rt.publish(f);
        thread::sleep(period);
    }
}

/// Counts down while `playing`. `pos_ms` holds the elapsed time, `dur_ms` the
/// total, so remote control and triggers read it like a timeline.
pub(super) fn run_countdown(rt: &InputRt, total_ms: u64, color: [u8; 3], w: usize, h: usize) {
    rt.set_duration(total_ms);
    let mut last = Instant::now();
    let mut shown = u64::MAX;
    let mut was_playing = false;
    while !rt.stopped() {
        let now = Instant::now();
        let dt = now.duration_since(last).as_millis() as u64;
        last = now;
        let dur = rt.dur_ms();
        if let Some(seek) = rt.take_seek() {
            rt.set_position(seek.min(dur));
        }
        let mut pos = rt.pos_ms().min(dur);
        let playing = rt.is_playing();
        // Start on a finished countdown runs it again.
        if playing && !was_playing && pos >= dur {
            pos = 0;
        }
        was_playing = playing;
        if playing {
            pos = (pos + dt).min(dur);
            if pos >= dur {
                rt.control(Transport::Pause);
                was_playing = false;
                rt.completed();
            }
        }
        rt.set_position(pos);
        let left = dur.saturating_sub(pos);
        let left_s = left.div_ceil(1000);
        if left_s != shown {
            shown = left_s;
            rt.publish(titles::countdown(left, color, w, h));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn run_designed(rt: &InputRt, objects: &[TitleObject], w: usize, h: usize) {
    rt.publish(titles::designed(objects, w, h));
}

pub(super) fn run_telestrator(rt: &InputRt, w: usize, h: usize) {
    let mut drawn = u64::MAX;
    while !rt.stopped() {
        let gen_now = rt.strokes_gen.load(Ordering::Acquire);
        if gen_now != drawn {
            drawn = gen_now;
            let strokes = lock(&rt.strokes).clone();
            rt.publish(titles::draw_strokes(&strokes, w, h));
        }
        thread::sleep(Duration::from_millis(16));
    }
}
