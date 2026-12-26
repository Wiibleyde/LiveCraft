//! A picture being composed on the card.

use super::*;

/// A picture being composed on the card.
pub struct Canvas {
    pub(super) work: Rc<Work>,
    pub(super) tex: Rc<Tex>,
}

impl Canvas {
    pub(super) fn full(&self) -> [usize; 4] {
        [0, 0, self.tex.w, self.tex.h]
    }

    /// Copies rows or columns of `from`, each pixel reading `shift` away.
    pub(super) fn shifted(&self, from: &Pic, area: [usize; 4], shift: [i32; 2]) {
        let src = self.work.tex(from);
        let params = Params { shift: [shift[0], shift[1], 0, 0], ..Params::default() };
        self.work.draw(&self.tex, Pass::Shift, area, &params, [Some(&src), None, None], None);
    }

    /// Fills `at` with a colour, where the corners or the mask in `params` let it.
    fn fill(&self, at: [f32; 4], rgb: [u8; 3], opacity: u8, params: Params) {
        let [x, y, w, h] = at;
        let (tw, th) = (self.tex.w as f32, self.tex.h as f32);
        let (x0, x1) = (x.max(0.0) as usize, (x + w).min(tw).max(0.0) as usize);
        let (y0, y1) = (y.max(0.0) as usize, (y + h).min(th).max(0.0) as usize);
        let colour = [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, opacity as f32];
        let params = Params { rect: at, colour, ..params };
        self.work.draw(&self.tex, Pass::Fill, [x0, y0, x1, y1], &params, [None; 3], None);
    }
}

impl crate::canvas::Canvas for Canvas {
    type Pic = Pic;

    fn size(&self) -> (usize, usize) {
        (self.tex.w, self.tex.h)
    }

    fn pic_size(p: &Pic) -> (usize, usize) {
        (p.0.w, p.0.h)
    }

    fn clear(&mut self) {
        self.work.clear(&self.tex);
    }

    fn copy_from(&mut self, p: &Pic) {
        let src = self.work.tex(p);
        self.work.copy(&src, &self.tex);
    }

    fn blend_over(&mut self, p: &Pic, opacity: u8) {
        if opacity == 0 {
            return;
        }
        let src = self.work.tex(p);
        let (w, h) = (self.tex.w as f32, self.tex.h as f32);
        let params = Params {
            rect: [0.0, 0.0, w, h],
            map: [0.0, 0.0, src.w as f32 / w, src.h as f32 / h],
            colour: [0.0, 0.0, 0.0, opacity as f32],
            // Pixel for pixel, a clear one leaves what is under it.
            misc: [0.0, 0.0, 1.0, 0.0],
            ..Params::default()
        };
        self.work.draw(&self.tex, Pass::Blit, self.full(), &params, [Some(&src), None, None], None);
    }

    fn blit_region(
        &mut self,
        p: &Pic,
        crop: [f32; 4],
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: u8,
        radius: f32,
    ) {
        let src = self.work.tex(p);
        self.work.blit(&self.tex, &src, crop, [x, y, w, h], opacity, radius, None);
    }

    fn blit_shape(&mut self, p: &Pic, crop: [f32; 4], at: [f32; 4], opacity: u8, mask: &Mask) {
        let src = self.work.tex(p);
        self.work.blit(&self.tex, &src, crop, at, opacity, 0.0, Some(mask));
    }

    fn fill_round(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, rgb: [u8; 3], opacity: u8) {
        self.fill([x, y, w, h], rgb, opacity, Params { misc: [radius, 0.0, 0.0, 0.0], ..Params::default() });
    }

    fn fill_shape(&mut self, at: [f32; 4], mask: &Mask, rgb: [u8; 3], opacity: u8) {
        self.fill(at, rgb, opacity, Params { shape: mask.shape, edge: mask.edge, ..Params::default() });
    }

    fn mix(&mut self, a: &Pic, b: &Pic, t: f32) {
        let (a, b) = (self.work.tex(a), self.work.tex(b));
        let weight = (t.clamp(0.0, 1.0) * 256.0) as u32;
        let params = Params { misc: [0.0, weight as f32, 0.0, 0.0], ..Params::default() };
        self.work.draw(&self.tex, Pass::Mix, self.full(), &params, [Some(&a), Some(&b), None], None);
    }

    fn wipe(&mut self, a: &Pic, b: &Pic, t: f32) {
        let (w, h) = self.size();
        let edge = (t.clamp(0.0, 1.0) * w as f32) as usize;
        self.shifted(b, [0, 0, edge, h], [0, 0]);
        self.shifted(a, [edge, 0, w, h], [0, 0]);
    }

    fn slide(&mut self, a: &Pic, b: &Pic, t: f32) {
        let (w, h) = self.size();
        let off = (t.clamp(0.0, 1.0) * w as f32) as usize;
        let keep = w - off;
        self.shifted(a, [0, 0, keep, h], [off as i32, 0]);
        self.shifted(b, [keep, 0, w, h], [-(keep as i32), 0]);
    }

    fn roller(&mut self, a: &Pic, b: &Pic, t: f32) {
        let (w, h) = self.size();
        let edge = (t.clamp(0.0, 1.0) * h as f32) as usize;
        self.shifted(b, [0, 0, w, edge], [0, 0]);
        self.shifted(a, [0, edge, w, h], [0, 0]);
    }

    fn vertical_slide(&mut self, a: &Pic, b: &Pic, t: f32) {
        let (w, h) = self.size();
        let rows = (t * h as f32) as usize;
        let keep = h - rows;
        self.shifted(a, [0, 0, w, keep], [0, rows as i32]);
        self.shifted(b, [0, keep, w, h], [0, -(keep as i32)]);
    }

    fn blend_transformed(&mut self, p: &Pic, pos: &Position, opacity: u8) {
        if opacity == 0 {
            return;
        }
        let (w, h) = Self::pic_size(p);
        match fx::placement(w, h, pos, false) {
            Placed::Box { crop, x, y, w, h } => self.blit_region(p, crop, x, y, w, h, opacity, 0.0),
            Placed::Turned(t) => {
                let src = self.work.tex(p);
                self.work.turn(&self.tex, &src, &t, opacity);
            }
        }
    }

    fn cube(&mut self, a: &Pic, b: &Pic, t: f32, zoom: f32) {
        let (a, b) = (self.work.tex(a), self.work.tex(b));
        let (sin, cos) = crate::transitions::cube_angle(t).sin_cos();
        let params = Params {
            rect: [0.0, 0.0, self.tex.w as f32, self.tex.h as f32],
            turn: [sin, cos, zoom, 0.0],
            ..Params::default()
        };
        self.work.draw(&self.tex, Pass::Cube, self.full(), &params, [Some(&a), Some(&b), None], None);
    }

    fn finish(&mut self, level: f32) {
        let k = if level < 1.0 { (level.clamp(0.0, 1.0) * 256.0) as u32 } else { 256 };
        let out = self.work.texture(self.tex.w, self.tex.h, FORMAT);
        let params = Params { misc: [0.0, 0.0, 0.0, k as f32], ..Params::default() };
        self.work.draw(&out, Pass::Finish, self.full(), &params, [Some(&self.tex), None, None], None);
        self.tex = out;
    }
}
