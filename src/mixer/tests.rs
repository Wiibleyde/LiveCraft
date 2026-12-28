use super::render::*;
use super::*;

/// The inputs pipe NV12 only while the card composes: not while it is
/// still starting (wanted, not refused yet, no painter), which
/// `wanted && !gpu_refused` would call composing.
#[test]
fn inputs_are_told_the_card_composes_only_once_it_does() {
    let rt = InputRt::new(false, true);
    let mut m = Mixer::default();
    crate::sources::tell_inputs(true, [rt.clone()]);
    // The card is still opening: wanted, not refused, no painter yet.
    assert!(m.choose_painter(true, || None).is_some_and(|c| matches!(c, Compositor::Starting)));
    assert!(!m.gpu_refused && m.gpu.is_none());
    m.tell_inputs([rt.clone()]);
    assert!(!rt.on_card(), "starting is not composing");
    // Refused: still not.
    crate::sources::tell_inputs(true, [rt.clone()]);
    m.choose_painter(true, || Some(Err("no card".into())));
    m.tell_inputs([rt.clone()]);
    assert!(!rt.on_card(), "refused is not composing");
    // Switched off, the same.
    crate::sources::tell_inputs(true, [rt.clone()]);
    m.choose_painter(false, || None);
    m.tell_inputs([rt.clone()]);
    assert!(!rt.on_card());
}

fn ctx_fixture() -> (Plan, HashMap<u64, Arc<InputRt>>) {
    let mut p = Project::blank();
    p.out_w = 64;
    p.out_h = 36;
    p.inputs = vec![
        Input::new(1, "A", Kind::Scene),
        Input::new(2, "B", Kind::Scene)
            .with_layers(vec![Layer::new(1, Placement { x: 0.5, y: 0.5, scale: 0.5 })]),
    ];
    p.program = Some(2);
    let mut s = State::new(p, Instant::now());
    (s.plan(Instant::now(), Vec::new()), HashMap::new())
}

/// A thickness of 20 on a picture at 30 % is about 6 pixels at 1080p, with
/// square corners, as saved projects expect.
#[test]
fn a_border_shrinks_with_its_picture_and_keeps_square_corners() {
    let mut out = Frame::solid(1920, 1080, [0, 0, 0]);
    let pic = Arc::new(Frame::solid(1920, 1080, [0, 0, 255]));
    let mut l = Layer::new(1, Placement { x: 0.5, y: 0.5, scale: 0.3 });
    l.border.thickness = 20.0;
    draw_layer(&mut out, &pic, &l, 255);
    let red = |x: usize, y: usize| out.data[(y * 1920 + x) * 4];
    let (x0, y0) = (960, 540);
    let width = (1..30).take_while(|n| red(x0 - n, y0 + 100) > 200).count();
    assert!((5..=7).contains(&width), "{width} pixels");
    assert!(red(x0 - 5, y0 - 5) > 200, "the outer corner is square");
}

#[test]
fn a_border_keeps_its_proportions_on_a_card() {
    let border = Border { thickness: 20.0, ..Border::default() };
    let full = border_size(&border, 0.3, 1920.0).0;
    let card = border_size(&border, 0.3, 214.0).0;
    assert!((full / card - 1920.0 / 214.0).abs() < 0.01);
}

/// Off air costs little only if the sources are told: an input inside a
/// scene on air counts, one nobody sees does not.
#[test]
fn only_what_can_be_seen_counts_as_showing() {
    let mut p = Project::blank();
    p.inputs = vec![
        Input::new(1, "Dedans", Kind::Bars),
        Input::new(2, "Scène", Kind::Scene).with_layers(vec![Layer::new(1, Placement::FULL)]),
        Input::new(3, "Aperçu", Kind::Bars),
        Input::new(4, "Rien", Kind::Bars),
        Input::new(5, "Vers une sortie", Kind::Bars),
    ];
    p.program = Some(2);
    p.preview = Some(3);
    let plan = State::new(p, Instant::now()).plan(Instant::now(), vec![5]);
    assert_eq!(plan.showing, HashSet::from([1, 2, 3, 5]));
}

#[test]
fn a_card_is_made_at_card_size_with_its_layers() {
    let mut p = Project::blank();
    p.out_w = 640;
    p.out_h = 360;
    p.inputs = vec![
        Input::new(1, "Source", Kind::Bars),
        Input::new(2, "Scène", Kind::Scene)
            .with_layers(vec![Layer::new(1, Placement { x: 0.5, y: 0.0, scale: 0.5 })]),
    ];
    let plan = State::new(p, Instant::now()).plan(Instant::now(), Vec::new());
    let rt = InputRt::new(false, true);
    rt.publish(Frame::solid(640, 360, [255, 0, 0]));
    let rts = HashMap::from([(1, rt)]);
    let c = Ctx { plan: &plan, rts: &rts };
    let mut m = Mixer::default();
    let f = m.cards.picture(2, &c, (64, 36)).unwrap();
    assert_eq!((f.w, f.h), (64, 36));
    assert_eq!(f.data[(5 * 64 + 48) * 4], 255, "inside the layer");
    assert_eq!(f.data[(30 * 64 + 10) * 4 + 3], 0, "outside it");
    assert!(m.pics.memo.is_empty(), "nothing composed at full size");
}

/// A Mix input fading between its two pictures shows the fade on its card,
/// as on the output: the card is made by the same steps.
#[test]
fn a_mix_card_shows_its_fade() {
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (640, 360);
    p.inputs = vec![
        Input::new(1, "Rouge", Kind::Bars),
        Input::new(2, "Bleu", Kind::Bars),
        Input::new(3, "Mix", Kind::Mix { preview: None, output: Some(2), ms: 1000 }),
    ];
    let started = Instant::now();
    let mut s = State::new(p, started);
    s.mix_fades.insert(3, MixFade { from: Some(1), started, ms: 1000 });
    let plan = s.plan(started + Duration::from_millis(500), Vec::new());
    let (red, blue) = (InputRt::new(false, true), InputRt::new(false, true));
    red.publish(Frame::solid(640, 360, [255, 0, 0]));
    blue.publish(Frame::solid(640, 360, [0, 0, 255]));
    let rts = HashMap::from([(1, red), (2, blue)]);
    let c = Ctx { plan: &plan, rts: &rts };
    let mut m = Mixer::default();
    let full = px(&m.picture(3, &c, 0).unwrap(), 0.5, 0.5);
    let card = px(&m.cards.picture(3, &c, (64, 36)).unwrap(), 0.5, 0.5);
    assert_eq!(card, full, "half way, as the output shows it");
    assert!(card[0] > 100 && card[2] > 100, "both pictures show: {card:?}");
}

#[test]
fn a_scene_is_transparent_where_it_has_no_layer() {
    let (plan, rts) = ctx_fixture();
    let c = Ctx { plan: &plan, rts: &rts };
    let mut m = Mixer::default();
    let f = m.picture(2, &c, 0).unwrap();
    assert_eq!(f.data[3], 0);
}

#[test]
fn a_picture_is_reused_until_it_changes() {
    let (plan, rts) = ctx_fixture();
    let c = Ctx { plan: &plan, rts: &rts };
    let mut m = Mixer::default();
    let a = m.picture(2, &c, 0).unwrap();
    let b = m.picture(2, &c, 0).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn layer_loops_stop_instead_of_hanging() {
    let mut p = Project::blank();
    p.out_w = 32;
    p.out_h = 18;
    p.inputs = vec![
        Input::new(1, "A", Kind::Scene).with_layers(vec![Layer::new(2, Placement::FULL)]),
        Input::new(2, "B", Kind::Scene).with_layers(vec![Layer::new(1, Placement::FULL)]),
    ];
    let mut s = State::new(p, Instant::now());
    let plan = s.plan(Instant::now(), Vec::new());
    let rts = HashMap::new();
    let c = Ctx { plan: &plan, rts: &rts };
    assert!(Mixer::default().picture(1, &c, 0).is_some());
}

/// A tick's time on the shared clock, as the video loop's pace gives it.
fn tick(n: u64) -> u64 {
    10 * clock::NS + n * clock::NS / 30
}

/// A delay of a scene shows the scene as composed, the set number of
/// ticks later; a delay of that delay, listed first, still adds its own
/// time to the same tick's picture of the first.
#[test]
fn a_delay_shows_its_source_as_composed_ticks_later() {
    let mut p = Project::blank();
    (p.out_w, p.out_h, p.fps) = (32, 18, 30);
    p.inputs = vec![
        Input::new(4, "Retard du retard", Kind::VideoDelay { source: Some(3), ms: 200 }),
        Input::new(1, "Caméra", Kind::Bars),
        Input::new(2, "Scène", Kind::Scene).with_layers(vec![Layer::new(1, Placement::FULL)]),
        Input::new(3, "Retard", Kind::VideoDelay { source: Some(2), ms: 100 }),
    ];
    let plan = State::new(p, Instant::now()).plan(Instant::now(), Vec::new());
    assert!(plan.showing.contains(&1), "a delay watches its source, on air or not");
    let camera = InputRt::new(false, true);
    let rts =
        HashMap::from([(1, camera.clone()), (3, InputRt::new(false, true)), (4, InputRt::new(false, true))]);
    let c = Ctx { plan: &plan, rts: &rts };
    let mut m = Mixer::default();
    let red = |id: u64| rts[&id].latest().map(|f| f.data[0] as u64);
    for n in 0..30u64 {
        camera.publish(Frame::solid(32, 18, [n as u8 * 8, 0, 0]));
        m.run_delays(&c, tick(n));
        assert_eq!(red(3), Some(n.saturating_sub(3) * 8), "tick {n}");
        assert_eq!(red(4), Some(n.saturating_sub(9) * 8), "tick {n}");
    }
    let held = rts[&3].seq();
    for n in 30..33 {
        m.run_delays(&c, tick(n));
    }
    let seq = rts[&3].seq();
    assert!(seq > held, "what it held plays out");
    m.run_delays(&c, tick(33));
    assert_eq!(rts[&3].seq(), seq, "a still source changes nothing once it has played out");

    // Another project whose delay has the same number starts afresh.
    m.follow_project(1);
    camera.publish(Frame::solid(32, 18, [200, 0, 0]));
    m.run_delays(&c, tick(34));
    assert_eq!(red(3), Some(200), "nothing kept from the last project");
}

/// Its source closed, a delay still plays what it kept, then shows nothing.
#[test]
fn a_delay_plays_out_what_it_kept_of_a_closed_source() {
    let mut p = Project::blank();
    (p.out_w, p.out_h, p.fps) = (32, 18, 30);
    p.inputs = vec![
        Input::new(1, "Caméra", Kind::Bars),
        Input::new(2, "Retard", Kind::VideoDelay { source: Some(1), ms: 100 }),
    ];
    let mut s = State::new(p, Instant::now());
    let camera = InputRt::new(false, true);
    let rts = HashMap::from([(1, camera.clone()), (2, InputRt::new(false, true))]);
    let mut m = Mixer::default();
    for n in 0..10u64 {
        camera.publish(Frame::solid(32, 18, [n as u8 * 8, 0, 0]));
        let plan = s.plan(Instant::now(), Vec::new());
        m.run_delays(&Ctx { plan: &plan, rts: &rts }, tick(n));
    }
    s.close_input(1);
    let plan = s.plan(Instant::now(), Vec::new());
    let shown: Vec<Option<u8>> = (10..15u64)
        .map(|n| {
            m.run_delays(&Ctx { plan: &plan, rts: &rts }, tick(n));
            rts[&2].latest().map(|f| f.data[0])
        })
        .collect();
    assert_eq!(shown, [Some(56), Some(64), Some(72), None, None]);
}

#[test]
fn layer_crop_keeps_its_place() {
    let mut out = Frame::solid(100, 100, [0, 0, 0]);
    let pic = Arc::new(Frame::solid(100, 100, [255, 0, 0]));
    let mut l = Layer::new(1, Placement { x: 0.0, y: 0.0, scale: 1.0 });
    l.crop = [0.5, 0.0, 0.0, 0.0];
    draw_layer(&mut out, &pic, &l, 255);
    assert_eq!(out.data[(50 * 100 + 10) * 4], 0);
    assert_eq!(out.data[(50 * 100 + 80) * 4], 255);
}

#[test]
fn overlay_picture_in_picture_stays_in_its_box() {
    let mut out = Frame::solid(100, 100, [0, 0, 0]);
    let pic = Arc::new(Frame::solid(100, 100, [0, 255, 0]));
    let cfg = OverlayCfg {
        pip: true,
        placement: Placement { x: 0.5, y: 0.5, scale: 0.25 },
        ..OverlayCfg::default()
    };
    draw_overlay(&mut out, &pic, &OverlayDraw { id: 1, t: 1.0, cfg });
    assert_eq!(out.data[(60 * 100 + 60) * 4 + 1], 255);
    assert_eq!(out.data[(10 * 100 + 10) * 4 + 1], 0);
}

#[test]
fn a_cropped_overlay_keeps_its_place_as_it_wipes_on() {
    // Red on the left half of the source, green on the right.
    let mut pic = Frame::solid(100, 100, [255, 0, 0]);
    pic.fill_round(50.0, 0.0, 50.0, 100.0, 0.0, [0, 255, 0], 255);
    let pic = Arc::new(pic);
    let cfg = OverlayCfg {
        pip: true,
        placement: Placement { x: 0.2, y: 0.2, scale: 0.6 },
        crop: [0.5, 0.0, 0.0, 0.5],
        effect: TransKind::Wipe,
        ..OverlayCfg::default()
    };
    let shown = |t: f32| {
        let mut out = Frame::solid(100, 100, [0, 0, 0]);
        draw_overlay(&mut out, &pic, &OverlayDraw { id: 1, t, cfg });
        [(30, 30), (55, 30), (75, 30), (55, 60)].map(|(x, y)| {
            let i = (y * 100 + x) * 4;
            [out.data[i], out.data[i + 1]]
        })
    };
    let (black, green) = ([0, 0], [0, 255]);
    assert_eq!(shown(1.0), [black, green, green, black], "only the top right quarter is left");
    assert_eq!(shown(0.5), [black, green, black, black], "half of what is left, from its own edge");
}

/// A round camera bubble with its border, over what is behind.
#[test]
fn a_layer_is_cut_to_a_circle_with_its_border_around_it() {
    let pic = Arc::new(Frame::solid(1920, 1080, [0, 0, 255]));
    let mut l = Layer::new(1, Placement { x: 0.25, y: 0.25, scale: 0.5 });
    l.border = Border { color: [255, 0, 0], thickness: 20.0, radius: 0.0 };
    l.shape = Shape { kind: ShapeKind::Ellipse, w: 9.0 / 16.0, ..Shape::default() };
    let seen = |l: &Layer, x: usize, y: usize| {
        let mut out = Frame::solid(1920, 1080, [0, 90, 0]);
        draw_layer(&mut out, &pic, l, 255);
        let i = (y * 1920 + x) * 4;
        [out.data[i], out.data[i + 1], out.data[i + 2]]
    };
    let (under, border, picture) = ([0, 90, 0], [255, 0, 0], [0, 0, 255]);
    // 540 across, centred on 960, 540; the border is 10 thick at half size.
    assert_eq!(seen(&l, 960, 540), picture);
    for reach in [(270, 0), (0, 270), (191, 191)] {
        let at = |by: f32| {
            let long = ((reach.0 * reach.0 + reach.1 * reach.1) as f32).sqrt();
            let k = (270.0 + by) / long;
            (960 + (reach.0 as f32 * k) as usize, 540 + (reach.1 as f32 * k) as usize)
        };
        let [inside, on, outside] = [-4.0, 5.0, 14.0].map(|by| {
            let (x, y) = at(by);
            seen(&l, x, y)
        });
        assert_eq!([inside, on, outside], [picture, border, under], "towards {reach:?}");
    }

    l.shape.inverted = true;
    let corner = seen(&l, 500, 290);
    assert_eq!([seen(&l, 960, 540), corner, seen(&l, 470, 540)], [under, picture, under]);
    assert_eq!(seen(&l, 960 + 265, 540), border, "the border lies inside the hole");
}

/// The shape stays where it is while a wipe uncovers it.
#[test]
fn a_wipe_uncovers_an_overlays_shape_without_squeezing_it() {
    let pic = Arc::new(Frame::solid(200, 200, [255, 255, 255]));
    let cfg = OverlayCfg {
        pip: true,
        placement: Placement::FULL,
        effect: TransKind::Wipe,
        shape: Shape { kind: ShapeKind::Ellipse, w: 0.8, h: 0.8, ..Shape::default() },
        border: Border { color: [90, 0, 0], thickness: 48.0, radius: 0.0 },
        ..OverlayCfg::default()
    };
    let drawn = |t: f32| {
        let mut out = Frame::solid(200, 200, [0, 0, 0]);
        draw_overlay(&mut out, &pic, &OverlayDraw { id: 1, t, cfg });
        out
    };
    let (half, whole) = (drawn(0.5), drawn(1.0));
    let red = |f: &Frame, x: usize, y: usize| f.data[(y * 200 + x) * 4];
    for y in 0..200 {
        for x in 0..200 {
            let expected = if x < 100 { red(&whole, x, y) } else { 0 };
            assert_eq!(red(&half, x, y), expected, "{x}, {y}");
        }
    }
    assert_eq!([red(&whole, 5, 5), red(&whole, 18, 100), red(&whole, 100, 100)], [0, 90, 255]);
}

/// From a full picture to a round bubble, the first and last moments look like
/// what they leave and reach.
#[test]
fn a_shape_opens_and_closes_smoothly_between_two_layers() {
    let none = Shape::default();
    let round = Shape { kind: ShapeKind::Ellipse, w: 0.5, h: 0.8, softness: 0.2, ..none };
    let box_ = [0.0, 0.0, 160.0, 90.0];
    let corner = |s: Shape| Mask::of(&s, box_).cover(1.5, 1.5);
    assert!(corner(none.lerp(round, 0.001)) > 0.9, "the whole picture at first");
    assert_eq!(corner(none.lerp(round, 0.9)), 0.0);
    assert!(corner(round.lerp(none, 0.999)) > 0.9, "the whole picture at last");
    assert_eq!((none.lerp(round, 1.0), round.lerp(none, 1.0)), (round, none));
    let small = Shape { w: 0.3, h: 0.6, softness: 0.0, ..round };
    let half = round.lerp(small, 0.5);
    assert!((half.w - 0.4).abs() < 1e-6 && (half.softness - 0.1).abs() < 1e-6, "{half:?}");
    let square = Shape { kind: ShapeKind::Rectangle, ..none };
    assert_eq!(round.lerp(square, 0.5), square, "nothing lies between two kinds");
}

/// Someone in front of a green screen, standing in the middle.
fn presenter(w: usize, h: usize) -> Frame {
    let mut f = Frame::solid(w, h, [0, 255, 0]);
    f.fill_round(0.4 * w as f32, 0.2 * h as f32, 0.2 * w as f32, 0.8 * h as f32, 0.0, [200, 30, 30], 255);
    f
}

fn set_desk(camera: usize) -> (State, HashMap<u64, Arc<InputRt>>) {
    let mut p = Project::blank();
    p.out_w = 320;
    p.out_h = 180;
    let mut person = Input::new(1, "Présentatrice", Kind::Bars);
    person.key.mode = KeyMode::Chroma;
    let mut kind = sets::new_set(SetLook::Studio);
    if let Kind::VirtualSet { camera: c, .. } = &mut kind {
        *c = camera;
    }
    let set = Input::new(2, "Plateau", kind).with_layers(vec![Layer::new(1, sets::presenter_spot(0))]);
    p.inputs = vec![person, set];
    let rt = InputRt::new(false, true);
    rt.publish(presenter(320, 180));
    (State::new(p, Instant::now()), HashMap::from([(1, rt)]))
}

fn px(f: &Frame, x: f32, y: f32) -> [u8; 4] {
    let i = (((y * f.h as f32) as usize) * f.w + (x * f.w as f32) as usize) * 4;
    [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
}

fn red(p: [u8; 4]) -> bool {
    p[0] > 150 && p[1] < 80 && p[2] < 80
}

/// Width of the presenter across the middle row, in pixels.
fn body_width(f: &Frame) -> usize {
    (0..f.w).filter(|&x| red(px(f, (x as f32 + 0.5) / f.w as f32, 0.5))).count()
}

fn set_picture_at(s: &mut State, rts: &HashMap<u64, Arc<InputRt>>, now: Instant) -> Arc<Frame> {
    let plan = s.plan(now, Vec::new());
    let c = Ctx { plan: &plan, rts };
    Mixer::default().picture(2, &c, 0).unwrap()
}

#[test]
fn a_keyed_presenter_stands_between_the_decor_and_the_desk() {
    let (mut s, rts) = set_desk(0);
    let f = set_picture_at(&mut s, &rts, Instant::now());
    let back = sets::backdrop(SetLook::Studio, 320, 180).unwrap();
    assert!(red(px(&f, 0.5, 0.5)), "the presenter shows: {:?}", px(&f, 0.5, 0.5));
    assert_eq!(px(&f, 0.3, 0.5), px(&back, 0.3, 0.5), "the green around the presenter is gone");
    assert_eq!(&px(&f, 0.5, 0.72)[..3], &[226, 230, 238], "the desk hides the presenter's legs");
    assert!(f.data.chunks(4).all(|p| p[3] == 255), "a set is opaque");
    let width = body_width(&f);
    assert!((36..=40).contains(&width), "at full width the body is 12 % of the set: {width}");

    let plan = s.plan(Instant::now(), Vec::new());
    let c = Ctx { plan: &plan, rts: &rts };
    let card = Cards::default().picture(2, &c, (64, 36)).unwrap();
    assert!(red(px(&card, 0.5, 0.5)) && !red(px(&card, 0.3, 0.5)), "the card shows the same set");
}

#[test]
fn a_close_preset_enlarges_the_set_around_its_centre() {
    let (mut wide, rts) = set_desk(0);
    let (mut close, _) = set_desk(2);
    let a = set_picture_at(&mut wide, &rts, Instant::now());
    let b = set_picture_at(&mut close, &rts, Instant::now());
    let ratio = body_width(&b) as f32 / body_width(&a) as f32;
    assert!((ratio - 2.4).abs() < 0.15, "the close-up zooms 2.4 times: {ratio}");
    assert!(red(px(&b, 0.38, 0.45)) && !red(px(&a, 0.38, 0.45)));
    assert!(b.data.chunks(4).all(|p| p[3] == 255), "no edge of the set shows when zoomed");
}

/// Each frame of a move is a little closer than the last, with no jump,
/// and the last one is the preset itself.
#[test]
fn a_camera_move_passes_smoothly_through_the_views_between() {
    let (mut s, rts) = set_desk(0);
    let (mut close, _) = set_desk(2);
    let target = body_width(&set_picture_at(&mut close, &rts, Instant::now()));
    let t0 = Instant::now();
    s.set_camera(2, 2, Some(1000), t0);
    let mut widths = Vec::new();
    for n in 0..=20 {
        let now = t0 + Duration::from_millis(n * 50);
        s.advance(now, 0.05);
        widths.push(body_width(&set_picture_at(&mut s, &rts, now)));
    }
    assert!(s.set_moves.is_empty(), "the move is over");
    assert_eq!(widths[20], target, "{widths:?}");
    for w in widths.windows(2) {
        assert!(w[1] >= w[0], "the camera goes back: {widths:?}");
        assert!(w[1] - w[0] <= 10, "a jump of {} pixels: {widths:?}", w[1] - w[0]);
    }
    // The body grows two pixels at a time, one on each side.
    let largest = widths.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    let (first, last) = (widths[1] - widths[0], widths[20] - widths[19]);
    assert!(first <= 2 && last <= 2 && largest >= 4, "starts and stops gently: {widths:?}");
}

/// Eight playing 1080p inputs made one tick in four late, as every card
/// was redone on it: a round of cards now goes on over several ticks, and
/// a tick that has spent its budget makes one card, not eight.
#[test]
fn a_round_of_input_cards_is_spread_over_ticks() {
    let mut p = Project::blank();
    (p.out_w, p.out_h, p.fps) = (1920, 1080, 25);
    p.inputs = (1..=8).map(|n| Input::new(n, "Caméra", Kind::Bars)).collect();
    let engine = Engine::start(p);
    // Only this test draws the cards: the engine's own loop is stopped.
    engine.quit.store(true, Ordering::Relaxed);
    thread::sleep(Duration::from_millis(300));
    let rts: HashMap<u64, Arc<InputRt>> = (1..=8).map(|id| (id, engine.rt(id).unwrap())).collect();
    let cards = || engine.thumb_clock.load(Ordering::Relaxed);
    let mut m = Cards::default();
    let mut round = |new_picture: bool, restart: bool, ticks: usize| -> Vec<u64> {
        if restart {
            m.wait = 0;
        }
        if new_picture {
            rts.values().for_each(|rt| {
                rt.publish_nv12(Nv12::new(1920, 1080));
            });
        }
        let plan = engine.state.lock().unwrap().plan(Instant::now(), Vec::new());
        let c = Ctx { plan: &plan, rts: &rts };
        (0..ticks)
            .map(|n| {
                let before = cards();
                let t0 = Instant::now();
                engine.update_thumbs(&mut m, &c, 4, Duration::ZERO);
                println!("tick {n}: {} cards in {:?}", cards() - before, t0.elapsed());
                cards() - before
            })
            .collect()
    };
    let first = round(true, true, 12);
    assert!(first.iter().all(|&n| n <= 1), "no tick makes more than one card: {first:?}");
    assert_eq!(first.iter().sum::<u64>(), 8, "every input's card is made in the round: {first:?}");
    assert_eq!(engine.thumbs.lock().unwrap().len(), 8);
    // Nothing moved: a new round has nothing to make.
    assert_eq!(round(false, true, 12).iter().sum::<u64>(), 0);
    // A round left unfinished goes on where it stopped, and starts again.
    let part = round(true, true, 3);
    assert_eq!(part, [1, 1, 1]);
    let next = round(false, false, 12);
    assert_eq!(next.iter().sum::<u64>(), 5, "the rest of the pictures, none made twice: {next:?}");
}

/// With eight inputs and one card per tick a round takes eight ticks,
/// longer than the four between rounds at 25 fps: a round must not start
/// again before it ends, and each card is then redone once per round.
#[test]
fn a_round_of_input_cards_is_not_restarted_before_it_ends() {
    let mut p = Project::blank();
    (p.out_w, p.out_h, p.fps) = (1920, 1080, 25);
    p.inputs = (1..=8).map(|n| Input::new(n, "Caméra", Kind::Bars)).collect();
    let engine = Engine::start(p);
    engine.quit.store(true, Ordering::Relaxed);
    thread::sleep(Duration::from_millis(300));
    let rts: HashMap<u64, Arc<InputRt>> = (1..=8).map(|id| (id, engine.rt(id).unwrap())).collect();
    let stamps = || -> HashMap<u64, u64> {
        engine.thumbs.lock().unwrap().iter().map(|(id, (stamp, _))| (*id, *stamp)).collect()
    };
    let mut m = Cards::default();
    let mut made: Vec<Vec<u64>> = Vec::new();
    let mut left = Vec::new();
    for _ in 0..32 {
        // Every picture is new on every tick, so every card is due.
        rts.values().for_each(|rt| {
            rt.publish_nv12(Nv12::new(1920, 1080));
        });
        let plan = engine.state.lock().unwrap().plan(Instant::now(), Vec::new());
        let c = Ctx { plan: &plan, rts: &rts };
        let (before, was) = (stamps(), m.left);
        engine.update_thumbs(&mut m, &c, 4, Duration::ZERO);
        let after = stamps();
        let mut ids: Vec<u64> =
            after.iter().filter(|(id, s)| before.get(id) != Some(s)).map(|(id, _)| *id).collect();
        ids.sort();
        made.push(ids);
        // A round in progress only goes down, until it has ended.
        left.push((was, m.left));
    }
    assert!(made.iter().all(|ids| ids.len() == 1), "one card on each tick: {made:?}");
    for (was, now) in &left {
        assert!(*was == 0 || now < was, "a round restarted before it ended: {left:?}");
    }
    for round in made.chunks(8) {
        let mut ids: Vec<u64> = round.iter().map(|ids| ids[0]).collect();
        ids.sort();
        assert_eq!(ids, (1..=8).collect::<Vec<u64>>(), "each card once per round: {made:?}");
    }
}

fn colour_of(id: u64) -> [u8; 3] {
    [(id * 10) as u8, 250 - (id * 10) as u8, ((id * 37) % 200 + 40) as u8]
}

/// Twenty-four inputs of their own colour, the first on air and the second in Preview.
fn multiview_desk(cfg: MultiviewCfg) -> (Plan, HashMap<u64, Arc<InputRt>>) {
    let (w, h) = (960, 540);
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (w, h);
    p.inputs = (1..=24).map(|id| Input::new(id, format!("{id}"), Kind::Bars)).collect();
    p.program = Some(1);
    p.preview = Some(2);
    p.multiviews[1] = cfg;
    let rts = (1..=24)
        .map(|id| {
            let rt = InputRt::new(false, true);
            rt.publish(Frame::solid(w, h, colour_of(id)));
            (id, rt)
        })
        .collect();
    (State::new(p, Instant::now()).plan(Instant::now(), Vec::new()), rts)
}

fn at(f: &Frame, x: f32, y: f32) -> [u8; 3] {
    let i = ((y as usize).min(f.h - 1) * f.w + (x as usize).min(f.w - 1)) * 4;
    [f.data[i], f.data[i + 1], f.data[i + 2]]
}

/// Each layout puts each input in its cell, Preview and Output above when
/// asked, with tally borders where they were before: on the two big pictures,
/// or on the inputs when those are alone.
#[test]
fn every_multiview_layout_puts_each_input_in_its_cell_with_its_tally() {
    const GREEN: [u8; 3] = [10, 160, 30];
    const ORANGE: [u8; 3] = [242, 140, 0];
    const DARK: [u8; 3] = [8, 8, 10];
    for on_top in [true, false] {
        for size in MULTIVIEW_SIZES {
            let cfg = MultiviewCfg::new(on_top, size);
            let (plan, rts) = multiview_desk(cfg.clone());
            let c = Ctx { plan: &plan, rts: &rts };
            let f = multiview(&mut Mixer::default(), &c, true);
            let (big, grid) = super::multiview::cells(&cfg, f.w, f.h);
            assert_eq!(grid.len(), size);
            let name = format!("{size} inputs, on top {on_top}");
            if let Some([preview, output]) = big {
                assert_eq!(
                    at(&f, preview[0] + preview[2] / 2.0, preview[1] + preview[3] / 2.0),
                    colour_of(2),
                    "{name}"
                );
                assert_eq!(
                    at(&f, output[0] + output[2] / 2.0, output[1] + output[3] / 2.0),
                    colour_of(1),
                    "{name}"
                );
                assert_eq!(at(&f, preview[0] + 1.0, preview[1] + 1.0), ORANGE, "{name}");
                assert_eq!(at(&f, output[0] + 1.0, output[1] + 1.0), GREEN, "{name}");
            }
            for (n, [x, y, w, h]) in grid.iter().copied().enumerate() {
                let id = n as u64 + 1;
                assert_eq!(at(&f, x + w / 2.0, y + h / 3.0), colour_of(id), "{name}: cell {n}");
                let tally = match id {
                    _ if on_top => DARK,
                    1 => GREEN,
                    2 => ORANGE,
                    _ => DARK,
                };
                assert_eq!(at(&f, x + 1.0, y + 1.0), tally, "{name}: border of cell {n}");
                assert!(
                    y + h <= f.h as f32 + 0.01 && x + w <= f.w as f32 + 0.01,
                    "{name}: cell {n} leaves the frame"
                );
            }
        }
    }
}

/// Inputs chosen cell by cell, an empty cell left dark, and the saved
/// project keeps them.
/// Screens and outputs of one route share its picture within a tick, and the
/// next tick makes it again.
#[test]
fn a_route_is_composed_once_a_tick() {
    let (plan, rts) = multiview_desk(MultiviewCfg::new(true, 8));
    let c = Ctx { plan: &plan, rts: &rts };
    let engine = Engine::start(Project::blank());
    let mut m = Mixer::default();
    let first = engine.route_frame(Route::MultiView, &mut m, &c).unwrap();
    let second = engine.route_frame(Route::MultiView, &mut m, &c).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    engine.feed_outputs(&mut m, &c, 0);
    let next = engine.route_frame(Route::MultiView, &mut m, &c).unwrap();
    assert!(!Arc::ptr_eq(&first, &next));
    engine.shutdown();
}

#[test]
fn a_multiview_shows_the_inputs_chosen_for_its_cells() {
    let mut cfg = MultiviewCfg::new(false, 10);
    cfg.chosen = true;
    cfg.picks = vec![Some(24), None, Some(3), Some(99)];
    let (plan, rts) = multiview_desk(cfg.clone());
    let c = Ctx { plan: &plan, rts: &rts };
    let f = multiview(&mut Mixer::default(), &c, true);
    let (_, grid) = super::multiview::cells(&cfg, f.w, f.h);
    let middle = |n: usize| at(&f, grid[n][0] + grid[n][2] / 2.0, grid[n][1] + grid[n][3] / 3.0);
    assert_eq!(middle(0), colour_of(24));
    assert_eq!(middle(1), [8, 8, 10], "nothing chosen");
    assert_eq!(middle(2), colour_of(3));
    assert_eq!(middle(3), [8, 8, 10], "a closed input");
    assert_eq!(middle(9), [8, 8, 10], "past the choices");
    let saved: MultiviewCfg = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(saved, cfg);
}

/// Half way through a glide to a layout, each layer is half way there, on
/// the picture too; at the end it rests on the layout's place.
#[test]
fn layers_glide_to_a_layout_and_are_half_way_at_half_time() {
    let (w, h) = (640, 360);
    let mut p = Project::blank();
    (p.out_w, p.out_h) = (w, h);
    p.inputs = vec![
        Input::new(1, "Rouge", Kind::Bars),
        Input::new(2, "Scène", Kind::Scene).with_layers(vec![
            Layer::new(1, Placement { x: 0.0, y: 0.0, scale: 0.2 }),
            Layer::new(1, Placement { x: 0.5, y: 0.0, scale: 0.5 }),
        ]),
    ];
    let red = InputRt::new(false, true);
    red.publish(Frame::solid(w, h, [255, 0, 0]));
    let rts = HashMap::from([(1, red)]);
    let t0 = Instant::now();
    let mut s = State::new(p, t0);
    let mut cropped = Layer::new(0, Placement { x: 0.5, y: 0.5, scale: 0.5 });
    cropped.crop = [0.2, 0.0, 0.0, 0.0];
    let layout = LayerTemplate {
        name: String::new(),
        layers: vec![Layer::new(0, Placement { x: 0.6, y: 0.4, scale: 0.4 }), cropped],
    };
    assert!(s.apply_layout(2, &layout, 1000, t0));
    let half = s.layer_view(2, t0 + Duration::from_millis(500)).unwrap();
    let p = half[0].placement;
    assert!((p.x - 0.3).abs() < 1e-4 && (p.y - 0.2).abs() < 1e-4 && (p.scale - 0.3).abs() < 1e-4, "{p:?}");
    let second = half[1];
    assert!((second.placement.y - 0.25).abs() < 1e-4 && (second.crop[0] - 0.1).abs() < 1e-4, "{second:?}");
    let left_edge = |f: &Frame| (0..f.w).find(|&x| red_at(f, x, f.h * 35 / 100)).unwrap();
    let plan = s.plan(t0 + Duration::from_millis(500), Vec::new());
    let f = Mixer::default().picture(2, &Ctx { plan: &plan, rts: &rts }, 0).unwrap();
    assert!((left_edge(&f) as i32 - (0.3 * w as f32) as i32).abs() <= 1, "the picture is half way too");
    s.advance(t0 + Duration::from_millis(1000), 0.5);
    assert!(s.layer_glides.is_empty(), "the glide is over");
    assert_eq!(
        s.layer_view(2, t0 + Duration::from_secs(2)).unwrap()[0].placement,
        layout.layers[0].placement
    );
    assert_eq!(s.input(2).unwrap().layers[0].input, 1, "the picture in the layer stays");
}

fn red_at(f: &Frame, x: usize, y: usize) -> bool {
    let i = (y * f.w + x) * 4;
    f.data[i] > 150 && f.data[i + 1] < 80 && f.data[i + 3] > 200
}
