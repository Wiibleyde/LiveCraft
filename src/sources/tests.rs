use super::*;

/// An input that sends pictures, as the mixer has judged it, and the
/// moment its last one arrived on `clock_ms`.
fn watched_input() -> (Arc<InputRt>, u64) {
    let rt = InputRt::new(false, true);
    rt.watch_signal(true);
    rt.publish(Frame::solid(2, 2, [9, 9, 9]));
    let at = rt.last_pic_ms.load(Ordering::Relaxed);
    (rt, at)
}

#[test]
fn a_live_input_has_no_signal_after_two_quiet_seconds_and_recovers() {
    let (rt, at) = watched_input();
    assert_eq!(rt.no_signal_secs_at(at), None);
    assert_eq!(rt.no_signal_secs_at(at + NO_SIGNAL_AFTER_MS - 1), None, "not yet");
    assert_eq!(rt.no_signal_secs_at(at + NO_SIGNAL_AFTER_MS), Some(2));
    assert_eq!(rt.no_signal_secs_at(at + 12_700), Some(12), "counts whole seconds");
    assert!(rt.latest().is_some(), "the last picture stays");
    // The next picture clears it, however long the silence was.
    rt.age_picture(90_000);
    assert!(rt.no_signal_secs().is_some());
    rt.publish(Frame::solid(2, 2, [1, 1, 1]));
    assert_eq!(rt.no_signal_secs(), None);
}

#[test]
fn a_picture_flushed_as_a_dead_stream_closes_does_not_bring_the_signal_back() {
    let (rt, at) = watched_input();
    // 25 fps for 2 s, then the sender dies; ffmpeg times out 5 s later
    // and flushes the last picture once more as it closes.
    let start = at - 10_000;
    let mut tail = QuietTail::new();
    for i in 0..50 {
        tail.picture(start + i * 40);
    }
    let last_real = start + 49 * 40;
    tail.picture(last_real + 5_000);
    rt.publish(Frame::solid(2, 2, [9, 9, 9]));
    assert_eq!(tail.stopped_at(25), Some(last_real));
    rt.picture_lost_at(last_real);
    assert_eq!(rt.no_signal_secs_at(last_real + 6_000), Some(6), "still no signal");
}

#[test]
fn a_stream_that_came_back_after_a_hiccup_keeps_its_signal() {
    let mut tail = QuietTail::new();
    for i in 0..25 {
        tail.picture(1_000 + i * 40);
    }
    // A 3 s hiccup, then two more seconds of pictures before it ends.
    for i in 0..50 {
        tail.picture(5_000 + i * 40);
    }
    assert_eq!(tail.stopped_at(25), None);
    // A session that never went quiet has nothing to take back either.
    let mut steady = QuietTail::new();
    (0..100).for_each(|i| steady.picture(i * 40));
    assert_eq!(steady.stopped_at(25), None);
}

#[test]
fn a_picture_shown_from_elsewhere_counts_as_a_new_one() {
    let (rt, at) = watched_input();
    rt.age_picture(5_000);
    assert!(rt.no_signal_secs_at(at).is_some());
    rt.show(Some(Arc::new(Frame::solid(2, 2, [3, 3, 3]))));
    assert_eq!(rt.no_signal_secs(), None);
}

#[test]
fn an_input_nobody_expects_pictures_from_never_has_no_signal() {
    // A still image, a title, a paused or finished clip: the mixer does not watch them.
    let rt = InputRt::new(false, false);
    rt.publish(Frame::solid(2, 2, [9, 9, 9]));
    rt.age_picture(600_000);
    rt.watch_signal(false);
    assert_eq!(rt.no_signal_secs_at(clock_ms() + 600_000), None);
}

#[test]
fn a_clip_resumed_after_a_long_pause_is_not_late() {
    let (rt, at) = watched_input();
    rt.watch_signal_at(false, at + 1_000); // paused
    assert_eq!(rt.no_signal_secs_at(at + 60_000), None);
    rt.watch_signal_at(true, at + 60_000); // played again
    assert_eq!(rt.no_signal_secs_at(at + 60_500), None, "the wait starts at the resume");
    assert_eq!(rt.no_signal_secs_at(at + 62_000), Some(2));
}

#[test]
fn what_should_be_moving_is_live_feeds_and_files() {
    let net = Kind::Network { url: String::new(), buffer_ms: 0 };
    let cam = Kind::Camera { device: String::new(), ptz_host: String::new(), mode: String::new() };
    for k in [
        &net,
        &cam,
        &Kind::Screen,
        &Kind::Ndi { source: String::new() },
        &Kind::Omt { source: String::new() },
    ] {
        assert!(k.is_live_feed(), "{}", k.label());
    }
    let file = Kind::Video { path: String::new(), looped: false, mark_in: 0, mark_out: 0, rate: 1.0 };
    assert!(file.is_file_video() && !file.is_live_feed());
    for k in [
        Kind::Bars,
        Kind::Image { path: String::new() },
        Kind::Scene,
        Kind::Replay,
        Kind::Browser { url: String::new(), alpha: false },
    ] {
        assert!(!k.is_live_feed() && !k.is_file_video(), "{}", k.label());
    }
}

/// Only an NDI or OMT input's ring measures what of its sound came early.
#[test]
fn only_ndi_and_omt_sound_is_measured_as_coming_in_lumps() {
    let in_lumps = |kind: Kind| {
        let rt = start(&Input::new(1, "Son", kind), 64, 36, 25, false);
        let measured = rt.audio.as_ref().map(|ring| ring.ahead().is_some());
        rt.shutdown();
        measured
    };
    assert_eq!(in_lumps(Kind::Ndi { source: String::new() }), Some(true));
    assert_eq!(in_lumps(Kind::Omt { source: String::new() }), Some(true));
    assert_eq!(in_lumps(Kind::Tone), Some(false));
}

fn secs(s: u64) -> Next {
    Next::After(Duration::from_secs(s))
}

fn have_ffmpeg() -> bool {
    let found =
        crate::ffmpeg::command().arg("-version").stdout(Stdio::null()).status().is_ok_and(|s| s.success());
    if !found {
        eprintln!("ignoré : pas de ffmpeg");
    }
    found
}

/// Has ffprobe's word on `file` in before it is played: a file starting
/// only waits a moment for it, and on a busy PC (the full test run) that
/// moment is too short, which leaves the picture as RGBA.
fn warm_look(file: &str) {
    decode::ask_ahead(vec![file.to_string()]);
    wait_for("ffprobe's word on the file", || decode::look(file).is_some());
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The colour of a source (BT.709 here, as the log of a generated colour
/// says) comes through a live capture as NV12 and is the colour asked for.
#[test]
fn a_live_source_arrives_as_nv12_and_reads_as_its_colour() {
    if !have_ffmpeg() {
        return;
    }
    let rt = InputRt::new(false, true);
    rt.on_card.store(true, Ordering::Relaxed);
    let worker = rt.clone();
    // 1280x720 untagged: HD, so BT.709 by the size. A colour made in 709.
    let args = [
        "-f",
        "lavfi",
        "-i",
        "color=c=0xBF4020:s=1280x720:r=30,format=rgb24,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
    ];
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    thread::spawn(move || run_capture(&worker, args, 640, 360, 30, None));
    wait_for("pictures from the capture", || rt.seq() >= 3);
    let Some(InputPicture::Nv12(n)) = rt.latest_picture() else { panic!("not NV12") };
    assert_eq!((n.w, n.h, n.data.len()), (640, 360, 640 * 360 * 3 / 2));
    assert_eq!(n.matrix, Matrix::Bt709);
    let rgba = rt.rgba_of(&n);
    let mid = (180 * 640 + 320) * 4;
    for (got, want) in rgba.data[mid..mid + 3].iter().zip([0xBF, 0x40, 0x20]) {
        assert!((*got as i32 - want).abs() <= 3, "{:?}", &rgba.data[mid..mid + 3]);
    }
    assert!(Arc::ptr_eq(&rgba, &rt.rgba_of(&n)), "converted once however many ask");
    rt.shutdown();
}

/// How much a picture's lines disagree with their neighbours: what combing adds.
fn comb(n: &Nv12) -> f64 {
    let y = &n.data[..n.w * n.h];
    let mut sum = 0u64;
    for r in 1..n.h - 1 {
        for x in 0..n.w {
            let (a, b, c) = (y[(r - 1) * n.w + x] as i32, y[r * n.w + x] as i32, y[(r + 1) * n.w + x] as i32);
            sum += (2 * b - a - c).unsigned_abs() as u64;
        }
    }
    sum as f64 / ((n.h - 2) * n.w) as f64
}

/// The combing of a picture from a camera that gives interlaced pictures with no flag
/// (as DirectShow does), through the real capture loop.
fn camera_comb(setting: Deinterlace) -> f64 {
    let rt = InputRt::new(false, true);
    rt.on_card.store(true, Ordering::Relaxed);
    rt.set_deinterlace(setting);
    let worker = rt.clone();
    let source = "testsrc2=s=640x360:r=50,tinterlace=mode=interleave_top,setfield=mode=prog";
    let args = ["-f", "lavfi", "-i", source].iter().map(|s| s.to_string()).collect();
    thread::spawn(move || run_capture_as(&worker, args, 640, 360, 25, None, Some(Origin::Capture)));
    wait_for("pictures from the camera", || rt.seq() >= 30);
    let Some(InputPicture::Nv12(n)) = rt.latest_picture() else { panic!("not NV12") };
    let c = comb(&n);
    rt.shutdown();
    c
}

/// An interlaced camera shows combs unless deinterlaced, and the setting is read when its
/// source starts.
#[test]
fn a_camera_input_is_deinterlaced_by_its_setting() {
    if !have_ffmpeg() {
        return;
    }
    let (off, auto, on) =
        (camera_comb(Deinterlace::Off), camera_comb(Deinterlace::Auto), camera_comb(Deinterlace::On));
    eprintln!("comb: off {off:.2}, auto {auto:.2}, on {on:.2}");
    assert!(auto < 0.6 * off, "auto {auto} against off {off}");
    assert!(on < 0.6 * off, "on {on} against off {off}");
}

/// A network input played by stream time deinterlaces first, then lays its pictures on
/// one clock from zero, on either pipe.
#[test]
fn a_stream_played_by_stream_time_deinterlaces_before_its_clock() {
    for pipe in [Pipe::Nv12, Pipe::Rgba] {
        let timed = input_filter(640, 360, 25, pipe, Deinterlace::Auto, Some(Origin::Stream), true);
        let at = |needle: &str| timed.find(needle).unwrap_or_else(|| panic!("{needle} in {timed}"));
        assert!(at("bwdif") < at("fps=25:start_time=0"), "{timed}");
        assert!(at("fps=25:start_time=0") < at("scale"), "{timed}");
        let off = input_filter(640, 360, 25, pipe, Deinterlace::Off, Some(Origin::Stream), true);
        assert!(off.starts_with("fps=25:start_time=0,") && !off.contains("bwdif"), "{off}");
        let plain = input_filter(640, 360, 25, pipe, Deinterlace::Auto, Some(Origin::Stream), false);
        assert!(plain.starts_with("bwdif") && !plain.contains("start_time"), "{plain}");
    }
}

/// What is piped follows what composes: NV12 only on the card, and only
/// for even sizes. A running source is told when that changes.
#[test]
fn nv12_is_piped_only_while_the_card_composes() {
    assert_eq!(Pipe::live(true, 1920, 1080), Pipe::Nv12);
    assert_eq!(Pipe::live(false, 1920, 1080), Pipe::Rgba, "the processor composes RGBA");
    assert_eq!(Pipe::live(true, 1921, 1080), Pipe::Rgba, "no whole chroma blocks");
    let opaque = decode::Look { opaque: true, order: crate::deinterlace::FieldOrder::Unknown, fps: None };
    let alpha = decode::Look { opaque: false, order: crate::deinterlace::FieldOrder::Unknown, fps: None };
    assert_eq!(Pipe::file(true, Some(&opaque), 640, 360), Pipe::Nv12);
    assert_eq!(Pipe::file(false, Some(&opaque), 640, 360), Pipe::Rgba);
    assert_eq!(Pipe::file(true, Some(&alpha), 640, 360), Pipe::Rgba);
    assert_eq!(Pipe::file(true, None, 640, 360), Pipe::Rgba, "unknown is safe");
    let rt = InputRt::new(false, true);
    tell_inputs(false, [rt.clone()]);
    assert!(!rt.on_card.load(Ordering::Relaxed));
    tell_inputs(true, [rt.clone()]);
    assert!(rt.on_card.load(Ordering::Relaxed));
}

/// A screen is RGB (`bgr0` from gdigrab): the scaler makes it YUV in
/// BT.601, which the reader must take it for even at 720 lines and up.
#[test]
fn an_rgb_live_source_keeps_its_colour_as_nv12() {
    if !have_ffmpeg() {
        return;
    }
    for colour in ["0xBF4020", "red", "0x2080E0"] {
        let rt = InputRt::new(false, true);
        rt.on_card.store(true, Ordering::Relaxed);
        let worker = rt.clone();
        let args = ["-f", "lavfi", "-i", &format!("color=c={colour}:s=1280x720:r=30,format=bgr0")];
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        thread::spawn(move || run_capture(&worker, args, 640, 360, 30, None));
        wait_for("pictures from the capture", || rt.seq() >= 3);
        let Some(InputPicture::Nv12(n)) = rt.latest_picture() else { panic!("not NV12") };
        assert_eq!(n.matrix, Matrix::Bt601, "{colour}: RGB comes out of the scaler in BT.601");
        let rgba = rt.rgba_of(&n);
        let mid = (180 * 640 + 320) * 4;
        let want = {
            // What the same colour is as RGBA, from the RGBA chain.
            let rt = InputRt::new(false, true);
            // Not left to the global, which another test's mixer may have set.
            rt.on_card.store(false, Ordering::Relaxed);
            let worker = rt.clone();
            let args = ["-f", "lavfi", "-i", &format!("color=c={colour}:s=1280x720:r=30,format=bgr0")];
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            thread::spawn(move || run_capture(&worker, args, 640, 360, 30, None));
            wait_for("pictures from the RGBA chain", || rt.seq() >= 3);
            assert!(
                matches!(rt.latest_picture(), Some(InputPicture::Rgba(_))),
                "{colour}: the reference is the RGBA chain"
            );
            let f = rt.latest().unwrap();
            rt.shutdown();
            f.data[mid..mid + 3].to_vec()
        };
        for (got, want) in rgba.data[mid..mid + 3].iter().zip(&want) {
            assert!(
                (*got as i32 - *want as i32).abs() <= 4,
                "{colour}: {:?} for {want:?}",
                &rgba.data[mid..mid + 3]
            );
        }
        rt.shutdown();
    }
}

/// A capture started before the mixer said it composes on the card is
/// piped as RGBA, and starts again as NV12 when it does.
#[test]
fn a_capture_started_before_the_card_is_known_switches_to_nv12() {
    if !have_ffmpeg() {
        return;
    }
    let rt = InputRt::new(false, true);
    rt.on_card.store(false, Ordering::Relaxed);
    let worker = rt.clone();
    let args = ["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30"];
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    thread::spawn(move || run_capture(&worker, args, 640, 360, 30, None));
    wait_for("pictures from the capture", || rt.seq() >= 3);
    assert!(matches!(rt.latest_picture(), Some(InputPicture::Rgba(_))), "no card: RGBA");
    let launches = rt.launches.load(Ordering::Relaxed);
    tell_inputs(true, [rt.clone()]);
    wait_for("NV12 after the card is found", || matches!(rt.latest_picture(), Some(InputPicture::Nv12(_))));
    assert_eq!(rt.launches.load(Ordering::Relaxed), launches + 1, "restarted once");
    // And once on NV12 it is left alone.
    let seq = rt.seq();
    wait_for("more pictures", || rt.seq() >= seq + 10);
    assert_eq!(rt.launches.load(Ordering::Relaxed), launches + 1);
    rt.shutdown();
}

/// The card is lost while a capture pipes NV12: it starts again once as
/// RGBA, and the picture is the right colour before, during and after.
#[test]
fn a_capture_on_nv12_goes_back_to_rgba_when_the_card_is_lost() {
    if !have_ffmpeg() {
        return;
    }
    let rt = InputRt::new(false, true);
    rt.on_card.store(true, Ordering::Relaxed);
    let worker = rt.clone();
    let args = ["-f", "lavfi", "-i", "color=c=0xBF4020:s=640x360:r=30,format=bgr0"];
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    thread::spawn(move || run_capture(&worker, args, 640, 360, 30, None));
    wait_for("NV12 pictures", || matches!(rt.latest_picture(), Some(InputPicture::Nv12(_))));
    let launches = rt.launches.load(Ordering::Relaxed);
    let mid = (180 * 640 + 320) * 4;
    let right = |f: &Frame| {
        f.data[mid..mid + 3].iter().zip([0xBF, 0x40, 0x20]).all(|(g, w)| (*g as i32 - w).abs() <= 4)
    };
    assert!(right(&rt.latest().unwrap()), "right on NV12");
    tell_inputs(false, [rt.clone()]);
    // Whatever is shown while it restarts is the right colour too.
    for _ in 0..20 {
        assert!(right(&rt.latest().unwrap()));
        thread::sleep(Duration::from_millis(20));
    }
    wait_for("RGBA after the card is lost", || matches!(rt.latest_picture(), Some(InputPicture::Rgba(_))));
    assert_eq!(rt.launches.load(Ordering::Relaxed), launches + 1, "restarted once");
    assert!(right(&rt.latest().unwrap()), "right on RGBA");
    let seq = rt.seq();
    wait_for("more pictures", || rt.seq() >= seq + 10);
    assert_eq!(rt.launches.load(Ordering::Relaxed), launches + 1, "and left alone after");
    rt.shutdown();
}

/// The same for a file: it carries on as RGBA from where it was.
#[test]
fn a_file_on_nv12_goes_back_to_rgba_when_the_card_is_lost() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("livecraft-lost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("plain.mp4").to_string_lossy().into_owned();
    let made = crate::ffmpeg::command()
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=20"])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    warm_look(&file);
    let rt = InputRt::new(false, true);
    rt.on_card.store(true, Ordering::Relaxed);
    let worker = rt.clone();
    let spec = playback::Spec::file(file, true, 0, 0, 1.0, false);
    thread::spawn(move || playback::run_file(&worker, spec, 640, 360, 25, None));
    wait_for("NV12 pictures", || {
        rt.seq() >= 10 && matches!(rt.latest_picture(), Some(InputPicture::Nv12(_)))
    });
    tell_inputs(false, [rt.clone()]);
    assert!(rt.latest().is_some(), "a picture all along");
    wait_for("RGBA after the card is lost", || matches!(rt.latest_picture(), Some(InputPicture::Rgba(_))));
    let at = rt.pos_ms.load(Ordering::Relaxed);
    assert!(at > 0, "it carried on from where it was, not from the start");
    let seq = rt.seq();
    wait_for("more pictures", || rt.seq() >= seq + 10);
    assert!(rt.pos_ms.load(Ordering::Relaxed) > at, "and plays on");
    rt.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 4:3 picture in a 16:9 output has see-through bars on NV12 as it has
/// on RGBA, in the same place (to the chroma's even offset), live and from
/// a file.
#[test]
fn the_bars_of_a_picture_that_does_not_fill_the_output_are_clear_on_nv12() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("livecraft-bars-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("boxed.mp4").to_string_lossy().into_owned();
    let made = crate::ffmpeg::command()
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=s=480x360:r=25:d=1"])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", &file])
        .output()
        .unwrap();
    assert!(made.status.success());
    warm_look(&file);
    let (w, h) = (640, 360);
    // The columns left clear in the middle row.
    let clear = |f: &Frame| -> Vec<bool> { (0..w).map(|x| f.data[(h / 2 * w + x) * 4 + 3] == 0).collect() };
    let run = |nv12: bool, live: bool| {
        let rt = InputRt::new(false, true);
        rt.on_card.store(nv12, Ordering::Relaxed);
        let worker = rt.clone();
        let name = file.clone();
        if live {
            let args = vec!["-i".to_string(), name];
            thread::spawn(move || run_capture(&worker, args, w, h, 25, None));
        } else {
            let spec = playback::Spec::file(name, true, 0, 0, 1.0, false);
            thread::spawn(move || playback::run_file(&worker, spec, w, h, 25, None));
        }
        wait_for("pictures", || rt.seq() >= 8);
        // Once the log has been read, which comes before a few pictures.
        let picture = rt.latest_picture();
        assert_eq!(matches!(picture, Some(InputPicture::Nv12(_))), nv12);
        let f = rt.latest().unwrap();
        rt.shutdown();
        f
    };
    let reference = clear(&run(false, true));
    assert!(reference[0] && reference[79] && !reference[81] && !reference[w - 81] && reference[w - 1]);
    for live in [true, false] {
        let bars = clear(&run(true, live));
        let off = bars.iter().zip(&reference).filter(|(a, b)| a != b).count();
        assert!(off <= 2, "live {live}: {off} columns differ from the RGBA chain's bars");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file with alpha stays RGBA, and the pipe really is what the choice says.
#[test]
fn a_file_is_piped_as_nv12_only_without_alpha() {
    if !have_ffmpeg() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("livecraft-pipe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = |name: &str, size: &str, codec: &[&str]| {
        let file = dir.join(name).to_string_lossy().into_owned();
        let made = crate::ffmpeg::command()
            .args(["-y", "-f", "lavfi", "-i", &format!("testsrc2=s={size}:r=25:d=1")])
            .args(codec)
            .arg(&file)
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        file
    };
    let plain = make("plain.mp4", "640x360", &["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    let boxed = make("boxed.mp4", "480x360", &["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    let alpha = make(
        "alpha.mov",
        "640x360",
        &["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"],
    );
    for f in [&plain, &boxed, &alpha] {
        warm_look(f);
    }
    let pipe =
        |file: &str| playback::Spec::file(file.to_string(), false, 0, 0, 1.0, false).pipe(true, 640, 360);
    assert_eq!(pipe(&plain), Pipe::Nv12);
    assert_eq!(pipe(&boxed), Pipe::Nv12, "its bars are clear, see `Nv12::fit`");
    assert_eq!(pipe(&alpha), Pipe::Rgba, "it has alpha");
    assert_eq!(pipe(&dir.join("missing.mp4").to_string_lossy()), Pipe::Rgba, "unknown is safe");
    // And the file plays, as NV12, through the real player.
    let rt = InputRt::new(false, true);
    rt.on_card.store(true, Ordering::Relaxed);
    let worker = rt.clone();
    let spec = playback::Spec::file(plain, true, 0, 0, 1.0, false);
    thread::spawn(move || playback::run_file(&worker, spec, 640, 360, 25, None));
    wait_for("pictures from the file", || rt.seq() >= 3);
    assert!(matches!(rt.latest_picture(), Some(InputPicture::Nv12(_))));
    rt.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreachable_stream_costs_one_try_per_round() {
    let mut c = CardState::new(true);
    assert_eq!(c.after(true, false, false), Next::Now, "nothing on the card: software at once");
    assert!(!c.on_card);
    assert_eq!(c.after(false, false, false), secs(4), "nothing in software either: wait");
    assert!(c.on_card, "the card was not to blame");
    // From now on one try per round, waiting longer each time.
    assert_eq!(c.after(true, false, false), secs(8));
    assert!(c.on_card, "no second software try in the same round");
    assert_eq!(c.after(true, false, false), secs(16));
    for _ in 0..5 {
        c.after(true, false, false);
    }
    assert_eq!(c.after(true, false, false), secs(32), "growth stops");
    // The stream shows up on the card: back to the normal rhythm.
    assert_eq!(c.after(true, true, false), secs(2));
    assert_eq!(c.after(true, false, false), Next::Now, "a lost stream is checked in software once");
}

#[test]
fn the_reason_for_a_restart_is_stated_and_secrets_are_left_out() {
    assert!(restart_reason(true, true, "x").contains("no new picture"));
    assert!(restart_reason(false, true, "exited, code 1").contains("exited, code 1"));
    assert!(restart_reason(false, false, "x").contains("before any picture"));
    assert_eq!(
        plain_line("Input from srt://h:9?passphrase=hunter2&latency=120 failed"),
        "Input from srt://h:9?passphrase=***&latency=120 failed"
    );
    assert_eq!(plain_line("srt://h:9?mode=caller&passphrase=abc"), "srt://h:9?mode=caller&passphrase=***");
    assert_eq!(
        plain_line("rtsp://admin:hunter2@10.0.0.5:554/live: 401 Unauthorized"),
        "rtsp://***@10.0.0.5:554/live: 401 Unauthorized"
    );
    assert_eq!(plain_line("http://h/a@b.m3u8 and rtmp://h/app"), "http://h/a@b.m3u8 and rtmp://h/app");
}

#[test]
fn one_quiet_spell_does_not_blame_the_card_for_good() {
    let mut c = CardState::new(true);
    assert_eq!(c.after(true, true, true), Next::Now, "stall: software takes over");
    assert!(!c.on_card);
    // Software got pictures, then the stream was lost: the card is tried again.
    assert_eq!(c.after(false, true, false), secs(2));
    assert!(c.on_card, "a single stall is not held against the card");
    // The card then runs well for a while.
    assert_eq!(c.after(true, true, false), secs(2));
    assert_eq!(c.stalls, 0);
    // Two stalls in a row: the card is blamed for the run.
    c.after(true, true, true);
    c.after(false, true, false);
    assert!(c.on_card);
    c.after(true, true, true);
    assert_eq!(c.after(false, true, false), secs(2));
    assert!(!c.on_card, "stalling twice in a row blames the card");
    assert_eq!(c.after(false, true, false), secs(2));
    assert!(!c.on_card, "and software stays");
}

// Uses `cmd` and `ping`.
#[cfg(windows)]
#[test]
fn a_decoder_that_hangs_or_fails_after_its_pipe_closed_is_bad() {
    let rt = InputRt::new(false, false);
    let spawn = |args: &[&str]| {
        let child =
            std::process::Command::new(args[0]).args(&args[1..]).stdout(Stdio::null()).spawn().unwrap();
        let pid = child.id();
        rt.adopt(child);
        pid
    };
    let failed = spawn(&["cmd", "/c", "exit", "3"]);
    assert!(rt.ended_badly_within(failed, Duration::from_secs(30)), "exit code 3");
    let fine = spawn(&["cmd", "/c", "exit", "0"]);
    assert!(!rt.ended_badly_within(fine, Duration::from_secs(30)), "clean exit");
    let hung = spawn(&["ping", "-n", "60", "127.0.0.1"]);
    assert!(rt.ended_badly_within(hung, Duration::from_millis(300)), "still running: hung");
    rt.shutdown();
}

#[test]
fn reads_file_length_from_log() {
    assert_eq!(parse_duration("  Duration: 00:01:02.50, start: 0.000000, bitrate: 1 kb/s"), Some(62_500));
    assert_eq!(parse_duration("Stream #0:0: Video"), None);
}

#[test]
fn reads_chapter_starts_from_log() {
    assert_eq!(parse_chapter("    Chapter #0:2: start 3.800000, end 6.000000"), Some((2, 3800)));
    assert_eq!(parse_chapter("  Chapters:"), None);
    assert_eq!(parse_chapter("Stream #0:0: Video"), None);
}

#[test]
fn photos_sort_the_way_people_count() {
    let mut v = vec!["img10.png", "img2.png", "img1.png"];
    v.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(v, ["img1.png", "img2.png", "img10.png"]);
}

#[test]
fn time_left_stops_at_the_out_point() {
    let rt = InputRt::new(false, false);
    rt.dur_ms.store(60_000, Ordering::Relaxed);
    rt.pos_ms.store(4_000, Ordering::Relaxed);
    assert_eq!(rt.remaining_ms(), 56_000);
    rt.end_ms.store(10_000, Ordering::Relaxed);
    assert_eq!(rt.remaining_ms(), 6_000);
}

#[test]
fn ring_pads_with_silence_and_drops_oldest() {
    let r = Ring::new(0.0001); // 9 samples
    r.push(&[1.0; 20]);
    let mut out = [5.0; 12];
    r.pull(&mut out);
    assert_eq!(out[0], 1.0);
    assert_eq!(out[11], 0.0);
}

/// Sound put in the place of what waits joins it where it should, with no
/// step, whether it comes before or after that place is played.
#[test]
fn spliced_sound_takes_over_at_its_frame() {
    let ring = Ring::new(1.0);
    ring.push(&[0.5; 2 * 2000]);
    ring.pull(&mut [0.0; 2 * 100]);
    let new: Vec<f32> = (0..1000).flat_map(|n| [-0.5 - n as f32 / 1e4; 2]).collect();
    assert!(!ring.splice(40, &new[..2 * 60]), "all of it is past");
    assert_eq!(ring.queued(), 1900);
    // Frame 50 of the count is new's first: 50 of its frames are past.
    assert!(ring.splice(50, &new));
    assert_eq!((ring.queued(), ring.pushed(), ring.left()), (950, 1050, 100));
    let mut out = vec![0.0; 2 * 950];
    ring.pull(&mut out);
    assert!(out.windows(3).all(|w| (w[2] - w[0]).abs() < 0.01), "a step");
    assert_eq!(out[2 * FADE..], new[2 * (50 + FADE)..], "then the new sound alone");
    // Ahead of its place, what was there plays until then.
    ring.push(&[0.5; 2 * 500]);
    assert!(ring.splice(ring.left() + 300, &new));
    let mut out = vec![0.0; 2 * 1300];
    ring.pull(&mut out);
    assert!(out[..2 * 300].iter().all(|v| *v == 0.5));
    assert_eq!(out[2 * (300 + FADE)..], new[2 * FADE..]);
}

/// Faded out as it is taken, silent until told, then faded back in; nothing of
/// the counts changes.
#[test]
fn a_hushed_ring_fades_out_and_back() {
    let ring = Ring::new(1.0);
    ring.push(&[0.5; 2 * 4000]);
    let mut out = vec![0.0; 2 * 960];
    ring.pull(&mut out);
    assert!(out.iter().all(|v| *v == 0.5), "untouched");
    ring.hush();
    ring.pull(&mut out);
    assert!(ring.hushed() && ring.hushing() && out[2 * FADE..].iter().all(|v| *v == 0.0));
    assert!(out.windows(3).all(|w| (w[2] - w[0]).abs() < 0.01));
    ring.rise();
    ring.pull(&mut out);
    assert!(out[0] < 0.01 && out.windows(3).all(|w| (w[2] - w[0]).abs() < 0.01));
    assert!(out[2 * FADE..].iter().all(|v| *v == 0.5));
    assert_eq!(ring.left(), 2880);
}

/// A project that chooses no channels asks ffmpeg for its sound as before.
#[test]
fn with_no_channels_chosen_ffmpeg_is_asked_as_before() {
    let s16 = ["-f", "s16le", "-ar", "48000", "-ac", "2"];
    assert_eq!(live_sound_args(false, false), [&["-map", "0:a:0?"][..], &s16].concat());
    let timed = ["-map", "0:a:0?", "-af", "aresample=async=1:first_pts=0"];
    assert_eq!(live_sound_args(true, false), [&timed[..], &s16].concat());
    let file = playback::Spec::file("a.mkv".into(), false, 0, 0, 1.0, true);
    let plain = ["-i", "a.mkv", "-vn"];
    assert_eq!(file.sound_args(0, None), [&plain[..], &s16, &["pipe:1"]].concat());
    let slow = playback::Spec::file("a.mkv".into(), true, 0, 0, 0.5, true);
    let start = ["-ss", "1.500", "-stream_loop", "-1", "-i", "a.mkv", "-af", "atempo=0.5000", "-vn"];
    assert_eq!(slow.sound_args(1500, None), [&start[..], &s16, &["pipe:1"]].concat());

    let picked = Some(ChannelPick { left: 5, right: 6 });
    let args = slow.sound_args(0, picked);
    assert!(args.contains(&"pan=stereo|c0=c4|c1=c5,atempo=0.5000".to_string()), "{args:?}");
    let live = live_sound_args(true, true);
    assert!(live[3].starts_with("pan=16c|") && live[3].ends_with(",aresample=async=1:first_pts=0"));
    assert!(!live.contains(&"-ac".to_string()), "all of them come");
}

#[test]
fn a_refused_sound_output_is_recognised_in_the_log() {
    assert!(lacks_audio_stream("[out#1/s16le @ 000001e6fb8414c0] Output file does not contain any stream"));
    assert!(!lacks_audio_stream("[out#0/rawvideo @ 0x1] Output file does not contain any stream"));
    assert!(!lacks_audio_stream("Error opening output files: Invalid argument"));
    assert!(!lacks_audio_stream("  Stream #0:0: Video: h264, 1920x1080, 25 fps"));
}

/// A three-second test file with a picture and optionally a tone, made by
/// ffmpeg. The input loop reads it as it would a network stream, and starts
/// it again at its end.
fn local_stream(with_sound: bool) -> std::path::PathBuf {
    // One file per call: tests run side by side and remove theirs.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("livecraft-test-{}-{n}-{with_sound}.ts", std::process::id());
    let path = std::env::temp_dir().join(name);
    let mut cmd = crate::ffmpeg::command();
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
    cmd.args(["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25:d=3"]);
    if with_sound {
        cmd.args(["-f", "lavfi", "-i", "sine=frequency=440:d=3", "-c:a", "aac"]);
    }
    cmd.args(["-c:v", "mpeg2video", "-f", "mpegts"]).arg(&path);
    cmd.stdin(Stdio::null());
    assert!(cmd.status().expect("ffmpeg for the test stream").success());
    path
}

fn wait_until(limit: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    ok()
}

/// Runs the real input loop on `url` until pictures (and sound, when
/// `want_sound`) have arrived, then stops it.
fn run_on(url: &str, want_sound: bool) -> (Arc<InputRt>, bool, bool) {
    run_with(url, want_sound, None)
}

fn run_with(url: &str, want_sound: bool, card: Option<Hardware>) -> (Arc<InputRt>, bool, bool) {
    let rt = InputRt::new(true, true);
    let worker = rt.clone();
    let args = vec!["-i".to_string(), url.to_string()];
    let run = thread::spawn(move || run_capture(&worker, args, 320, 240, 25, card));
    let pictures = wait_until(Duration::from_secs(20), || rt.latest().is_some());
    let sound = !want_sound
        || wait_until(Duration::from_secs(10), || rt.audio.as_ref().is_some_and(|a| a.queued() > 4_800));
    rt.shutdown();
    run.join().unwrap();
    (rt, pictures, sound)
}

#[test]
fn a_video_only_stream_gives_pictures() {
    if !have_ffmpeg() {
        return;
    }
    let path = local_stream(false);
    let (rt, pictures, _) = run_on(path.to_str().unwrap(), false);
    let _ = std::fs::remove_file(&path);
    assert!(pictures, "a stream with no sound showed nothing");
    assert!(
        rt.launches.load(Ordering::Relaxed) >= 2,
        "the refused sound output should have cost one restart"
    );
}

/// The refused sound output is no fault of the card: the input stays on
/// it. The refusal is read from the log on another thread, so the check
/// must wait for that thread; run a few times, as a lost race is rare.
/// `-hwaccel none` stands for a card, so this runs on any machine.
#[test]
fn a_video_only_stream_leaves_the_card_state_alone() {
    if !have_ffmpeg() {
        return;
    }
    const CARD: Hardware = &["-hwaccel", "none"];
    let path = local_stream(false);
    for round in 0..5 {
        let (rt, pictures, _) = run_with(path.to_str().unwrap(), false, Some(CARD));
        assert!(pictures, "round {round}: a stream with no sound showed nothing");
        assert!(
            rt.hardware.load(Ordering::Relaxed),
            "round {round}: the refused sound output moved the input off the card"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// A slow reader of the log is still waited for.
#[test]
fn the_log_is_read_to_its_end_before_it_is_judged() {
    if !have_ffmpeg() {
        return;
    }
    let path = local_stream(false);
    let rt = InputRt::new(true, true);
    let mut child = crate::ffmpeg::command()
        .args(["-i", path.to_str().unwrap(), "-map", "0:v:0", "-f", "null", "-"])
        .args(["-map", "0:a:0?", "-f", "s16le", "tcp://127.0.0.1:9"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg on the path");
    let seen = Arc::new(AtomicBool::new(false));
    let mark = seen.clone();
    let (_, reader) = watch_log(&rt, &mut child, move |line| {
        if lacks_audio_stream(line) {
            thread::sleep(Duration::from_millis(300));
            mark.store(true, Ordering::Relaxed);
        }
    });
    let _ = child.wait();
    join_within(reader, Duration::from_secs(3));
    let _ = std::fs::remove_file(&path);
    assert!(seen.load(Ordering::Relaxed), "the refusal was judged before it was read");
}

#[test]
fn a_stream_with_sound_still_gives_pictures_and_sound() {
    if !have_ffmpeg() {
        return;
    }
    let path = local_stream(true);
    let (_rt, pictures, sound) = run_on(path.to_str().unwrap(), true);
    let _ = std::fs::remove_file(&path);
    assert!(pictures, "a stream with sound showed nothing");
    assert!(sound, "a stream with sound gave no sound");
}

/// A network input played by stream time pipes NV12 while the card
/// composes and RGBA otherwise, and its pictures come out of the playout
/// as that, then start again as the other when the card is found or lost.
#[test]
fn a_network_input_pipes_nv12_while_the_card_composes() {
    if !have_ffmpeg() {
        return;
    }
    let path = local_stream(false);
    let url = path.to_str().unwrap().to_string();
    let rt = InputRt::for_network(25, 0);
    assert!(rt.playout.is_some());
    rt.on_card.store(true, Ordering::Relaxed);
    let worker = rt.clone();
    let args = ["-re", "-stream_loop", "-1", "-i", &url].map(String::from).to_vec();
    thread::spawn(move || run_capture(&worker, args, 320, 240, 25, None));
    // Pictures come out of the playout once it has settled on a position.
    assert!(
        wait_until(Duration::from_secs(20), || matches!(rt.latest_picture(), Some(InputPicture::Nv12(_)))),
        "no NV12 picture from the playout"
    );
    let Some(InputPicture::Nv12(n)) = rt.latest_picture() else { panic!("not NV12") };
    assert_eq!((n.w, n.h, n.data.len()), (320, 240, 320 * 240 * 3 / 2));
    assert_eq!(rt.rgba_of(&n).data.len(), 320 * 240 * 4, "and the processor can make RGBA of it");
    // The card is lost: it starts again as RGBA.
    rt.on_card.store(false, Ordering::Relaxed);
    assert!(
        wait_until(Duration::from_secs(20), || matches!(rt.latest_picture(), Some(InputPicture::Rgba(_)))),
        "no RGBA picture after the card was lost"
    );
    rt.shutdown();
    let _ = std::fs::remove_file(&path);
}

/// A file piping NV12 leaves it only when the card is lost. What is known of
/// the file on disk does not come into it, so a file still being written, or
/// on a share slow to answer, is not started again for that.
#[test]
fn a_file_changes_its_pipe_only_when_the_card_is_lost() {
    assert!(!Follow::File.stale(Pipe::Nv12, true, 640, 360));
    assert!(Follow::File.stale(Pipe::Nv12, false, 640, 360));
    assert!(!Follow::File.stale(Pipe::Rgba, true, 640, 360), "alpha, or cued before the card: it stays");
    assert!(Follow::Live.stale(Pipe::Rgba, true, 640, 360), "a live source follows both ways");
    assert!(Follow::Live.stale(Pipe::Nv12, false, 640, 360));
    assert!(!Follow::Live.stale(Pipe::Nv12, true, 640, 360));
}

/// A source that panics, even holding its picture's lock, leaves a status
/// saying so, and the picture can still be read by the mixer.
#[test]
fn a_source_that_panics_says_so() {
    let rt = InputRt::new(false, true);
    guarded(&rt, || {
        let _held = rt.frame.lock().unwrap();
        panic!("a source failing on purpose");
    });
    assert_eq!(rt.status().as_deref(), Some(t!("sources.crashed")));
    assert!(rt.latest().is_none(), "the picture is still readable");
    rt.publish(Frame::solid(2, 2, [1, 2, 3]));
    assert!(rt.latest().is_some(), "and can be shown again");
}

/// A supervisor waiting to try again stops waiting once its input is stopped.
#[test]
fn a_wait_ends_as_soon_as_the_input_stops() {
    let rt = InputRt::new(false, true);
    assert!(rt.rest(Duration::from_millis(1)), "a wait that ran its course");
    let stopper = rt.clone();
    let stop = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        stopper.shutdown();
    });
    let began = Instant::now();
    assert!(!rt.rest(Duration::from_secs(32)));
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    stop.join().unwrap();
}
