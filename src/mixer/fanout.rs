use super::*;

impl Engine {
    /// Waits for the output picture coming back from the graphics card.
    pub(super) fn collect_program(&self, m: &mut Mixer, c: &Ctx) {
        if let Some((out, nv)) = m.collect_program(c) {
            self.publish_program(m, out, nv);
        }
    }

    /// The sizes the recordings and streams take the program as NV12 at, each
    /// once however many outputs are of it. One still ending counts: it is
    /// fed until its end, and the choice of NV12 was made when it started.
    pub(crate) fn nv12_sizes(&self) -> Vec<(usize, usize)> {
        let mut sizes = Vec::new();
        let recorders = self.recorders.lock().unwrap();
        let streamers = self.streamers.lock().unwrap();
        let ending = self.ending.lock().unwrap();
        let ended = ending.list.iter().map(|e| &e.encoder);
        for enc in recorders.iter().chain(streamers.iter()).chain(ended).filter(|e| e.takes_nv12()) {
            if !sizes.contains(&enc.size()) {
                sizes.push(enc.size());
            }
        }
        sizes
    }

    pub(super) fn publish_program(&self, m: &mut Mixer, out: Frame, nv: Vec<Nv12>) {
        let out = Arc::new(out);
        for nv in nv {
            m.keep_nv12(out.clone(), Arc::new(nv));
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
        match route {
            Route::Output => Some(self.program.lock().unwrap().clone()),
            Route::Preview => self.preview.lock().unwrap().clone(),
            Route::Input(id) => m.picture(id, c, 0),
            Route::MultiView => Some(Arc::new(multiview(m, c, false))),
            Route::MultiView2 => Some(Arc::new(multiview(m, c, true))),
        }
    }

    pub(super) fn update_routes(&self, m: &mut Mixer, c: &Ctx, refresh_multiview: bool) {
        let routes = *self.routes.lock().unwrap();
        let mut changed = false;
        for (n, route) in routes.iter().enumerate() {
            let Some(route) = *route else { continue };
            let multi = matches!(route, Route::MultiView | Route::MultiView2);
            if multi && !refresh_multiview {
                continue;
            }
            let frame = self.route_frame(route, m, c);
            let sig = frame.as_ref().map_or(0, |f| Arc::as_ptr(f) as u64);
            if sig != m.route_sig[n] {
                m.route_sig[n] = sig;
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
        m.forget_old_programs(&out);
        // Each output takes the program at its own size and rate: those of one
        // size share the picture, which was made once for them.
        let push = |m: &mut Mixer, enc: &Encoder| {
            if !enc.due() {
                return;
            }
            match enc.takes_nv12().then(|| m.nv12_at(&out, enc.size())).flatten() {
                Some(n) => enc.push_nv12(n, at),
                None => enc.push_video(m.frame_at(&out, enc.size()), at),
            }
        };
        self.recorders.lock().unwrap().iter().for_each(|e| push(m, e));
        self.streamers.lock().unwrap().iter().for_each(|e| push(m, e));
        for net in self.net.lock().unwrap().iter() {
            net.push_video(out.clone());
        }
        for (id, enc) in self.multi.lock().unwrap().iter() {
            if enc.due()
                && let Some(f) = m.picture(*id, c, 0)
            {
                enc.push_video(m.fit(f, enc.size()), at);
            }
        }
        let srt: Vec<Route> = self.srt.lock().unwrap().iter().map(|(r, _)| *r).collect();
        for (n, route) in srt.into_iter().enumerate() {
            if let Some(f) = self.route_frame(route, m, c)
                && let Some((_, enc)) = self.srt.lock().unwrap().get(n)
                && enc.due()
            {
                enc.push_video(m.fit(f, enc.size()), at);
            }
        }
        let cams: Vec<u64> = self.replay.lock().unwrap().cams.iter().map(|c| c.input).collect();
        for (n, id) in cams.into_iter().enumerate() {
            if let Some(f) = m.picture(id, c, 0)
                && let Some(cam) = self.replay.lock().unwrap().cams.get(n)
            {
                cam.encoder.push_video(f, at);
            }
        }
        // Last, after the lists a stopped recording leaves: see `Endings`.
        let inputs: Vec<u64> = self.ending.lock().unwrap().list.iter().filter_map(|e| e.input).collect();
        let pictures: Vec<(u64, Arc<Frame>)> =
            inputs.into_iter().filter_map(|id| m.picture(id, c, 0).map(|f| (id, f))).collect();
        for e in self.ending.lock().unwrap().list.iter() {
            let picture = match e.input {
                None => {
                    push(m, &e.encoder);
                    continue;
                }
                Some(id) => pictures.iter().find(|(i, _)| *i == id).map(|(_, f)| f),
            };
            if let Some(f) = picture
                && e.encoder.due()
            {
                e.encoder.push_video(m.fit(f.clone(), e.encoder.size()), at);
            }
        }
        m.forget_unused_fits();
    }

    /// Brings the input cards up to date, a few at a time. Each is a pass
    /// over a picture of the input, a few milliseconds at 1080p, so doing all
    /// of them on one tick made that tick late once enough inputs played: a
    /// round goes on over the ticks after it starts, each spending at most
    /// `budget` (one card at least). A round starts at least `interval` ticks
    /// after the last one started (`fps / 6`, so six a second) and only when
    /// the last one has ended: with `n` inputs and one card per tick a card
    /// is redone every `max(interval, n)` ticks, not every `interval`.
    pub(super) fn update_thumbs(&self, m: &mut Mixer, c: &Ctx, interval: usize, budget: Duration) {
        let order = &c.plan.snap.order;
        m.thumb_wait = m.thumb_wait.saturating_sub(1);
        if m.thumb_left == 0 && m.thumb_wait == 0 {
            m.thumb_left = order.len();
            m.thumb_wait = interval;
        }
        let start = Instant::now();
        let mut any = false;
        let mut first = true;
        while m.thumb_left > 0 && !order.is_empty() && (first || start.elapsed() < budget) {
            m.thumb_left -= 1;
            // Where the last round stopped, so every card gets its turn.
            let id = order[m.thumb_next % order.len()];
            m.thumb_next = (m.thumb_next + 1) % order.len();
            let sig = sig(id, c, 0);
            if m.thumb_sig.get(&id) == Some(&sig) {
                continue;
            }
            first = false;
            // Keeps the output's shape, wide or vertical.
            let (w, h) = (c.plan.snap.w, c.plan.snap.h);
            let th = (THUMB_W * h / w.max(1)).clamp(1, THUMB_H);
            let size = ((th * w / h.max(1)).max(1), th);
            if let Some(small) = m.small_picture(id, c, 0, size) {
                let stamp = self.thumb_clock.fetch_add(1, Ordering::Relaxed) + 1;
                self.thumbs.lock().unwrap().insert(id, (stamp, small));
                m.thumb_sig.insert(id, sig);
                any = true;
            }
        }
        if any {
            self.ping();
        }
    }
}
