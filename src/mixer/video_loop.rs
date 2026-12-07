use super::*;

impl Engine {
    pub(crate) fn video_loop(self: Arc<Self>) {
        let mut m = Mixer::default();
        let mut last = Instant::now();
        let mut pace = Pace::new(clock::now(), self.state.lock().unwrap().project.fps);
        let mut tick_n: u32 = 0;
        let mut window = Instant::now();
        let (mut ticks, mut composed) = (0u32, 0u32);
        let mut behind_for = 0u32;
        let mut timelines = Timelines::default();
        while !self.quit.load(Ordering::Relaxed) {
            let now = Instant::now();
            let dt = now.duration_since(last).as_secs_f32();
            last = now;
            let (watched, everything) = self.watched_by_outputs();
            let (plan, notes, moving) = {
                let mut s = self.state.lock().unwrap();
                s.advance(now, dt);
                let notes = std::mem::take(&mut s.notes);
                let moving: HashMap<u64, bool> = s
                    .project
                    .inputs
                    .iter()
                    .filter(|i| i.kind.is_live_feed() || i.kind.is_file_video())
                    .map(|i| (i.id, i.kind.is_live_feed()))
                    .collect();
                (s.plan(now, watched), notes, moving)
            };
            let fps = plan.snap.fps;
            pace.set_rate(fps);
            let rts: HashMap<u64, Arc<InputRt>> = self.rts.lock().unwrap().clone();
            for (id, rt) in &rts {
                rt.set_showing(everything || plan.showing.contains(id));
                // A file is expected to send pictures only while it plays,
                // and once it has opened: reading it from disk may take a while.
                let watched = moving.get(id).is_some_and(|&live| live || (rt.is_playing() && rt.seq() > 0));
                rt.watch_signal(watched);
            }
            self.carry_out(&notes, &rts);
            self.watch_timelines(&mut timelines, &plan.snap, &rts);
            self.playlist_tick(now);

            let wanted = self.use_gpu.load(Ordering::Relaxed);
            if let Some(now_using) = m.choose_painter(wanted, gpu::Painter::open_soon) {
                *self.compositor.lock().unwrap() = now_using;
            }
            // Decoders started from now on pipe what this compositor works on.
            m.tell_inputs(rts.values().cloned());
            let c = Ctx { plan: &plan, rts: &rts };
            let t0 = Instant::now();
            // Before composing, so a delay shown on air is of this very tick.
            m.follow_project(self.project_generation.load(Ordering::Acquire));
            m.run_delays(&c, pace.stamp());
            let started = self.compose(&mut m, &c);
            let compose_us = t0.elapsed().as_micros() as u64;
            self.update_preview(&mut m, &c);
            if started {
                let t1 = Instant::now();
                self.collect_program(&mut m, &c);
                composed += 1;
                let mix_us = compose_us + t1.elapsed().as_micros() as u64;
                self.stats.mix_us.store(mix_us, Ordering::Relaxed);
                self.ping();
            }
            self.show_program_to_guests(&rts);
            let card_interval = (fps / CARD_RATE).max(1);
            let refresh_all = tick_n.is_multiple_of(card_interval);
            self.update_routes(&mut m, &c, refresh_all);
            self.feed_outputs(&mut m, &c, pace.stamp());
            self.finish_ended();
            self.check_reconnects();
            self.update_thumbs(&mut m.cards, &c, card_interval as usize, CARD_BUDGET);
            tick_n = tick_n.wrapping_add(1);
            ticks += 1;
            if window.elapsed() >= Duration::from_secs(1) {
                self.stats.ticks_per_sec.store(ticks, Ordering::Relaxed);
                self.stats.composed_per_sec.store(composed, Ordering::Relaxed);
                // A moment of strain is normal, when something starts or a
                // file opens; lasting several seconds is worth saying.
                behind_for = if ticks + ticks / 10 < fps { behind_for + 1 } else { 0 };
                self.stats.struggling.store(behind_for >= 4, Ordering::Relaxed);
                (ticks, composed) = (0, 0);
                window = Instant::now();
                self.check_outputs();
                m.forget_closed(&plan.snap);
                timelines.forget_closed(&plan.snap);
            }

            self.stats.tick_times.record(now.elapsed());
            // A late tick gives up the ticks it overran: encoders repeat the
            // picture they have for those, as their sound goes on meanwhile.
            let step = pace.advance(clock::now(), 0);
            if step.wait.is_zero() {
                self.stats.late_ticks.fetch_add(1, Ordering::Relaxed);
            } else {
                thread::sleep(step.wait);
            }
        }
    }

    /// Inputs going somewhere other than the air, and whether a multiview
    /// shows every input at once.
    fn watched_by_outputs(&self) -> (Vec<u64>, bool) {
        let mut ids = Vec::new();
        let mut everything = false;
        let mut route = |r: &Route| match r {
            Route::Input(id) => ids.push(*id),
            Route::MultiView | Route::MultiView2 => everything = true,
            _ => {}
        };
        self.routes.lock().unwrap().iter().flatten().for_each(&mut route);
        self.srt.lock().unwrap().iter().for_each(|(r, _)| route(r));
        ids.extend(self.multi.lock().unwrap().iter().map(|(id, _)| *id));
        ids.extend(self.replay.lock().unwrap().cams.iter().map(|c| c.input));
        ids.extend(self.ending.lock().unwrap().list.iter().filter_map(|e| e.input));
        (ids, everything)
    }

    fn playlist_tick(&self, now: Instant) {
        let item = self.state.lock().unwrap().playlist_tick(now, |id| self.remaining_ms(id));
        self.start_playlist_item(item);
    }

    /// Moves to the next playlist item.
    pub fn playlist_step(&self) {
        let item = self.state.lock().unwrap().playlist_step(Instant::now(), |id| self.remaining_ms(id));
        self.start_playlist_item(item);
    }

    fn remaining_ms(&self, id: u64) -> u64 {
        self.rt(id).map_or(0, |r| r.remaining_ms())
    }

    /// A playlist item's input starts where the item says.
    fn start_playlist_item(&self, item: Option<PlaylistItem>) {
        if let Some(PlaylistItem { input, start_ms: Some(at), .. }) = item
            && let Some(rt) = self.rt(input)
        {
            rt.control(crate::sources::Transport::Seek(at));
        }
    }

    /// Returns true when a new picture is on its way. On the processor it is
    /// published at once; from the graphics card, by `collect_program`.
    fn compose(&self, m: &mut Mixer, c: &Ctx) -> bool {
        let key = ProgramKey::of(c);
        if m.last_program.as_ref() == Some(&key) {
            return false;
        }
        m.last_program = Some(key);

        if let Some(out) = m.compose_program(c, &self.nv12_sizes()) {
            self.publish_program(m, out, Vec::new());
        }
        true
    }
}
