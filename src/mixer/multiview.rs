use super::*;

/// Preview and output above, inputs below, each with its title.
pub(super) fn multiview(m: &mut Mixer, c: &Ctx, inputs_only: bool) -> Frame {
    let (w, h) = (c.plan.snap.w, c.plan.snap.h);
    let mut out = Frame::solid(w, h, [8, 8, 10]);
    let (fw, fh) = (w as f32, h as f32);
    let orange = [242, 140, 0];
    let green = [10, 160, 30];
    let mut cell =
        |m: &mut Mixer, id: Option<u64>, x: f32, y: f32, cw: f32, ch: f32, tally: Option<[u8; 3]>| {
            let Some(id) = id else { return };
            if let Some(p) = m.picture(id, c, 0) {
                out.blit_region(&p, [0.0; 4], x + 2.0, y + 2.0, cw - 4.0, ch - 4.0, 255, 0.0);
            }
            if let Some(col) = tally {
                for (bx, by, bw, bh) in
                    [(x, y, cw, 3.0), (x, y + ch - 3.0, cw, 3.0), (x, y, 3.0, ch), (x + cw - 3.0, y, 3.0, ch)]
                {
                    out.fill_round(bx, by, bw, bh, 0.0, col, 255);
                }
            }
            let name = c.plan.snap.inputs.get(&id).map_or("", |i| i.name.as_str());
            let px = fh * 0.024;
            out.fill_round(x + 2.0, y + ch - px * 1.5, cw - 4.0, px * 1.4, 0.0, [0, 0, 0], 170);
            text::draw(&mut out, name, x + 8.0, y + ch - px * 1.45, px, [255, 255, 255], false);
        };
    let program = match c.plan.base {
        Base::One(id) => id,
        Base::Mix { to, .. } => to,
    };
    let order = &c.plan.snap.order;
    if inputs_only {
        for (n, id) in order.iter().take(16).enumerate() {
            let (x, y) = ((n % 4) as f32 * fw / 4.0, (n / 4) as f32 * fh / 4.0);
            let tally = if Some(*id) == program {
                Some(green)
            } else if Some(*id) == c.plan.preview {
                Some(orange)
            } else {
                None
            };
            cell(m, Some(*id), x, y, fw / 4.0, fh / 4.0, tally);
        }
    } else {
        cell(m, c.plan.preview, 0.0, 0.0, fw / 2.0, fh / 2.0, Some(orange));
        cell(m, program, fw / 2.0, 0.0, fw / 2.0, fh / 2.0, Some(green));
        for (n, id) in order.iter().take(8).enumerate() {
            let (x, y) = ((n % 4) as f32 * fw / 4.0, fh / 2.0 + (n / 4) as f32 * fh / 4.0);
            cell(m, Some(*id), x, y, fw / 4.0, fh / 4.0, None);
        }
    }
    out.make_opaque();
    out
}
