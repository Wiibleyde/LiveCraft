use super::*;

impl<P: Painter> Pictures<P> {
    /// The size pictures are made at: the output's, or the card's.
    fn size(p: &P, c: &Ctx) -> (usize, usize) {
        p.picture_size((c.plan.snap.w, c.plan.snap.h))
    }

    /// Closed inputs must not keep their last pictures in memory.
    pub(super) fn forget_closed(&mut self, open: &impl Fn(&u64) -> bool) {
        self.memo.retain(|id, _| open(id));
    }

    /// The input's finished picture, reused until something in it changes.
    pub(super) fn picture(&mut self, p: &mut P, id: u64, c: &Ctx, depth: u8) -> Option<Pic<P>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let sig = sig(id, c, depth);
        if let Some(m) = self.memo.get(&id)
            && m.sig == sig
        {
            return m.pic.clone();
        }
        let pic = self.render(p, id, c, depth);
        self.memo.insert(id, Memo { sig, pic: pic.clone() });
        pic
    }

    pub(super) fn base_picture(&mut self, p: &mut P, id: u64, c: &Ctx, depth: u8) -> Option<Pic<P>> {
        let input = c.plan.snap.inputs.get(&id)?;
        let mut base = match input.kind {
            Kind::Scene => None,
            Kind::Mix { output, .. } => self.mix_picture(p, id, output, c, depth),
            Kind::VirtualSet { .. } => self.set_picture(p, id, c, depth),
            _ => c.rts.get(&id).and_then(|r| r.latest_picture().map(|pic| (r, pic))).map(
                |(r, pic)| match pic {
                    InputPicture::Rgba(f) => p.source(f),
                    InputPicture::Nv12(n) => p.source_nv12(n.clone(), &|| r.rgba_of(&n)),
                },
            ),
        };
        if input.needs_processing()
            && let Some(src) = &base
        {
            let fill = input
                .key
                .fill_input
                .filter(|_| input.key.mode == KeyMode::Fill)
                .and_then(|f| self.picture(p, f, c, depth + 1));
            base = Some(p.process(src, input, fill.as_ref()));
        }
        base
    }

    pub(super) fn mix_picture(
        &mut self,
        p: &mut P,
        id: u64,
        output: Option<u64>,
        c: &Ctx,
        depth: u8,
    ) -> Option<Pic<P>> {
        let to = output.and_then(|o| self.picture(p, o, c, depth + 1));
        let Some((from, t)) = c.plan.fades.get(&id).copied() else { return to };
        let from = from.and_then(|o| self.picture(p, o, c, depth + 1));
        let (w, h) = Self::size(p, c);
        let black = p.black(w, h);
        let usable =
            |f: Option<Pic<P>>| f.filter(|f| P::Canvas::pic_size(f) == (w, h)).unwrap_or(black.clone());
        let (a, b) = (usable(from), usable(to));
        let mut out = p.canvas(w, h);
        out.mix(&a, &b, t);
        Some(p.done(out))
    }

    /// A virtual set at the painter's size, see `draw_set`.
    pub(super) fn set_picture(&mut self, p: &mut P, id: u64, c: &Ctx, depth: u8) -> Option<Pic<P>> {
        let (w, h) = Self::size(p, c);
        let mut out = p.canvas(w, h);
        draw_set(&mut out, id, c, |part| match part {
            SetPart::Input(i) => self.picture(p, i, c, depth + 1),
            SetPart::Decor(look, front) => self.decor(p, look, front, w, h),
        })?;
        Some(p.done(out))
    }

    /// A built-in decor is drawn once per size, then reused.
    pub(super) fn decor(
        &mut self,
        p: &mut P,
        look: SetLook,
        front: bool,
        w: usize,
        h: usize,
    ) -> Option<Pic<P>> {
        let key = (look, front, w, h);
        if let Some(pic) = self.looks.get(&key) {
            return Some(pic.clone());
        }
        let f = if front { sets::desk(look, w, h) } else { sets::backdrop(look, w, h) }?;
        let pic = p.source(Arc::new(f));
        self.looks.insert(key, pic.clone());
        Some(pic)
    }

    pub(super) fn render(&mut self, p: &mut P, id: u64, c: &Ctx, depth: u8) -> Option<Pic<P>> {
        let input = c.plan.snap.inputs.get(&id)?;
        let base = self.base_picture(p, id, c, depth);
        if !draws_layers_on_top(input) {
            return base;
        }
        let scene = matches!(input.kind, Kind::Scene);
        let (w, h) = Self::size(p, c);
        let mut out = match &base {
            Some(b) if P::Canvas::pic_size(b) == (w, h) => p.canvas_from(b),
            _ => p.canvas(w, h),
        };
        let layers = c.plan.layer_views.get(&id).unwrap_or(&input.layers);
        for l in layers.iter().filter(|l| l.visible && l.input != id) {
            if let Some(pic) = self.picture(p, l.input, c, depth + 1) {
                draw_layer(&mut out, &pic, l, 255);
            }
        }
        let out = p.done(out);
        // A scene has no picture of its own: its settings act on the result.
        if scene && input.needs_processing() {
            return Some(p.process(&out, input, None));
        }
        Some(out)
    }

    /// Layers matching on both sides travel to their new place; the rest
    /// fade, as the Merge transition does.
    pub(super) fn merge(
        &mut self,
        p: &mut P,
        out: &mut P::Canvas,
        from: Option<u64>,
        to: Option<u64>,
        t: f32,
        c: &Ctx,
    ) {
        let items = |id: Option<u64>| -> Vec<Layer> {
            let Some(input) = id.and_then(|i| c.plan.snap.inputs.get(&i)) else { return Vec::new() };
            let mut v = Vec::new();
            if !matches!(input.kind, Kind::Scene) {
                v.push(Layer::new(input.id, Placement::FULL));
            }
            if !matches!(input.kind, Kind::VirtualSet { .. }) {
                v.extend(
                    c.plan.layer_views.get(&input.id).unwrap_or(&input.layers).iter().filter(|l| l.visible),
                );
            }
            v
        };
        let (a, b) = (items(from), items(to));
        out.clear();
        for l in a.iter().filter(|l| !b.iter().any(|o| o.input == l.input)) {
            if let Some(pic) = self.layer_source(p, l, from, c) {
                draw_layer(out, &pic, l, ((1.0 - t) * 255.0) as u8);
            }
        }
        for l in &b {
            match a.iter().find(|o| o.input == l.input) {
                Some(start) => {
                    let mut moved = *l;
                    moved.placement = start.placement.lerp(l.placement, t);
                    moved.shape = start.shape.lerp(l.shape, t);
                    for k in 0..4 {
                        moved.crop[k] = start.crop[k] + (l.crop[k] - start.crop[k]) * t;
                    }
                    if let Some(pic) = self.layer_source(p, &moved, to, c) {
                        draw_layer(out, &pic, &moved, 255);
                    }
                }
                None => {
                    if let Some(pic) = self.layer_source(p, l, to, c) {
                        draw_layer(out, &pic, l, (t * 255.0) as u8);
                    }
                }
            }
        }
    }

    /// An input's own base when it stands for itself, else the layer's input.
    pub(super) fn layer_source(
        &mut self,
        p: &mut P,
        l: &Layer,
        owner: Option<u64>,
        c: &Ctx,
    ) -> Option<Pic<P>> {
        if owner == Some(l.input) {
            self.base_picture(p, l.input, c, 1)
        } else {
            self.picture(p, l.input, c, 1)
        }
    }

    /// The output picture: the base or the transition under way, then the
    /// stinger, overlays and fade to black.
    pub(super) fn compose(&mut self, p: &mut P, c: &Ctx, out: &mut P::Canvas) {
        let (w, h) = Self::size(p, c);
        let full = |f: &Pic<P>| P::Canvas::pic_size(f) == (w, h);
        match c.plan.base {
            Base::One(id) => match id.and_then(|i| self.picture(p, i, c, 0)) {
                Some(f) if full(&f) => out.copy_from(&f),
                _ => out.clear(),
            },
            Base::Mix { from, to, kind: TransKind::Merge, t } => self.merge(p, out, from, to, t, c),
            Base::Mix { from, to, kind, t } => {
                let black = p.black(w, h);
                let usable = |f: Option<Pic<P>>| f.filter(full).unwrap_or(black.clone());
                let a = usable(from.and_then(|i| self.picture(p, i, c, 0)));
                let b = usable(to.and_then(|i| self.picture(p, i, c, 0)));
                transitions::apply(out, &a, &b, kind, t);
            }
        }
        let stinger = c.plan.stinger.and_then(|(id, under)| Some((self.picture(p, id, c, 0)?, under)));
        if let Some((s, true)) = &stinger {
            out.blit_region(s, [0.0; 4], 0.0, 0.0, w as f32, h as f32, 255, 0.0);
        }
        for o in &c.plan.overlays {
            if let Some(pic) = self.picture(p, o.id, c, 0) {
                draw_overlay(out, &pic, o);
            }
        }
        if let Some((s, false)) = &stinger {
            out.blit_region(s, [0.0; 4], 0.0, 0.0, w as f32, h as f32, 255, 0.0);
        }
        out.finish(1.0 - c.plan.ftb);
    }
}

/// A virtual set's layers are its presenters, already drawn inside it under
/// its camera; everywhere else layers go on top of the input's picture.
pub(super) fn draws_layers_on_top(input: &Input) -> bool {
    !matches!(input.kind, Kind::VirtualSet { .. }) && input.layers.iter().any(|l| l.visible)
}

/// What a virtual set is made of, from the back.
pub(super) enum SetPart {
    Input(u64),
    /// A built-in decor: the backdrop, or the desk in front.
    Decor(SetLook, bool),
}

/// A virtual set through its camera: backdrop, presenters, then the desk in
/// front, each moved and enlarged by the camera. `part` gives each piece at
/// the size of `out`. `None` when `id` is no virtual set.
pub(super) fn draw_set<C: Canvas>(
    out: &mut C,
    id: u64,
    c: &Ctx,
    mut part: impl FnMut(SetPart) -> Option<C::Pic>,
) -> Option<()> {
    let input = c.plan.snap.inputs.get(&id)?;
    let Kind::VirtualSet { look, background, foreground, .. } = input.kind else { return None };
    let view = c.plan.set_views.get(&id).copied().or_else(|| sets::resting_view(&input.kind))?;
    let mut draw = |out: &mut C, piece: SetPart, l: &Layer| {
        if let Some(pic) = part(piece) {
            let mut seen = *l;
            seen.placement = view.place(l.placement);
            draw_layer(out, &pic, &seen, 255);
        }
    };
    let whole = Layer::new(id, Placement::FULL);
    draw(out, background.map_or(SetPart::Decor(look, false), SetPart::Input), &whole);
    let layers = c.plan.layer_views.get(&id).unwrap_or(&input.layers);
    for l in layers.iter().filter(|l| l.visible && l.input != id) {
        draw(out, SetPart::Input(l.input), l);
    }
    draw(out, foreground.map_or(SetPart::Decor(look, true), SetPart::Input), &whole);
    Some(())
}

pub(super) fn draw_layer<C: Canvas>(out: &mut C, pic: &C::Pic, l: &Layer, opacity: u8) {
    let p = l.placement;
    let (ow, oh) = out.size();
    if p.is_full()
        && l.crop == [0.0; 4]
        && l.border.thickness <= 0.0
        && !l.shape.is_on()
        && C::pic_size(pic) == (ow, oh)
    {
        out.blend_over(pic, opacity);
        return;
    }
    let (fw, fh) = (ow as f32, oh as f32);
    let (w, h) = (fw * p.scale, fh * p.scale);
    let x = fw * p.x + l.crop[0] * w;
    let y = fh * p.y + l.crop[2] * h;
    let cw = w * (1.0 - l.crop[0] - l.crop[1]);
    let ch = h * (1.0 - l.crop[2] - l.crop[3]);
    let (t, radius) = border_size(&l.border, p.scale, fw.max(fh));
    if l.shape.is_on() {
        let at = [x, y, cw, ch];
        draw_shaped(out, pic, l.crop, at, [1.0; 2], &Mask::of(&l.shape, at), t, l.border.color, opacity);
        return;
    }
    if t > 0.0 {
        let outer = if radius > 0.0 { radius + t } else { 0.0 };
        out.fill_round(x - t, y - t, cw + 2.0 * t, ch + 2.0 * t, outer, l.border.color, opacity);
    }
    out.blit_region(pic, l.crop, x, y, cw, ch, opacity, radius);
}

/// A picture cut to a shape, over its border. `at` is where a wipe has
/// uncovered it, `shown` of its width and height so far.
#[allow(clippy::too_many_arguments)]
fn draw_shaped<C: Canvas>(
    out: &mut C,
    pic: &C::Pic,
    crop: [f32; 4],
    at: [f32; 4],
    shown: [f32; 2],
    mask: &Mask,
    thickness: f32,
    color: [u8; 3],
    opacity: u8,
) {
    if thickness > 0.0 {
        let [x, y, w, h] = at;
        // Around a hole, the border stays within the picture.
        let t = if mask.inverted() { 0.0 } else { thickness };
        // Nor does it run ahead of a wipe.
        let beyond = shown.map(|s| if s < 1.0 { 0.0 } else { t });
        let around = [x - t, y - t, w + t + beyond[0], h + t + beyond[1]];
        out.fill_shape(around, &mask.bordered(thickness), color, opacity);
    }
    out.blit_shape(pic, crop, at, opacity, mask);
}

/// Places an overlay at its stage of coming on, per its effect.
pub(super) fn draw_overlay<C: Canvas>(out: &mut C, pic: &C::Pic, o: &OverlayDraw) {
    let (ow, oh) = out.size();
    let (fw, fh) = (ow as f32, oh as f32);
    let p = if o.cfg.pip { o.cfg.placement } else { Placement::FULL };
    let (mut x, mut y) = (fw * p.x, fh * p.y);
    let (mut w, mut h) = (fw * p.scale, fh * p.scale);
    let mut crop = if o.cfg.pip { o.cfg.crop } else { [0.0; 4] };
    // What the crop leaves of the source, in width and height.
    let (across, down) = (1.0 - crop[0] - crop[1], 1.0 - crop[2] - crop[3]);
    if across <= 0.0 || down <= 0.0 {
        return;
    }
    x += crop[0] * w;
    y += crop[2] * h;
    w *= across;
    h *= down;
    let mut opacity = 255.0;
    let t = o.t;
    let mut shown = [1.0, 1.0];
    match o.cfg.effect {
        TransKind::Cut => {}
        TransKind::Zoom | TransKind::CrossZoom | TransKind::Fly | TransKind::FlyRotate => {
            x += w * (1.0 - t) / 2.0;
            y += h * (1.0 - t) / 2.0;
            w *= t;
            h *= t;
        }
        TransKind::Wipe | TransKind::WipeReverse => {
            crop[1] += across * (1.0 - t);
            shown[0] = t;
        }
        TransKind::VerticalWipe | TransKind::VerticalWipeReverse | TransKind::RollerDoor => {
            crop[3] += down * (1.0 - t);
            shown[1] = t;
        }
        TransKind::Slide | TransKind::SlideReverse => x -= (x + w) * (1.0 - t),
        TransKind::VerticalSlide | TransKind::VerticalSlideReverse => y += (fh - y) * (1.0 - t),
        _ => opacity *= t,
    }
    let (th, round) = border_size(&o.cfg.border, p.scale, fw.max(fh));
    // A wipe uncovers the shape; it does not squeeze it.
    let mask = Mask::of(&o.cfg.shape, [x, y, w, h]);
    w *= shown[0];
    h *= shown[1];
    if o.cfg.pip && o.cfg.shape.is_on() {
        draw_shaped(out, pic, crop, [x, y, w, h], shown, &mask, th, o.cfg.border.color, opacity as u8);
        return;
    }
    if o.cfg.pip && th > 0.0 {
        let outer = if round > 0.0 { round + th } else { 0.0 };
        out.fill_round(x - th, y - th, w + 2.0 * th, h + 2.0 * th, outer, o.cfg.border.color, opacity as u8);
    }
    let radius = if o.cfg.pip { round } else { 0.0 };
    if t >= 1.0 && !o.cfg.pip && C::pic_size(pic) == (ow, oh) {
        out.blend_over(pic, 255);
    } else {
        out.blit_region(pic, crop, x, y, w, h, opacity as u8, radius);
    }
}
