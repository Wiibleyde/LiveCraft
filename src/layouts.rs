//! Layer layouts that come with LiveCraft, for widescreen and vertical shows.
//! Each slot fills the frame's width or height through its crop, so a layout
//! fits whatever the frame's shape.

use crate::model::{Border, Layer, LayerTemplate, Placement};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Group {
    Widescreen,
    Vertical,
}

/// A built-in layout: the name scripts use, its group, and whether its later
/// slots sit on top of the first rather than beside it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Builtin {
    pub id: &'static str,
    pub group: Group,
    pub inset: bool,
}

pub const BUILTINS: [Builtin; 10] = [
    Builtin { id: "SideBySide", group: Group::Widescreen, inset: false },
    Builtin { id: "ThreeAcross", group: Group::Widescreen, inset: false },
    Builtin { id: "TwoByTwo", group: Group::Widescreen, inset: false },
    Builtin { id: "PipTopLeft", group: Group::Widescreen, inset: true },
    Builtin { id: "PipTopRight", group: Group::Widescreen, inset: true },
    Builtin { id: "PipBottomLeft", group: Group::Widescreen, inset: true },
    Builtin { id: "PipBottomRight", group: Group::Widescreen, inset: true },
    Builtin { id: "SplitTopBottom", group: Group::Vertical, inset: false },
    Builtin { id: "ThreeStacked", group: Group::Vertical, inset: false },
    Builtin { id: "FaceOverScreen", group: Group::Vertical, inset: false },
];

const PIP_SCALE: f32 = 0.3;
const PIP_MARGIN: f32 = 0.03;

fn slot(x: f32, y: f32, scale: f32, crop: [f32; 4]) -> Layer {
    Layer { input: 0, visible: true, placement: Placement { x, y, scale }, crop, border: Border::default() }
}

/// A full-height band from `from` to `to` across the frame, cut from the middle of its picture.
fn column(from: f32, to: f32) -> Layer {
    let side = (1.0 - (to - from)) / 2.0;
    slot(from - side, 0.0, 1.0, [side, side, 0.0, 0.0])
}

/// A full-width band from `from` to `to` down the frame.
fn row(from: f32, to: f32) -> Layer {
    let side = (1.0 - (to - from)) / 2.0;
    slot(0.0, from - side, 1.0, [0.0, 0.0, side, side])
}

impl Builtin {
    pub fn named(id: &str) -> Option<Builtin> {
        BUILTINS.into_iter().find(|b| b.id.eq_ignore_ascii_case(id.trim()))
    }

    pub fn label(&self) -> &'static str {
        match self.id {
            "SideBySide" => t!("layouts.side_by_side"),
            "ThreeAcross" => t!("layouts.three_across"),
            "TwoByTwo" => t!("layouts.two_by_two"),
            "PipTopLeft" => t!("layouts.pip_top_left"),
            "PipTopRight" => t!("layouts.pip_top_right"),
            "PipBottomLeft" => t!("layouts.pip_bottom_left"),
            "PipBottomRight" => t!("layouts.pip_bottom_right"),
            "SplitTopBottom" => t!("layouts.split_top_bottom"),
            "ThreeStacked" => t!("layouts.three_stacked"),
            _ => t!("layouts.face_over_screen"),
        }
    }

    /// The layers, in order: the first is the one the others go on or beside.
    pub fn layers(&self) -> Vec<Layer> {
        let third = 1.0 / 3.0;
        let pip = |x: f32, y: f32| vec![slot(0.0, 0.0, 1.0, [0.0; 4]), slot(x, y, PIP_SCALE, [0.0; 4])];
        let far = 1.0 - PIP_SCALE - PIP_MARGIN;
        match self.id {
            "SideBySide" => vec![column(0.0, 0.5), column(0.5, 1.0)],
            "ThreeAcross" => vec![column(0.0, third), column(third, 2.0 * third), column(2.0 * third, 1.0)],
            "TwoByTwo" => [(0.0, 0.0), (0.5, 0.0), (0.0, 0.5), (0.5, 0.5)]
                .into_iter()
                .map(|(x, y)| slot(x, y, 0.5, [0.0; 4]))
                .collect(),
            "PipTopLeft" => pip(PIP_MARGIN, PIP_MARGIN),
            "PipTopRight" => pip(far, PIP_MARGIN),
            "PipBottomLeft" => pip(PIP_MARGIN, far),
            "PipBottomRight" => pip(far, far),
            "SplitTopBottom" => vec![row(0.0, 0.5), row(0.5, 1.0)],
            "ThreeStacked" => vec![row(0.0, third), row(third, 2.0 * third), row(2.0 * third, 1.0)],
            // The face on the top third, the screen it talks over below.
            _ => vec![row(0.0, third), row(third, 1.0)],
        }
    }

    pub fn template(&self) -> LayerTemplate {
        LayerTemplate { name: self.label().to_string(), layers: self.layers() }
    }
}

/// A built-in layout by its name, else one of the operator's by theirs, in any
/// case both. A built-in comes first, so scripts written for it keep working.
pub fn find(id: &str, own: &[LayerTemplate]) -> Option<LayerTemplate> {
    let id = id.trim();
    Builtin::named(id)
        .map(|b| b.template())
        .or_else(|| own.iter().find(|t| t.name.trim().eq_ignore_ascii_case(id)).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a layer shows of the frame: left, top, right, bottom, as fractions.
    fn visible(l: &Layer) -> [f32; 4] {
        let p = l.placement;
        let left = p.x + l.crop[0] * p.scale;
        let top = p.y + l.crop[2] * p.scale;
        [
            left,
            top,
            left + p.scale * (1.0 - l.crop[0] - l.crop[1]),
            top + p.scale * (1.0 - l.crop[2] - l.crop[3]),
        ]
    }

    /// In pixels, at a frame's size, rounded as the picture is.
    fn pixels(l: &Layer, w: f32, h: f32) -> [i32; 4] {
        let [l, t, r, b] = visible(l);
        [(l * w).round() as i32, (t * h).round() as i32, (r * w).round() as i32, (b * h).round() as i32]
    }

    #[test]
    fn every_builtin_layout_fits_both_frame_shapes_and_overlaps_only_where_it_means_to() {
        for (w, h) in [(1920.0, 1080.0), (1080.0, 1920.0)] {
            for b in BUILTINS {
                let rects: Vec<[i32; 4]> = b.layers().iter().map(|l| pixels(l, w, h)).collect();
                for r in &rects {
                    assert!(r[0] >= 0 && r[1] >= 0, "{} at {w}x{h}: {r:?} leaves the frame", b.id);
                    assert!(
                        r[2] <= w as i32 && r[3] <= h as i32,
                        "{} at {w}x{h}: {r:?} leaves the frame",
                        b.id
                    );
                    assert!(r[2] > r[0] && r[3] > r[1], "{} at {w}x{h}: {r:?} is empty", b.id);
                }
                for (i, a) in rects.iter().enumerate() {
                    for (j, o) in rects.iter().enumerate().skip(i + 1) {
                        let apart = a[2] <= o[0] || o[2] <= a[0] || a[3] <= o[1] || o[3] <= a[1];
                        if b.inset && i == 0 {
                            let inside = o[0] >= a[0] && o[1] >= a[1] && o[2] <= a[2] && o[3] <= a[3];
                            assert!(inside, "{}: slot {} leaves the picture it sits on", b.id, j + 1);
                        } else {
                            assert!(apart, "{} at {w}x{h}: slots {} and {} overlap", b.id, i + 1, j + 1);
                        }
                    }
                }
                if !b.inset {
                    let area: i32 = rects.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
                    assert_eq!(area, (w * h) as i32, "{} at {w}x{h} leaves a gap", b.id);
                }
            }
        }
    }

    #[test]
    fn layouts_are_found_by_name_in_any_case_and_then_among_the_operators_own() {
        let own = [LayerTemplate { name: "Interview".into(), layers: vec![slot(0.1, 0.1, 0.5, [0.0; 4])] }];
        assert_eq!(find("sidebyside", &own).unwrap().layers.len(), 2);
        assert_eq!(find("Interview", &own).unwrap().layers, own[0].layers);
        assert!(find("Nothing", &own).is_none());
        let ids: std::collections::HashSet<_> = BUILTINS.iter().map(|b| b.id).collect();
        assert_eq!(ids.len(), BUILTINS.len());
    }
}
