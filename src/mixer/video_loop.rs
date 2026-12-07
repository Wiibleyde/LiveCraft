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
            self.watch_timelines(&mut m, &plan.snap, &rts);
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
            let refresh_all = tick_n.is_multiple_of((fps / 6).max(1));
            self.update_routes(&mut m, &c, refresh_all);
            self.feed_outputs(&mut m, &c, pace.stamp());
            self.finish_ended();
            self.check_reconnects();
            self.update_thumbs(&mut m, &c, (fps / 6).max(1) as usize, THUMB_BUDGET);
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

    fn carry_out(self: &Arc<Self>, notes: &[Note], rts: &HashMap<u64, Arc<InputRt>>) {
        for note in notes {
            match *note {
                Note::Trigger(id, event) => self.fire(id, event),
                Note::Play(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(crate::sources::Transport::Play);
                    }
                }
                Note::Pause(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(crate::sources::Transport::Pause);
                    }
                }
                Note::Restart(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(crate::sources::Transport::Seek(0));
                    }
                }
                Note::FirstItem(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(crate::sources::Transport::Select(0));
                    }
                }
            }
        }
    }

    /// Runs an input's triggers for an event, each after its own delay.
    pub(crate) fn fire(self: &Arc<Self>, id: u64, event: TriggerEvent) {
        let list: Vec<Trigger> = {
            let s = self.state.lock().unwrap();
            let Some(input) = s.input(id) else { return };
            input.triggers.iter().filter(|t| t.event == event).cloned().collect()
        };
        if list.is_empty() {
            return;
        }
        let engine = self.clone();
        // In list order, one after another, as tasks of the same event run.
        thread::spawn(move || {
            for t in list {
                thread::sleep(Duration::from_millis(t.delay_ms.min(30_000) as u64));
                let input = if t.input.is_empty() { id.to_string() } else { t.input.clone() };
                let given =
                    [("Input", &input), ("Value", &t.value)].into_iter().filter(|(_, v)| !v.is_empty());
                let (args, _) = crate::functions::Args::from_pairs(given);
                let _ = engine.call(&t.function, &args);
            }
        });
    }

    /// Fires the triggers that depend on playing position.
    fn watch_timelines(self: &Arc<Self>, m: &mut Mixer, snap: &Snapshot, rts: &HashMap<u64, Arc<InputRt>>) {
        for input in snap.inputs.values().filter(|i| !i.triggers.is_empty()) {
            let Some(rt) = rts.get(&input.id) else { continue };
            let done = rt.completions();
            let seen = m.completions.insert(input.id, done).unwrap_or(done);
            if done > seen {
                self.fire(input.id, TriggerEvent::OnCompletion);
                self.fire(input.id, TriggerEvent::OnCountdownCompleted);
            }
            let pos = rt.pos_ms();
            let dur = pos + rt.remaining_ms();
            let was = m.positions.insert(input.id, pos).unwrap_or(pos);
            for t in &input.triggers {
                let crossed = match t.event {
                    TriggerEvent::OnPlaybackTime | TriggerEvent::OnCountdownTime => {
                        was < t.time_ms && pos >= t.time_ms
                    }
                    TriggerEvent::OnPlaybackRemaining | TriggerEvent::OnCountdownRemaining => {
                        let edge = dur.saturating_sub(t.time_ms);
                        dur > 0 && was < edge && pos >= edge
                    }
                    _ => false,
                };
                if crossed {
                    self.fire(input.id, t.event);
                }
            }
        }
    }

    fn playlist_tick(self: &Arc<Self>, now: Instant) {
        let due = {
            let s = self.state.lock().unwrap();
            let manual = s.project.playlist.manual;
            s.playlist_on && !manual && s.playlist_next.is_none_or(|n| now >= n)
        };
        if due {
            self.playlist_step();
        }
    }

    /// Moves to the next playlist item.
    pub fn playlist_step(&self) {
        let mut s = self.state.lock().unwrap();
        let list = s.project.playlist.clone();
        if list.items.is_empty() {
            s.playlist_on = false;
            return;
        }
        if s.playlist_index >= list.items.len() {
            if !list.looped {
                s.playlist_on = false;
                s.playlist_index = 0;
                return;
            }
            s.playlist_index = 0;
        }
        if s.playlist_index == 0 && list.clear_overlays {
            s.all_overlays_off(Instant::now());
        }
        let item = list.items[s.playlist_index].clone();
        s.playlist_index += 1;
        if item.overlay {
            s.set_overlay(Instant::now(), 0, Some(item.input));
        } else {
            s.set_preview(item.input);
            s.run_transition(Instant::now(), item.trans, item.trans_ms);
        }
        let rt = self.rt(item.input);
        if let (Some(rt), Some(at)) = (&rt, item.start_ms) {
            rt.control(crate::sources::Transport::Seek(at));
        }
        let own = rt.map_or(0, |r| r.remaining_ms());
        let wait = if item.duration_ms > 0 { item.duration_ms } else { own.max(1000) };
        s.playlist_next = Some(Instant::now() + Duration::from_millis(wait));
    }

    /// Returns true when a new picture is on its way. On the processor it is
    /// published at once; from the graphics card, by `collect_program`.
    fn compose(&self, m: &mut Mixer, c: &Ctx) -> bool {
        let (w, h) = (c.plan.snap.w, c.plan.snap.h);
        let mut sig = DefaultHasher::new();
        c.plan.snap.version.hash(&mut sig);
        (w, h, c.plan.ftb.to_bits()).hash(&mut sig);
        match c.plan.base {
            Base::One(id) => opt_sig(id, c).hash(&mut sig),
            Base::Mix { from, to, t, .. } => {
                (opt_sig(from, c), opt_sig(to, c), t.to_bits()).hash(&mut sig);
            }
        }
        if let Some((id, _)) = c.plan.stinger {
            self::sig(id, c, 0).hash(&mut sig);
        }
        for o in &c.plan.overlays {
            (self::sig(o.id, c, 0), o.t.to_bits()).hash(&mut sig);
        }
        let sig = sig.finish();
        if sig == m.last_sig {
            return false;
        }
        m.last_sig = sig;

        if let Some(out) = m.compose_program(c, &self.nv12_sizes()) {
            self.publish_program(m, out, Vec::new());
        }
        true
    }
}
