use super::*;

const ORANGE: [u8; 3] = [242, 140, 0];
const GREEN: [u8; 3] = [10, 160, 30];

/// A place on the multiview: left, top, width, height in pixels.
pub(super) type Cell = [f32; 4];

/// Preview and Output when they are on top, then one cell per input.
pub(super) fn cells(cfg: &MultiviewCfg, w: usize, h: usize) -> (Option<[Cell; 2]>, Vec<Cell>) {
    let (fw, fh) = (w as f32, h as f32);
    let (cols, rows, share) = cfg.grid();
    let top = fh * (1.0 - share);
    let (cw, ch) = (fw / cols as f32, fh * share / rows as f32);
    let grid =
        (0..cfg.size()).map(|n| [(n % cols) as f32 * cw, top + (n / cols) as f32 * ch, cw, ch]).collect();
    let big = cfg.on_top.then_some([[0.0, 0.0, fw / 2.0, top], [fw / 2.0, 0.0, fw / 2.0, top]]);
    (big, grid)
}

/// The inputs in their cells, under Preview and Output when asked, each with its title.
pub(super) fn multiview(m: &mut Mixer, c: &Ctx, second: bool) -> Frame {
    let (w, h) = (c.plan.snap.w, c.plan.snap.h);
    let cfg = &c.plan.snap.multiviews[usize::from(second)];
    let mut out = Frame::solid(w, h, [8, 8, 10]);
    let (fw, fh) = (w as f32, h as f32);
    let mut cell = |m: &mut Mixer, id: Option<u64>, [x, y, cw, ch]: Cell, tally: Option<[u8; 3]>| {
        let Some(id) = id.filter(|id| c.plan.snap.inputs.contains_key(id)) else { return };
        if let Some(p) = m.picture(id, c, 0) {
            let (iw, ih) = (cw - 4.0, ch - 4.0);
            // Cells the shape of the output are filled, as they always were.
            let (pw, ph) = if ((iw / ih) / (fw / fh) - 1.0).abs() < 0.05 {
                (iw, ih)
            } else {
                let k = (iw / fw).min(ih / fh);
                (fw * k, fh * k)
            };
            let (px, py) = (x + 2.0 + (iw - pw) / 2.0, y + 2.0 + (ih - ph) / 2.0);
            out.blit_region(&p, [0.0; 4], px, py, pw, ph, 255, 0.0);
        }
        if let Some(col) = tally {
            for (bx, by, bw, bh) in
                [(x, y, cw, 3.0), (x, y + ch - 3.0, cw, 3.0), (x, y, 3.0, ch), (x + cw - 3.0, y, 3.0, ch)]
            {
                out.fill_round(bx, by, bw, bh, 0.0, col, 255);
            }
        }
        let name = c.plan.snap.inputs.get(&id).map_or("", |i| i.name.as_str());
        let px = (fh * 0.024).min(ch * 0.12);
        out.fill_round(x + 2.0, y + ch - px * 1.5, cw - 4.0, px * 1.4, 0.0, [0, 0, 0], 170);
        text::draw(&mut out, name, x + 8.0, y + ch - px * 1.45, px, [255, 255, 255], false);
    };
    let program = match c.plan.base {
        Base::One(id) => id,
        Base::Mix { to, .. } => to,
    };
    let (big, grid) = cells(cfg, w, h);
    if let Some([preview, output]) = big {
        cell(m, c.plan.preview, preview, Some(ORANGE));
        cell(m, program, output, Some(GREEN));
    }
    for (id, place) in cfg.inputs(&c.plan.snap.order).into_iter().zip(grid) {
        // Under Preview and Output, the inputs have no tally of their own.
        let tally = match id {
            _ if big.is_some() => None,
            Some(id) if Some(id) == program => Some(GREEN),
            Some(id) if Some(id) == c.plan.preview => Some(ORANGE),
            _ => None,
        };
        cell(m, id, place, tally);
    }
    out.make_opaque();
    out
}
