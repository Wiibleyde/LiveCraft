//! The picture thread. Each tick it works out what should be on screen and
//! recomposes only if something in it changed, so a still desk costs nothing.

use crate::cache::Capped;
use crate::canvas::{Canvas, Cpu, Painter, Pic};
use crate::clock::{self, Pace};
use crate::delay;
use crate::engine::*;
use crate::frame::Frame;
use crate::gpu;
use crate::model::*;
use crate::nv12::{self, Nv12};
use crate::output::Encoder;
use crate::outsize;
use crate::sets;
use crate::sources::{InputPicture, InputRt};
use crate::text;
use crate::transitions;
use crate::triggers::Timelines;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

const MAX_DEPTH: u8 = 3;
/// Retired output buffers kept for the next pictures.
const POOL_MOST: usize = 12;

#[derive(Clone, Copy, PartialEq)]
enum Base {
    One(Option<u64>),
    Mix { from: Option<u64>, to: Option<u64>, kind: TransKind, t: f32 },
}

#[derive(Clone, Copy, PartialEq)]
struct OverlayDraw {
    id: u64,
    t: f32,
    cfg: OverlayCfg,
}

/// Everything the output picture is made from: equal to the last tick's, it
/// is the same picture. Made of the plan's own parts, so whatever
/// `Pictures::compose` reads of them is compared.
#[derive(PartialEq)]
struct ProgramKey {
    version: u64,
    size: (usize, usize),
    base: Base,
    stinger: Option<(u64, bool)>,
    overlays: Vec<OverlayDraw>,
    ftb: f32,
    /// Fingerprints of the pictures drawn: base, stinger, then overlays.
    sigs: Vec<u64>,
}

impl ProgramKey {
    fn of(c: &Ctx) -> ProgramKey {
        let plan = c.plan;
        let (from, to) = match plan.base {
            Base::One(id) => (id, None),
            Base::Mix { from, to, .. } => (from, to),
        };
        let drawn = [from, to].into_iter().chain(plan.stinger.map(|(id, _)| Some(id)));
        let sigs = drawn.chain(plan.overlays.iter().map(|o| Some(o.id))).map(|id| opt_sig(id, c)).collect();
        ProgramKey {
            version: plan.snap.version,
            size: (plan.snap.w, plan.snap.h),
            base: plan.base,
            stinger: plan.stinger,
            overlays: plan.overlays.clone(),
            ftb: plan.ftb,
            sigs,
        }
    }
}

struct Plan {
    snap: Arc<Snapshot>,
    base: Base,
    stinger: Option<(u64, bool)>,
    overlays: Vec<OverlayDraw>,
    ftb: f32,
    preview: Option<u64>,
    fades: HashMap<u64, (Option<u64>, f32)>,
    /// Virtual set cameras part way through a move.
    set_views: HashMap<u64, SetView>,
    /// Every input someone can see or hear right now, however deep.
    showing: HashSet<u64>,
    /// Each Video Delay as it runs, in the order to feed them.
    delays: Vec<delay::Run>,
}

impl State {
    fn plan(&mut self, now: Instant, watched: Vec<u64>) -> Plan {
        let mut stinger = None;
        let base = if let Some(tr) = self.trans {
            let t = now.saturating_duration_since(tr.started).as_secs_f32() * 1000.0 / tr.ms as f32;
            let t = t.min(1.0);
            // The stinger keeps the settings it started with.
            if let Some(cfg) = tr.stinger {
                stinger = cfg.input.map(|id| (id, cfg.under_overlays));
                let cut = cfg.cut_ms as f32 / cfg.duration_ms.max(1) as f32;
                Base::One(if t < cut { tr.from } else { tr.to })
            } else {
                Base::Mix { from: tr.from, to: tr.to, kind: tr.kind, t }
            }
        } else if self.tbar > 0.0 {
            Base::Mix {
                from: self.project.program,
                to: self.project.preview,
                kind: self.project.trans[0].kind,
                t: self.tbar,
            }
        } else {
            Base::One(self.project.program)
        };
        let overlays = (0..OVERLAYS)
            .filter_map(|i| {
                let id = self.overlay_shown[i]?;
                (self.overlay_t[i] > 0.0).then_some(OverlayDraw {
                    id,
                    t: self.overlay_t[i],
                    cfg: self.project.overlay_cfg[i],
                })
            })
            .collect();
        let fades = self
            .mix_fades
            .iter()
            .map(|(id, f)| {
                let t = now.saturating_duration_since(f.started).as_secs_f32() * 1000.0 / f.ms as f32;
                (*id, (f.from, t.min(1.0)))
            })
            .collect();
        let set_views =
            self.set_moves.keys().filter_map(|id| Some((*id, self.set_view(*id, now)?))).collect();
        let mut seen = self.on_air();
        seen.extend(self.project.preview);
        seen.extend(watched);
        seen.extend(self.delay_sources());
        let showing = self.with_layers(seen);
        Plan {
            showing,
            delays: delays_to_run(&self.project),
            snap: self.snapshot(),
            base,
            stinger,
            overlays,
            ftb: self.ftb_level,
            preview: self.project.preview,
            fades,
            set_views,
        }
    }
}

struct Memo<T> {
    sig: u64,
    pic: Option<T>,
}

/// Finished pictures of one painter, reused until their fingerprint changes.
struct Pictures<P: Painter> {
    memo: HashMap<u64, Memo<Pic<P>>>,
    /// Built-in set decors, by look, back or front, and size. Sizes left
    /// behind by a change of format are not worth keeping.
    looks: Capped<(SetLook, bool, usize, usize), Pic<P>, 8>,
}

impl<P: Painter> Default for Pictures<P> {
    fn default() -> Self {
        Self { memo: HashMap::new(), looks: Capped::default() }
    }
}

/// Composing on the graphics card, and the output picture on its way back.
struct OnGpu {
    painter: gpu::Painter,
    pics: Pictures<gpu::Painter>,
    program: Option<gpu::Readback>,
    /// The picture on its way back brings its NV12 planes at these sizes.
    program_sizes: Vec<(usize, usize)>,
}

#[derive(Default)]
struct Mixer {
    pool: Vec<Arc<Frame>>,
    /// The program in NV12 for the encoders, made once for each picture and
    /// each size asked: outputs of one size share it.
    nv12: HashMap<(usize, usize), (Arc<Frame>, Arc<Nv12>)>,
    nv12_pool: Vec<Arc<Nv12>>,
    /// The program scaled for the outputs that are not made at its size,
    /// once for each picture and size.
    scaled: HashMap<(usize, usize), (Arc<Frame>, Arc<Frame>)>,
    /// An input's picture scaled for an SRT, multi or ending encoder of
    /// another size, once for each picture and size, whichever outputs ask:
    /// the picture it came from (held, so that its address is its own), the
    /// scaled one, and whether this tick asked for it.
    fitted: HashMap<(usize, (usize, usize)), (Arc<Frame>, Arc<Frame>, bool)>,
    /// What the last output was made from.
    last_program: Option<ProgramKey>,
    cpu: Cpu,
    pics: Pictures<Cpu>,
    /// Set while the graphics card composes; the processor does otherwise.
    gpu: Option<Box<OnGpu>>,
    /// The card could not be used: not asked again until the setting changes.
    gpu_refused: bool,
    /// Why the card was left during the last tick, to be said at the next.
    gpu_lost: Option<String>,
    /// The card was left with the output on its way back.
    program_owed: bool,
    /// The input cards, made at card size apart from the full-size pictures.
    cards: Cards,
    preview_sig: u64,
    route_sig: [u64; ROUTES],
    /// What each Video Delay keeps of its source, by input.
    delays: HashMap<u64, delay::Pictures>,
    /// The project those pictures belong to, counted as the engine does.
    project: u64,
}

struct Ctx<'a> {
    plan: &'a Plan,
    rts: &'a HashMap<u64, Arc<InputRt>>,
}

/// Fingerprint of everything an input's picture depends on.
fn sig(id: u64, c: &Ctx, depth: u8) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    if depth > MAX_DEPTH {
        return h.finish();
    }
    c.plan.snap.version.hash(&mut h);
    c.rts.get(&id).map_or(0, |r| r.seq()).hash(&mut h);
    let Some(input) = c.plan.snap.inputs.get(&id) else { return h.finish() };
    let drawn = input.links().filter(|(link, _)| match *link {
        Link::Layer { visible } => visible,
        Link::Fill { active } => active,
        Link::MixOutput | Link::SetBackdrop | Link::SetFront => true,
        // Not part of its picture now.
        Link::MixPreview | Link::TelestratorBackdrop | Link::DelaySource => false,
    });
    for (_, to) in drawn {
        sig(to, c, depth + 1).hash(&mut h);
    }
    if matches!(input.kind, Kind::Mix { .. })
        && let Some((from, t)) = c.plan.fades.get(&id)
    {
        from.map(|o| sig(o, c, depth + 1)).hash(&mut h);
        t.to_bits().hash(&mut h);
    }
    if matches!(input.kind, Kind::VirtualSet { .. })
        && let Some(v) = c.plan.set_views.get(&id)
    {
        [v.zoom, v.x, v.y].map(f32::to_bits).hash(&mut h);
    }
    h.finish()
}

fn opt_sig(id: Option<u64>, c: &Ctx) -> u64 {
    id.map_or(0, |i| sig(i, c, 0))
}

impl Mixer {
    /// A retired buffer nobody reads any more, else a fresh one.
    fn take_buffer(&mut self, w: usize, h: usize) -> Frame {
        self.pool.retain(|a| a.w == w && a.h == h);
        if self.pool.len() > POOL_MOST {
            self.pool.remove(0);
        }
        self.pool
            .iter()
            .position(|a| Arc::strong_count(a) == 1)
            .and_then(|i| Arc::try_unwrap(self.pool.swap_remove(i)).ok())
            .unwrap_or_else(|| Frame::new(w, h))
    }

    /// Closed inputs must not keep their last pictures in memory.
    fn forget_closed(&mut self, snap: &Snapshot) {
        let open = |id: &u64| snap.inputs.contains_key(id);
        self.pics.forget_closed(&open);
        if let Some(g) = &mut self.gpu {
            g.pics.forget_closed(&open);
        }
        self.cards.forget_closed(&open);
    }

    /// Moves composing to or from the graphics card. Everything is composed
    /// again on the new side, so nothing stale carries over. `open` gives the
    /// card once it is ready, `None` before.
    fn choose_painter(
        &mut self,
        wanted: bool,
        open: impl FnOnce() -> Option<Result<gpu::Painter, String>>,
    ) -> Option<Compositor> {
        self.leave_failed_card();
        if let Some(why) = self.gpu_lost.take() {
            return Some(Compositor::Cpu(why));
        }
        if !wanted {
            self.gpu_refused = false;
            if self.gpu.take().is_some() {
                self.last_program = None;
                self.preview_sig = 0;
            }
            return Some(Compositor::Cpu(t!("mixer.cpu_chosen").into()));
        }
        if self.gpu.is_some() || self.gpu_refused {
            return None;
        }
        // Opening the card takes up to a second: the processor composes
        // meanwhile, so the picture never waits for it.
        match open() {
            None => Some(Compositor::Starting),
            Some(Ok(painter)) => {
                self.last_program = None;
                self.preview_sig = 0;
                let name = painter.adapter_name().to_string();
                self.gpu = Some(Box::new(OnGpu {
                    painter,
                    pics: Pictures::default(),
                    program: None,
                    program_sizes: Vec::new(),
                }));
                Some(Compositor::Gpu(name))
            }
            Some(Err(why)) => {
                self.gpu_refused = true;
                Some(Compositor::Cpu(why))
            }
        }
    }

    /// Tells the inputs whether the card is composing right now: only once it
    /// has opened (not while it is still starting, nor once refused or lost),
    /// as that is when NV12 pictures are of use. Running inputs follow.
    fn tell_inputs(&self, rts: impl IntoIterator<Item = Arc<InputRt>>) {
        crate::sources::composing_on_card(self.gpu.is_some(), rts);
    }

    /// Leaves a card that has been given up, at once: what is still to be
    /// made in this tick is made by the processor, and the next tick says why.
    fn leave_failed_card(&mut self) -> bool {
        let Some(why) = self.gpu.as_ref().and_then(|g| g.painter.failed()) else { return false };
        self.program_owed |= self.gpu.take().is_some_and(|g| g.program.is_some());
        self.gpu_refused = true;
        self.gpu_lost = Some(why);
        self.last_program = None;
        self.preview_sig = 0;
        true
    }

    /// The input's finished picture as a frame in memory, wherever it was made.
    fn picture(&mut self, id: u64, c: &Ctx, depth: u8) -> Option<Arc<Frame>> {
        if let Some(g) = &mut self.gpu {
            let pic = g.pics.picture(&mut g.painter, id, c, depth);
            let frame = pic.map(|p| g.painter.frame(&p));
            if !self.leave_failed_card() {
                return frame;
            }
        }
        self.pics.picture(&mut self.cpu, id, c, depth)
    }

    /// Composes the output picture. From the processor it is ready at once;
    /// from the graphics card it comes back with `collect_program`, its copy
    /// running meanwhile.
    ///
    /// `sizes` are those the program is wanted in as NV12, each made on the
    /// card in the same batch; one that `nv12::fits` not is left to ffmpeg.
    fn compose_program(&mut self, c: &Ctx, sizes: &[(usize, usize)]) -> Option<Frame> {
        let (w, h) = (c.plan.snap.w, c.plan.snap.h);
        if let Some(g) = &mut self.gpu {
            let mut out = g.painter.canvas(w, h);
            g.pics.compose(&mut g.painter, c, &mut out);
            g.program_sizes = sizes.iter().copied().filter(|s| nv12::fits(s.0, s.1)).collect();
            g.program = Some(if g.program_sizes.is_empty() {
                g.painter.start_readback(out)
            } else {
                g.painter.start_readback_nv12(out, &g.program_sizes)
            });
            return None;
        }
        let mut out = self.take_buffer(w, h);
        self.pics.compose(&mut self.cpu, c, &mut out);
        Some(out)
    }

    /// The output picture back from the card. Had the card been left on the
    /// way, the processor composes it again at once.
    fn collect_program(&mut self, c: &Ctx) -> Option<(Frame, Vec<Nv12>)> {
        let back = self.gpu.as_mut().and_then(|g| g.program.take());
        if back.is_none() && !std::mem::take(&mut self.program_owed) {
            return None;
        }
        let (w, h) = (c.plan.snap.w, c.plan.snap.h);
        let mut out = self.take_buffer(w, h);
        let mut nv = Vec::new();
        let sizes = match &self.gpu {
            Some(g) if back.is_some() => g.program_sizes.clone(),
            _ => Vec::new(),
        };
        let mut spare: Vec<Nv12> = sizes.iter().map(|s| self.take_nv12(s.0, s.1)).collect();
        if let (Some(back), Some(g)) = (back, &mut self.gpu) {
            if spare.is_empty() {
                g.painter.finish_readback(back, &mut out);
            } else {
                g.painter.finish_readback_nv12(back, &mut out, &mut spare);
                nv = std::mem::take(&mut spare);
            }
        }
        if self.gpu.is_none() || self.leave_failed_card() {
            self.program_owed = false;
            self.pics.compose(&mut self.cpu, c, &mut out);
            nv.clear();
        }
        Some((out, nv))
    }

    /// The program as NV12 at `size`, from the card when it came with the
    /// picture, else made here, once for each picture and size.
    fn nv12_at(&mut self, out: &Arc<Frame>, size: (usize, usize)) -> Option<Arc<Nv12>> {
        if !nv12::fits(size.0, size.1) {
            return None;
        }
        if let Some((from, n)) = self.nv12.get(&size)
            && Arc::ptr_eq(from, out)
        {
            return Some(n.clone());
        }
        let mut n = self.take_nv12(size.0, size.1);
        let scaled = self.frame_at(out, size);
        Nv12::from_rgba(&scaled, &mut n);
        let n = Arc::new(n);
        self.keep_nv12(out.clone(), n.clone());
        Some(n)
    }

    /// The program as a picture of `size`, scaled once for each picture.
    fn frame_at(&mut self, out: &Arc<Frame>, size: (usize, usize)) -> Arc<Frame> {
        if (out.w, out.h) == size {
            return out.clone();
        }
        if let Some((from, f)) = self.scaled.get(&size)
            && Arc::ptr_eq(from, out)
        {
            return f.clone();
        }
        let f = Arc::new(outsize::scale(out, size.0, size.1));
        self.scaled.insert(size, (out.clone(), f.clone()));
        f
    }

    /// `f` at `size`, scaled once for each picture however many outputs ask.
    fn fit(&mut self, f: Arc<Frame>, size: (usize, usize)) -> Arc<Frame> {
        if (f.w, f.h) == size {
            return f;
        }
        let key = (Arc::as_ptr(&f) as usize, size);
        let entry = self.fitted.entry(key).or_insert_with(|| {
            let scaled = Arc::new(outsize::scale(&f, size.0, size.1));
            (f, scaled, false)
        });
        entry.2 = true;
        entry.1.clone()
    }

    /// Lets go of the pictures nobody asked for in this tick, and readies the
    /// rest for the next: a still picture is not scaled again.
    fn forget_unused_fits(&mut self) {
        self.fitted.retain(|_, (_, _, used)| std::mem::take(used));
    }

    /// Lets go of what was made from programs that are no more.
    fn forget_old_programs(&mut self, current: &Arc<Frame>) {
        self.scaled.retain(|_, (from, _)| Arc::ptr_eq(from, current));
        let gone: Vec<_> = self.nv12.extract_if(|_, (from, _)| !Arc::ptr_eq(from, current)).collect();
        self.nv12_pool.extend(gone.into_iter().map(|(_, (_, n))| n));
        self.nv12_pool.truncate(8);
    }

    /// A retired NV12 picture nobody reads any more, else a fresh one.
    fn take_nv12(&mut self, w: usize, h: usize) -> Nv12 {
        let wanted = |a: &Arc<Nv12>| (a.w, a.h) == (w, h);
        let sizes: Vec<_> = self.nv12.keys().copied().collect();
        self.nv12_pool.retain(|a| wanted(a) || sizes.contains(&(a.w, a.h)));
        self.nv12_pool
            .iter()
            .position(|a| wanted(a) && Arc::strong_count(a) == 1)
            .and_then(|i| Arc::try_unwrap(self.nv12_pool.swap_remove(i)).ok())
            .unwrap_or_else(|| Nv12::new(w, h))
    }

    fn keep_nv12(&mut self, from: Arc<Frame>, n: Arc<Nv12>) {
        if let Some((_, old)) = self.nv12.insert((n.w, n.h), (from, n)) {
            self.nv12_pool.push(old);
        }
        self.nv12_pool.truncate(8);
    }

    /// Gives each Video Delay its source's finished picture for the tick
    /// stamped `at`, and shows on the delay's input what it gives back.
    fn run_delays(&mut self, c: &Ctx, at: u64) {
        let delays = &c.plan.delays;
        if delays.is_empty() && self.delays.is_empty() {
            return;
        }
        let (w, h, fps) = (c.plan.snap.w, c.plan.snap.h, c.plan.snap.fps);
        let period = clock::NS / fps.max(1) as u64;
        let mut let_go = Vec::new();
        self.delays.retain(|id, kept| {
            let open = delays.iter().any(|d| d.id == *id);
            if !open {
                kept.fit(0, 0, &mut let_go);
            }
            open
        });
        for run in delays {
            let shown = run.source.and_then(|s| self.picture(s, c, 0));
            let kept = self.delays.entry(run.id).or_default();
            kept.fit(w, h, &mut let_go);
            let out = kept.step(at, shown, delay::nanos(run.ms), period, run.pictures, &mut let_go);
            if let Some(rt) = c.rts.get(&run.id) {
                rt.show(out);
            }
        }
        delay::free_later(let_go);
    }

    /// Another project opened: its delays have numbers the last one's had,
    /// and must not show their pictures.
    fn follow_project(&mut self, project: u64) {
        if project != self.project {
            self.project = project;
            let mut let_go = Vec::new();
            self.delays.drain().for_each(|(_, mut kept)| kept.fit(0, 0, &mut let_go));
            delay::free_later(let_go);
        }
    }
}

mod cards;
mod fanout;
mod multiview;
mod render;
mod video_loop;

use cards::{CARD_BUDGET, CARD_RATE, Cards};
use multiview::multiview;

#[cfg(test)]
#[path = "../mixer_gpu_tests.rs"]
mod gpu_tests;

#[cfg(test)]
mod tests;
