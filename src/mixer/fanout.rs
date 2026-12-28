use super::*;
use crate::outputs::{Due, Feed, Made};

/// What the program and the inputs are made into for the outputs, once for
/// each picture and size however many ask, and what the screen routes were
/// last given.
#[derive(Default)]
pub(super) struct Fanout {
    /// The program in NV12 for the encoders, made once for each picture and
    /// each size asked: outputs of one size share it.
    pub(super) nv12: HashMap<(usize, usize), (Arc<Frame>, Arc<Nv12>)>,
    nv12_pool: Vec<Arc<Nv12>>,
    /// The program scaled for the outputs that are not made at its size,
    /// once for each picture and size.
    pub(super) scaled: HashMap<(usize, usize), (Arc<Frame>, Arc<Frame>)>,
    /// An input's picture scaled for an SRT, multi or ending encoder of
    /// another size, once for each picture and size, whichever outputs ask:
    /// the picture it came from (held, so that it is found by itself), the
    /// size, the scaled one, and whether this tick asked for it.
    pub(super) fitted: Vec<(Arc<Frame>, (usize, usize), Arc<Frame>, bool)>,
    /// What each route shows in this tick, made once however many screens and
    /// outputs show it.
    shown: Vec<(Route, Option<Arc<Frame>>)>,
    /// The multiviews as network outputs were last sent them, and whether this
    /// tick is one to redo them in.
    multiviews: Vec<(Route, Option<Arc<Frame>>)>,
    redo_multiviews: bool,
    /// Sent by a network output whose route shows nothing.
    black: Option<Arc<Frame>>,
    /// The picture each screen route was last given.
    routes: [Option<Arc<Frame>>; ROUTES],
    /// The encoders due a picture this tick, and the pictures made for them:
    /// kept to be filled again.
    due: Vec<Due>,
    made: Vec<(u64, Made)>,
}

impl Fanout {
    /// The program as NV12 at `size`, from the card when it came with the
    /// picture, else made here, once for each picture and size.
    pub(super) fn nv12_at(&mut self, out: &Arc<Frame>, size: (usize, usize)) -> Option<Arc<Nv12>> {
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
    pub(super) fn frame_at(&mut self, out: &Arc<Frame>, size: (usize, usize)) -> Arc<Frame> {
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
    pub(super) fn fit(&mut self, f: Arc<Frame>, size: (usize, usize)) -> Arc<Frame> {
        if (f.w, f.h) == size {
            return f;
        }
        if let Some(kept) = self.fitted.iter_mut().find(|(from, s, _, _)| *s == size && Arc::ptr_eq(from, &f))
        {
            kept.3 = true;
            return kept.2.clone();
        }
        let scaled = Arc::new(outsize::scale(&f, size.0, size.1));
        self.fitted.push((f, size, scaled.clone(), true));
        scaled
    }

    /// Black, opaque, the size of the project.
    fn black(&mut self, w: usize, h: usize) -> Arc<Frame> {
        self.black.take_if(|f| (f.w, f.h) != (w, h));
        self.black.get_or_insert_with(|| Arc::new(Frame::solid(w, h, [0, 0, 0]))).clone()
    }

    /// Lets go of the pictures nobody asked for in this tick, and readies the
    /// rest for the next: a still picture is not scaled again.
    pub(super) fn forget_unused_fits(&mut self) {
        self.fitted.retain_mut(|(_, _, _, used)| std::mem::take(used));
    }

    /// Lets go of what was made from programs that are no more.
    pub(super) fn forget_old_programs(&mut self, current: &Arc<Frame>) {
        self.scaled.retain(|_, (from, _)| Arc::ptr_eq(from, current));
        let gone: Vec<_> = self.nv12.extract_if(|_, (from, _)| !Arc::ptr_eq(from, current)).collect();
        self.nv12_pool.extend(gone.into_iter().map(|(_, (_, n))| n));
        self.nv12_pool.truncate(8);
    }

    /// A retired NV12 picture nobody reads any more, else a fresh one.
    pub(super) fn take_nv12(&mut self, w: usize, h: usize) -> Nv12 {
        let wanted = |a: &Arc<Nv12>| (a.w, a.h) == (w, h);
        let sizes: Vec<_> = self.nv12.keys().copied().collect();
        self.nv12_pool.retain(|a| wanted(a) || sizes.contains(&(a.w, a.h)));
        self.nv12_pool
            .iter()
            .position(|a| wanted(a) && Arc::strong_count(a) == 1)
            .and_then(|i| Arc::try_unwrap(self.nv12_pool.swap_remove(i)).ok())
            .unwrap_or_else(|| Nv12::new(w, h))
    }

    pub(super) fn keep_nv12(&mut self, from: Arc<Frame>, n: Arc<Nv12>) {
        if let Some((_, old)) = self.nv12.insert((n.w, n.h), (from, n)) {
            self.nv12_pool.push(old);
        }
        self.nv12_pool.truncate(8);
    }
}

impl Engine {
    /// Waits for the output picture coming back from the graphics card.
    pub(super) fn collect_program(&self, m: &mut Mixer, c: &Ctx) {
        if let Some((out, nv)) = m.collect_program(c) {
            self.publish_program(m, out, nv);
        }
    }

    pub(super) fn publish_program(&self, m: &mut Mixer, out: Frame, nv: Vec<Nv12>) {
        let out = Arc::new(out);
        for nv in nv {
            m.fanout.keep_nv12(out.clone(), Arc::new(nv));
        }
        let old = std::mem::replace(&mut *self.program.lock().unwrap(), out);
        m.pool.push(old);
        self.program_seq.fetch_add(1, Ordering::Release);
    }

    pub(super) fn update_preview(&self, m: &mut Mixer, c: &Ctx) {
        let sig = opt_sig(c.plan.preview, c);
        if sig == m.preview_sig {
            return;
        }
        m.preview_sig = sig;
        *self.preview.lock().unwrap() = c.plan.preview.and_then(|i| m.picture(i, c, 0));
        self.preview_seq.fetch_add(1, Ordering::Release);
        self.ping();
    }

    pub(super) fn route_frame(&self, route: Route, m: &mut Mixer, c: &Ctx) -> Option<Arc<Frame>> {
        if let Some((_, frame)) = m.fanout.shown.iter().find(|(r, _)| *r == route) {
            return frame.clone();
        }
        let frame = match route {
            Route::Output => Some(self.program.lock().unwrap().clone()),
            Route::Preview => self.preview.lock().unwrap().clone(),
            Route::Input(id) => m.picture(id, c, 0),
            Route::MultiView => Some(Arc::new(multiview(m, c, false))),
            Route::MultiView2 => Some(Arc::new(multiview(m, c, true))),
        };
        m.fanout.shown.push((route, frame.clone()));
        frame
    }

    /// Each network output's picture. One showing an empty Preview or an input
    /// with no picture sends black: a receiver would otherwise keep the last
    /// one, or take the source for lost. A multiview is redone as often as on
    /// a screen: composed for every picture, two of them hold up the show.
    fn feed_net_outputs(&self, m: &mut Mixer, c: &Ctx) {
        let routes = self.net_routes();
        if routes.is_empty() {
            m.fanout.black = None;
            m.fanout.multiviews.clear();
            return;
        }
        let (w, h) = (c.plan.snap.w, c.plan.snap.h);
        m.fanout.multiviews.retain(|(kept, _)| routes.iter().any(|(_, r)| r == kept));
        let mut made = Vec::with_capacity(routes.len());
        for (id, route) in routes {
            // Closed since this tick was planned: the next shows the program.
            if matches!(route, Route::Input(i) if !c.plan.snap.inputs.contains_key(&i)) {
                continue;
            }
            let kept = m.fanout.multiviews.iter().position(|(r, _)| *r == route);
            let frame = match kept {
                Some(n) if !m.fanout.redo_multiviews => m.fanout.multiviews[n].1.clone(),
                _ => self.route_frame(route, m, c),
            };
            if matches!(route, Route::MultiView | Route::MultiView2) {
                match kept {
                    Some(n) => m.fanout.multiviews[n].1.clone_from(&frame),
                    None => m.fanout.multiviews.push((route, frame.clone())),
                }
            }
            let picture = frame.unwrap_or_else(|| m.fanout.black(w, h));
            made.push((id, picture));
        }
        self.hand_net_pictures(made);
    }

    pub(super) fn update_routes(&self, m: &mut Mixer, c: &Ctx, refresh_multiview: bool) {
        m.fanout.redo_multiviews = refresh_multiview;
        let routes = *self.routes.lock().unwrap();
        let mut changed = false;
        for (n, route) in routes.iter().enumerate() {
            let Some(route) = *route else { continue };
            let multi = matches!(route, Route::MultiView | Route::MultiView2);
            if multi && !refresh_multiview {
                continue;
            }
            let frame = self.route_frame(route, m, c);
            let same = match (&frame, &m.fanout.routes[n]) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if !same {
                m.fanout.routes[n].clone_from(&frame);
                self.route_frames.lock().unwrap()[n] = frame;
                changed = true;
            }
        }
        if changed {
            self.route_seq.fetch_add(1, Ordering::Release);
            self.ping();
        }
    }

    /// `at` is the time on the shared clock this tick stands for: encoders
    /// place the picture by it, and replays find pictures by it.
    pub(super) fn feed_outputs(&self, m: &mut Mixer, c: &Ctx, at: u64) {
        let out = self.program.lock().unwrap().clone();
        m.fanout.forget_old_programs(&out);
        self.feed_net_outputs(m, c);
        // Which encoders are due, then their pictures, then all handed over:
        // each picture goes to the encoder it was made for, by its number,
        // whatever the lists did meanwhile.
        let mut due = std::mem::take(&mut m.fanout.due);
        self.outputs.due(&mut due);
        let mut made = std::mem::take(&mut m.fanout.made);
        for d in &due {
            // Each output takes the program at its own size and rate: those
            // of one size share the picture, which was made once for them.
            let picture = match d.feed {
                Feed::Program => match d.nv12.then(|| m.fanout.nv12_at(&out, d.size)).flatten() {
                    Some(n) => Made::Nv12(n),
                    None => Made::Rgba(m.fanout.frame_at(&out, d.size)),
                },
                Feed::Input(id) => match m.picture(id, c, 0) {
                    Some(f) => Made::Rgba(m.fanout.fit(f, d.size)),
                    None => continue,
                },
                Feed::Route(route) => match self.route_frame(route, m, c) {
                    Some(f) => Made::Rgba(m.fanout.fit(f, d.size)),
                    None => continue,
                },
            };
            made.push((d.id, picture));
        }
        self.outputs.hand_over(&mut made, at);
        (m.fanout.due, m.fanout.made) = (due, made);
        // The replay's cameras, found by their number as well.
        let cams: Vec<(u64, u64)> =
            self.replay.lock().unwrap().cams.iter().map(|c| (c.encoder.id(), c.input)).collect();
        for (id, input) in cams {
            if let Some(f) = m.picture(input, c, 0)
                && let Some(cam) = self.replay.lock().unwrap().cams.iter().find(|c| c.encoder.id() == id)
            {
                cam.encoder.push_video(f, at);
            }
        }
        m.fanout.forget_unused_fits();
        m.fanout.shown.clear();
    }
}
