//! Composing on the graphics card. A source frame is uploaded once, each step
//! of `canvas` runs as a small shader pass doing the processor's own arithmetic
//! (`gpu.wgsl`), and only the pictures needed in memory come back: the output
//! for the encoders, the preview for the window.

use crate::cache::{Capped, PtrKey};
use crate::frame::{Frame, ROWS};
use crate::fx::{self, Placed, Step, Turn};
use crate::model::{Effect, EffectKind, Input, KeyMode, Position};
use crate::nv12::Nv12;
use crate::shape::Mask;
use rayon::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

mod canvas;
mod device;
mod process;
mod readback;
mod work;

pub use canvas::Canvas;
use device::*;
pub use readback::Readback;
use readback::*;
use work::*;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Room for one pass's settings: uniform offsets come in steps of 256.
const SLOT: usize = 256;
const SLOTS: usize = 2048;
/// Pictures and upload buffers idle for this many batches count as spare,
/// kept within `Device::spare_bytes`; those of the last few are about to be
/// used again.
const IDLE_AFTER: u64 = 4;
/// Longest wait for the card before it counts as gone.
const PATIENCE: Duration = Duration::from_secs(3);

/// One pass's settings, laid out as `Params` in `gpu.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    rect: [f32; 4],
    map: [f32; 4],
    colour: [f32; 4],
    misc: [f32; 4],
    turn: [f32; 4],
    centre: [f32; 4],
    bounds: [f32; 4],
    shift: [i32; 4],
    m0: [f32; 4],
    m1: [f32; 4],
    m2: [f32; 4],
    key: [f32; 4],
    key_colour: [f32; 4],
    flags: [u32; 4],
    shape: [f32; 4],
    edge: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Pass {
    Blit,
    Fill,
    Mix,
    Shift,
    Turn,
    Cube,
    Finish,
    Process,
    Lut,
    Mask,
    Shape,
    Luma,
    Chroma,
    /// An input's NV12 planes into RGBA.
    FromNv12,
}

impl Pass {
    const ALL: [Pass; 14] = [
        Pass::Blit,
        Pass::Fill,
        Pass::Mix,
        Pass::Shift,
        Pass::Turn,
        Pass::Cube,
        Pass::Finish,
        Pass::Process,
        Pass::Lut,
        Pass::Mask,
        Pass::Shape,
        Pass::Luma,
        Pass::Chroma,
        Pass::FromNv12,
    ];

    fn entry(self) -> &'static str {
        match self {
            Pass::Blit => "fs_blit",
            Pass::Fill => "fs_fill",
            Pass::Mix => "fs_mix",
            Pass::Shift => "fs_shift",
            Pass::Turn => "fs_turn",
            Pass::Cube => "fs_cube",
            Pass::Finish => "fs_finish",
            Pass::Process => "fs_process",
            Pass::Lut => "fs_lut",
            Pass::Mask => "fs_mask",
            Pass::Shape => "fs_shape",
            Pass::Luma => "fs_luma",
            Pass::Chroma => "fs_chroma",
            Pass::FromNv12 => "fs_nv12",
        }
    }

    /// Drawn over what is there, the others replace it.
    fn over(self) -> bool {
        matches!(self, Pass::Blit | Pass::Fill | Pass::Turn)
    }
}

/// A finished picture, on the card, in memory, or both: each side is made
/// from the other only when someone asks for it. An input's NV12 picture is a
/// third form, made into the other two when asked: on the card by a pass over
/// its planes, in memory by the processor's own conversion.
#[derive(Clone)]
pub struct Pic(Rc<PicData>);

struct PicData {
    w: usize,
    h: usize,
    tex: OnceCell<Rc<Tex>>,
    frame: OnceCell<Arc<Frame>>,
    nv12: Option<Arc<Nv12>>,
}

impl Pic {
    fn of_frame(f: Arc<Frame>) -> Pic {
        Pic(Rc::new(PicData { w: f.w, h: f.h, tex: OnceCell::new(), frame: OnceCell::from(f), nv12: None }))
    }

    fn of_tex(t: Rc<Tex>) -> Pic {
        Pic(Rc::new(PicData { w: t.w, h: t.h, tex: OnceCell::from(t), frame: OnceCell::new(), nv12: None }))
    }

    fn of_nv12(n: Arc<Nv12>) -> Pic {
        let (w, h) = (n.w, n.h);
        Pic(Rc::new(PicData { w, h, tex: OnceCell::new(), frame: OnceCell::new(), nv12: Some(n) }))
    }
}

/// Composes on the graphics card for one mixer.
pub struct Painter {
    work: Rc<Work>,
    /// Source pictures already on the card, for as long as something drawn
    /// from them is kept. Holding them here would keep every frame a source
    /// has moved on from, and its copy on the card.
    sources: HashMap<PtrKey<Frame>, Weak<PicData>>,
    nv12_sources: HashMap<PtrKey<Nv12>, Weak<PicData>>,
    black: Option<Pic>,
    tables: Capped<Vec<u8>, Rc<Tex>, 16>,
    luts: Capped<PtrKey<fx::Lut>, wgpu::Buffer, 8>,
    masks: Capped<PtrKey<Vec<u8>>, Rc<Tex>, 8>,
}

impl Painter {
    /// The card if there is a suitable one, else why not, waiting for it.
    #[cfg(test)]
    pub fn open(software: bool) -> Result<Painter, String> {
        if software {
            let dev = ANY.clone()?;
            return dev.failure().map_or(Ok(Painter::on(dev)), Err);
        }
        loop {
            if let Some(opened) = Painter::open_soon() {
                return opened;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `open` for a real card, without waiting: opening one takes up to a
    /// second (its programs are built for it), so it happens on a thread of
    /// its own. `None` until it is done. A card that failed, or was given up
    /// since, is opened anew when asked for again.
    pub fn open_soon() -> Option<Result<Painter, String>> {
        Some(HARDWARE.get(Device::opened_real, |d| d.failure())?.map(Painter::on))
    }

    fn on(dev: Arc<Device>) -> Painter {
        Painter {
            work: Rc::new(Work::new(dev)),
            sources: HashMap::new(),
            nv12_sources: HashMap::new(),
            black: None,
            tables: Capped::default(),
            luts: Capped::default(),
            masks: Capped::default(),
        }
    }

    /// On a card of its own, which a test may give up without disturbing
    /// the others.
    #[cfg(test)]
    pub fn open_alone(software: bool) -> Result<Painter, String> {
        Device::open(software).map(|d| Painter::on(Arc::new(d)))
    }

    #[cfg(test)]
    pub fn give_up(&self, why: &str) {
        self.work.dev.give_up(|| why.to_string());
    }

    /// Only on a card of its own, before anything was drawn.
    #[cfg(test)]
    pub fn set_spare_bytes(&mut self, bytes: usize) {
        let work = Rc::get_mut(&mut self.work).expect("nothing drawn yet");
        Arc::get_mut(&mut work.dev).expect("a card of its own").spare_bytes = bytes;
    }

    #[cfg(test)]
    pub fn idle_bytes(&self) -> usize {
        self.work.idle_bytes()
    }

    #[cfg(test)]
    pub fn max_side(&self) -> usize {
        self.work.dev.max_side
    }

    pub fn adapter_name(&self) -> &str {
        &self.work.dev.name
    }

    /// Set once the card has been given up.
    pub fn failed(&self) -> Option<String> {
        self.work.dev.failure()
    }

    /// The picture in memory, brought back from the card if it was made there.
    pub fn frame(&mut self, p: &Pic) -> Arc<Frame> {
        p.0.frame
            .get_or_init(|| {
                // An input's NV12 not yet on the card needs no trip there.
                if let (None, Some(n)) = (p.0.tex.get(), &p.0.nv12) {
                    let mut f = Frame::for_overwrite(n.w, n.h);
                    n.to_rgba(&mut f);
                    return Arc::new(f);
                }
                let tex = self.work.tex(p);
                let back = self.work.start_readback(&tex);
                let mut f = Frame::for_overwrite(tex.w, tex.h);
                self.work.finish_readback(back, &mut f);
                Arc::new(f)
            })
            .clone()
    }

    /// Sends a finished canvas on its way back, to be collected with
    /// `finish_readback` once something else has been done meanwhile.
    pub fn start_readback(&mut self, c: Canvas) -> Readback {
        self.work.start_readback(&c.tex)
    }

    /// As `start_readback`, and the picture converted to NV12 on the card at
    /// each of `sizes`, scaled in the same pass, all coming back in the same
    /// batch. Each size is one `nv12::fits`.
    pub fn start_readback_nv12(&mut self, c: Canvas, sizes: &[(usize, usize)]) -> Readback {
        let planes: Vec<[Rc<Tex>; 2]> = sizes.iter().map(|s| self.work.nv12_planes(&c.tex, *s)).collect();
        let mut texes: Vec<&Tex> = vec![&c.tex];
        texes.extend(planes.iter().flatten().map(|t| t.as_ref()));
        let mut all = self.work.start_readbacks(&texes);
        let mut first = all.remove(0);
        first.planes = all;
        first
    }

    /// The pictures of `start_readback_nv12` fill `nv`, one for each size
    /// asked, each already of its size.
    pub fn finish_readback_nv12(&mut self, back: Readback, out: &mut Frame, nv: &mut [Nv12]) {
        self.work.finish_readback_nv12(back, out, nv);
    }

    pub fn finish_readback(&mut self, back: Readback, out: &mut Frame) {
        self.work.finish_readback(back, out);
    }
}

impl crate::canvas::Painter for Painter {
    type Canvas = Canvas;

    fn source(&mut self, f: Arc<Frame>) -> Pic {
        let max = self.work.dev.max_side;
        if f.w > max || f.h > max {
            // Bigger than the card takes, and drawn scaled anyway: made
            // smaller here, so that the picture is the size of its copy on
            // the card. Too rare to be worth remembering.
            let k = max as f32 / f.w.max(f.h) as f32;
            let fit = |side: usize| ((side as f32 * k) as usize).clamp(1, max);
            let (w, h) = (fit(f.w), fit(f.h));
            let mut small = Frame::new(w, h);
            small.blit_region(&f, [0.0; 4], 0.0, 0.0, w as f32, h as f32, 255, 0.0);
            return Pic::of_frame(Arc::new(small));
        }
        known(&mut self.sources, &f, || Pic::of_frame(f.clone()))
    }

    fn source_nv12(&mut self, n: Arc<Nv12>, rgba: &dyn Fn() -> Arc<Frame>) -> Pic {
        let max = self.work.dev.max_side;
        if n.w > max || n.h > max || n.w < 2 || n.h < 2 {
            return self.source(rgba());
        }
        known(&mut self.nv12_sources, &n, || Pic::of_nv12(n.clone()))
    }

    fn canvas(&mut self, w: usize, h: usize) -> Canvas {
        let tex = self.work.texture(w, h, FORMAT);
        self.work.clear(&tex);
        Canvas { work: self.work.clone(), tex }
    }

    fn canvas_from(&mut self, p: &Pic) -> Canvas {
        let src = self.work.tex(p);
        let tex = self.work.texture(src.w, src.h, FORMAT);
        self.work.copy(&src, &tex);
        Canvas { work: self.work.clone(), tex }
    }

    fn done(&mut self, c: Canvas) -> Pic {
        Pic::of_tex(c.tex)
    }

    fn black(&mut self, w: usize, h: usize) -> Pic {
        match &self.black {
            Some(b) if (b.0.w, b.0.h) == (w, h) => b.clone(),
            _ => {
                let c = self.canvas(w, h);
                let b = self.done(c);
                self.black = Some(b.clone());
                b
            }
        }
    }

    fn process(&mut self, src: &Pic, input: &Input, fill: Option<&Pic>) -> Pic {
        // Blurs work across many pixels at once: they stay on the processor.
        let blurs = |s: Step| matches!(s, Step::Effect(e) if matches!(e.kind, EffectKind::Blur | EffectKind::Sharpen));
        if fx::steps(input).any(blurs) {
            let f = self.frame(src);
            let fill = fill.map(|p| self.frame(p));
            return Pic::of_frame(Arc::new(crate::canvas::processed(&f, input, fill.as_deref())));
        }
        let mut cur = self.work.tex(src);
        for step in fx::steps(input) {
            cur = match step {
                Step::Place => self.place(&cur, input),
                Step::ColourKey => self.colour_and_key(&cur, input, fill),
                Step::Effect(e) => self.apply_effect(&cur, e).unwrap_or(cur),
            };
        }
        Pic::of_tex(cur)
    }
}

/// A source picture already on the card, else `make`'s, remembered for as
/// long as something drawn from it is kept.
fn known<T>(map: &mut HashMap<PtrKey<T>, Weak<PicData>>, src: &Arc<T>, make: impl FnOnce() -> Pic) -> Pic {
    let key = PtrKey::of(src);
    if let Some(p) = map.get(&key).and_then(Weak::upgrade) {
        return Pic(p);
    }
    map.retain(|_, p| p.strong_count() > 0);
    let pic = make();
    map.insert(key, Rc::downgrade(&pic.0));
    pic
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static TRIES: AtomicUsize = AtomicUsize::new(0);

    fn first_fails() -> Result<usize, String> {
        let n = TRIES.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 { Err("pas encore".into()) } else { Ok(n) }
    }

    /// A card that could not be opened, or was given up since, is opened
    /// anew when asked for again; one that works is opened once.
    #[test]
    fn a_failed_or_given_up_card_is_opened_anew_when_asked_again() {
        let opening: Opening<usize> = Opening::new();
        let ask = |gone: &dyn Fn(&usize) -> Option<String>| loop {
            if let Some(opened) = opening.get(first_fails, gone) {
                return opened;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let fine = |_: &usize| None;
        assert_eq!(ask(&fine), Err("pas encore".to_string()));
        assert_eq!(ask(&fine), Ok(2), "asked again, it is opened anew");
        assert_eq!(ask(&fine), Ok(2), "kept while it works");
        let second_given_up = |n: &usize| (*n == 2).then(|| "perdue".to_string());
        assert_eq!(ask(&second_given_up), Ok(3), "given up, it is opened anew");
        assert_eq!(TRIES.load(Ordering::SeqCst), 3);
    }
}
