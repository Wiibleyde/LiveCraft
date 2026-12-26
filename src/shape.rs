//! Shape masks: how much of a picture a rounded rectangle or an ellipse keeps
//! at each pixel. `cover` in `gpu.wgsl` follows the same sums on the card.

use crate::model::{Border, Shape, ShapeKind};

/// A shape in the pixels of the surface it is drawn on, laid out as the card
/// takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mask {
    /// Centre x and y, half width, half height.
    pub shape: [f32; 4],
    /// Corner radius, pixels the edge fades over, 1 for a rectangle or 2 for an
    /// ellipse, 1 when inverted.
    pub edge: [f32; 4],
}

impl Mask {
    /// `shape` over a picture drawn at `at`: left, top, width, height.
    pub fn of(shape: &Shape, at: [f32; 4]) -> Mask {
        let [x, y, w, h] = at;
        let half = [w * shape.w / 2.0, h * shape.h / 2.0];
        let shorter = half[0].min(half[1]);
        Mask {
            shape: [x + shape.x * w, y + shape.y * h, half[0], half[1]],
            edge: [
                shape.rounding.clamp(0.0, 1.0) * shorter,
                1.0 + shape.softness.clamp(0.0, 1.0) * shorter,
                if shape.kind == ShapeKind::Ellipse { 2.0 } else { 1.0 },
                shape.inverted as u8 as f32,
            ],
        }
    }

    pub fn inverted(&self) -> bool {
        self.edge[3] > 0.5
    }

    /// What a border `t` thick fills, under the picture: it shows on the side
    /// of the edge where the picture is not.
    pub fn bordered(&self, t: f32) -> Mask {
        let t = if self.inverted() { -t } else { t };
        let [x, y, w, h] = self.shape;
        let [radius, _, kind, inverted] = self.edge;
        let radius = if radius > 0.0 { (radius + t).max(0.0) } else { 0.0 };
        Mask { shape: [x, y, (w + t).max(0.0), (h + t).max(0.0)], edge: [radius, 1.0, kind, inverted] }
    }

    /// From 0, gone, to 1, kept, at a pixel's centre.
    #[inline]
    pub fn cover(&self, x: f32, y: f32) -> f32 {
        let [cx, cy, w, h] = self.shape;
        let [radius, span, kind, _] = self.edge;
        let mut inside = 0.0;
        if w > 0.0 && h > 0.0 {
            let (px, py) = ((x - cx).abs(), (y - cy).abs());
            // How far outside the edge, in pixels.
            let d = if kind > 1.5 {
                let (ux, uy) = (px / w, py / h);
                let k = (ux * ux + uy * uy).sqrt();
                let (gx, gy) = (ux / w, uy / h);
                let slope = (gx * gx + gy * gy).sqrt();
                if slope > 0.0 { k * (k - 1.0) / slope } else { -w.min(h) }
            } else {
                let (qx, qy) = (px - w + radius, py - h + radius);
                let (ox, oy) = (qx.max(0.0), qy.max(0.0));
                (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius
            };
            inside = ((0.5 - d) / span).clamp(0.0, 1.0);
        }
        if self.inverted() { 1.0 - inside } else { inside }
    }
}

/// A border belongs to the picture it frames: its thickness and corners are
/// set at full size and shrink with it, and with the frame it is drawn on, so
/// a card shows the same proportions as the output.
pub fn border_size(b: &Border, scale: f32, longest_side: f32) -> (f32, f32) {
    let k = scale * longest_side / 1920.0;
    (b.thickness * k, b.radius * k)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(kind: ShapeKind, edit: impl Fn(&mut Shape)) -> Mask {
        let mut shape = Shape { kind, ..Shape::default() };
        edit(&mut shape);
        Mask::of(&shape, [100.0, 50.0, 200.0, 100.0])
    }

    #[test]
    fn a_whole_rectangle_keeps_every_pixel_and_nothing_around() {
        let m = mask(ShapeKind::Rectangle, |_| {});
        assert_eq!([m.cover(100.5, 50.5), m.cover(299.5, 149.5), m.cover(200.5, 100.5)], [1.0; 3]);
        assert_eq!([m.cover(99.5, 100.0), m.cover(200.0, 150.5)], [0.0; 2]);
    }

    #[test]
    fn an_ellipse_touches_its_sides_and_leaves_its_corners() {
        let m = mask(ShapeKind::Ellipse, |_| {});
        assert_eq!([m.cover(200.0, 100.0), m.cover(102.0, 100.0), m.cover(200.0, 52.0)], [1.0; 3]);
        assert_eq!([m.cover(110.0, 60.0), m.cover(98.0, 100.0)], [0.0; 2]);
        let hole = mask(ShapeKind::Ellipse, |s| s.inverted = true);
        assert_eq!([hole.cover(200.0, 100.0), hole.cover(110.0, 60.0)], [0.0, 1.0]);
    }

    #[test]
    fn a_soft_edge_fades_inwards() {
        let m = mask(ShapeKind::Rectangle, |s| s.softness = 0.5);
        let across: Vec<f32> = (0..30).map(|n| m.cover(100.5 + n as f32, 100.0)).collect();
        assert!(across.windows(2).all(|p| p[0] <= p[1]), "{across:?}");
        assert!(across[0] < 0.1 && across[12] > 0.4 && across[12] < 0.6 && across[29] == 1.0, "{across:?}");
        assert_eq!(m.cover(99.0, 100.0), 0.0);
    }

    #[test]
    fn a_border_lies_where_the_picture_is_not() {
        for kind in [ShapeKind::Rectangle, ShapeKind::Ellipse] {
            let small = |s: &mut Shape| (s.w, s.h) = (0.5, 0.5);
            // The left edge is at 150.
            let ring = |m: Mask, x: f32| m.bordered(10.0).cover(x, 100.0) * (1.0 - m.cover(x, 100.0));
            let around = mask(kind, small);
            assert_eq!([138.0, 142.0, 148.0, 152.0].map(|x| ring(around, x)), [0.0, 1.0, 1.0, 0.0]);
            let hole = mask(kind, |s| {
                small(s);
                s.inverted = true;
            });
            assert_eq!([148.0, 152.0, 158.0, 162.0].map(|x| ring(hole, x)), [0.0, 1.0, 1.0, 0.0]);
        }
        // Thicker than the hole, it fills it.
        let hole = mask(ShapeKind::Ellipse, |s| (s.w, s.h, s.inverted) = (0.05, 0.05, true));
        assert_eq!(hole.bordered(40.0).cover(200.0, 100.0), 1.0);
    }
}
