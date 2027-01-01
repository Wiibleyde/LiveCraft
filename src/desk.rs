//! The desk's rules: what preview, program, the T-bar and the overlay channels
//! do in response to each action, including actions that land mid-transition.
//! Plain state with no threads, so every rule is testable on its own.

use crate::model::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const OVERLAYS: usize = 8;
const FTB_SECS: f32 = 1.0;

#[derive(Clone, Copy)]
pub struct Trans {
    pub from: Option<u64>,
    pub to: Option<u64>,
    pub kind: TransKind,
    pub started: Instant,
    pub ms: u32,
    /// Copied at the start, so editing it cannot move a running cut point.
    pub stinger: Option<StingerCfg>,
}

/// Things the state decided that need the running inputs to carry out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Note {
    Trigger(u64, TriggerEvent),
    Play(u64),
    Pause(u64),
    Restart(u64),
    /// Back to the first item of a list.
    FirstItem(u64),
}

#[derive(Clone, Copy)]
pub struct MixFade {
    pub from: Option<u64>,
    pub started: Instant,
    pub ms: u32,
}

/// A virtual set's camera on its way to its chosen preset.
#[derive(Clone, Copy)]
pub struct SetMove {
    pub from: SetView,
    pub started: Instant,
    pub ms: u32,
}

impl SetMove {
    fn progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.started).as_secs_f32() * 1000.0 / self.ms.max(1) as f32).min(1.0)
    }
}

/// An input's layers gliding from where they stood to a layout's places.
#[derive(Clone)]
pub struct LayerGlide {
    pub from: Vec<Layer>,
    pub started: Instant,
    pub ms: u32,
}

impl LayerGlide {
    fn progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.started).as_secs_f32() * 1000.0 / self.ms.max(1) as f32).min(1.0)
    }
}

/// `from` part way to `to`: place, crop and shape move, the rest is the layer's own.
fn layer_between(from: &Layer, to: &Layer, t: f32) -> Layer {
    let mut l = *to;
    l.placement = from.placement.lerp(to.placement, t);
    l.shape = from.shape.lerp(to.shape, t);
    for k in 0..4 {
        l.crop[k] = from.crop[k] + (to.crop[k] - from.crop[k]) * t;
    }
    l
}

/// The parts of the project the mixer reads, rebuilt only on change.
pub struct Snapshot {
    pub version: u64,
    pub inputs: HashMap<u64, Input>,
    pub order: Vec<u64>,
    pub w: usize,
    pub h: usize,
    pub fps: u32,
    pub multiviews: [MultiviewCfg; 2],
}

/// What closing an input removed, so Undo can put it all back.
pub struct Closed {
    pub at: usize,
    pub input: Input,
    pub layers: Vec<(u64, usize, Layer)>,
    pub overlays: Vec<usize>,
    pub playlist: Vec<(usize, PlaylistItem)>,
    pub was_preview: bool,
    pub was_program: bool,
    /// Video Delays that showed it.
    pub delays: Vec<u64>,
}

/// The show clock: time since the show started, which the operator can pause.
/// Plain data with the time passed in, so it can be tested without waiting.
/// It lives for the session only: a clock saved with a project would show a
/// stale time when the project is opened for the next show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShowClock {
    /// What had passed before the last start.
    before: Duration,
    /// When it last started, while it runs.
    since: Option<Instant>,
}

impl ShowClock {
    pub fn running(&self) -> bool {
        self.since.is_some()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |t| now.saturating_duration_since(t))
    }

    /// Starts, or resumes after a pause. Does nothing when it already runs.
    pub fn start(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    pub fn pause(&mut self, now: Instant) {
        self.before = self.elapsed(now);
        self.since = None;
    }

    pub fn toggle(&mut self, now: Instant) {
        if self.running() {
            self.pause(now);
        } else {
            self.start(now);
        }
    }

    /// Back to 00:00:00 and stopped, ready for the next show.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub struct State {
    pub project: Project,
    pub clock: ShowClock,
    /// The line the Production Clock inputs show the presenter under the
    /// clock. Like the show clock, it lasts for the session only.
    pub clock_message: String,
    pub trans: Option<Trans>,
    /// Hand-held transition position, 0..1, while the T-bar is off its rest.
    pub tbar: f32,
    pub overlay_shown: [Option<u64>; OVERLAYS],
    pub overlay_t: [f32; OVERLAYS],
    pub overlay_since: [Option<Instant>; OVERLAYS],
    pub solo: HashSet<u64>,
    pub ftb: bool,
    pub ftb_level: f32,
    pub inputs_paused: bool,
    pub playlist_on: bool,
    pub playlist_index: usize,
    pub playlist_next: Option<Instant>,
    pub mix_fades: HashMap<u64, MixFade>,
    pub set_moves: HashMap<u64, SetMove>,
    pub layer_glides: HashMap<u64, LayerGlide>,
    pub undo: Option<Closed>,
    /// Inputs that Pause Inputs stopped, the ones to start again.
    pub paused_by_desk: Vec<u64>,
    pub padlock: bool,
    pub notes: Vec<Note>,
    /// Bumped by every change that can alter the picture.
    pub version: u64,
    snapshot: Option<Arc<Snapshot>>,
}

impl State {
    pub fn new(project: Project, now: Instant) -> Self {
        let shown = project.overlays;
        let t = shown.map(|o| if o.is_some() { 1.0 } else { 0.0 });
        Self {
            project,
            clock: ShowClock::default(),
            clock_message: String::new(),
            trans: None,
            tbar: 0.0,
            overlay_shown: shown,
            overlay_t: t,
            overlay_since: shown.map(|o| o.map(|_| now)),
            solo: HashSet::new(),
            ftb: false,
            ftb_level: 0.0,
            inputs_paused: false,
            playlist_on: false,
            playlist_index: 0,
            playlist_next: None,
            mix_fades: HashMap::new(),
            set_moves: HashMap::new(),
            layer_glides: HashMap::new(),
            undo: None,
            paused_by_desk: Vec::new(),
            padlock: false,
            notes: Vec::new(),
            version: 1,
            snapshot: None,
        }
    }

    pub fn input(&self, id: u64) -> Option<&Input> {
        self.project.inputs.iter().find(|i| i.id == id)
    }

    pub fn input_mut(&mut self, id: u64) -> Option<&mut Input> {
        self.version += 1;
        self.project.inputs.iter_mut().find(|i| i.id == id)
    }

    /// The stream keys of the project, trimmed as they are sent, and the SRT
    /// passphrases and stream ids, for hiding them wherever a text may hold
    /// one (`outputs::mask_keys`).
    pub fn stream_keys(&self) -> Vec<String> {
        let streams = self.project.streams.iter().flat_map(StreamCfg::secrets);
        streams.chain(self.project.srt.iter().flat_map(|o| crate::srt::secrets(&o.url))).collect()
    }

    /// For sound-only changes: the picture has nothing to redo.
    pub fn audio_mut(&mut self, id: u64) -> Option<&mut AudioCfg> {
        self.project.inputs.iter_mut().find(|i| i.id == id).map(|i| &mut i.audio)
    }

    pub fn snapshot(&mut self) -> Arc<Snapshot> {
        if let Some(s) = &self.snapshot
            && s.version == self.version
        {
            return s.clone();
        }
        let p = &self.project;
        let snap = Arc::new(Snapshot {
            version: self.version,
            inputs: p.inputs.iter().map(|i| (i.id, i.clone())).collect(),
            order: p.inputs.iter().map(|i| i.id).collect(),
            w: p.out_w,
            h: p.out_h,
            fps: p.fps,
            multiviews: p.multiviews.clone(),
        });
        self.snapshot = Some(snap.clone());
        snap
    }

    /// What appearing on air asks of an input and everything shown inside it.
    /// Only files have a timeline to start; a countdown waits for its own
    /// Start. `before` is what was already on air, which must not jump back.
    fn note_arriving(&mut self, id: u64, before: &HashSet<u64>) {
        for member in self.with_layers(HashSet::from([id])) {
            let Some(i) = self.input(member).filter(|i| i.kind.has_timeline()) else { continue };
            let first = matches!(i.kind, Kind::List { auto_first: true, .. });
            let (restart, play) = (i.auto_restart, i.auto_play);
            if !before.contains(&member) {
                if first {
                    self.notes.push(Note::FirstItem(member));
                } else if restart {
                    self.notes.push(Note::Restart(member));
                }
            }
            if play {
                self.notes.push(Note::Play(member));
            }
        }
    }

    /// What leaving the air asks, unless it is still shown somewhere else.
    fn note_leaving(&mut self, id: u64) {
        let on_air = self.on_air();
        for member in self.with_layers(HashSet::from([id])) {
            if on_air.contains(&member) {
                continue;
            }
            let pause = self.input(member).is_some_and(|i| i.auto_pause && i.kind.has_timeline());
            if pause {
                self.notes.push(Note::Pause(member));
            }
        }
    }

    fn note_going_on(&mut self, id: Option<u64>, before: &HashSet<u64>) {
        let Some(id) = id else { return };
        self.notes.push(Note::Trigger(id, TriggerEvent::OnTransitionIn));
        self.note_arriving(id, before);
    }

    fn note_going_off(&mut self, id: Option<u64>) {
        let Some(id) = id else { return };
        self.notes.push(Note::Trigger(id, TriggerEvent::OnTransitionOut));
        self.note_leaving(id);
    }

    /// Everything on air after a project opens starts as it would by hand.
    pub fn note_project_on_air(&mut self) {
        let before = HashSet::new();
        let mut ids: Vec<u64> = self.project.overlays.iter().flatten().copied().collect();
        ids.extend(self.project.program);
        for id in ids {
            self.note_arriving(id, &before);
        }
    }

    /// Program takes `to`. Preview takes the old program, unless the operator
    /// has already chosen something else there meanwhile.
    fn land(&mut self, from: Option<u64>, to: Option<u64>) {
        self.project.program = to;
        if self.project.preview == to {
            self.project.preview = from;
        }
        self.note_going_off(from);
        self.version += 1;
    }

    fn finish_transition(&mut self, tr: Trans) {
        self.trans = None;
        self.land(tr.from, tr.to);
        if let Some(id) = tr.stinger.and_then(|s| s.input) {
            self.note_leaving(id);
        }
    }

    /// Swaps preview and program, as a switcher does. During a transition it
    /// finishes that transition at once.
    pub fn cut(&mut self) {
        if let Some(tr) = self.trans {
            self.finish_transition(tr);
            return;
        }
        let (from, to) = (self.project.program, self.project.preview);
        if self.tbar > 0.0 {
            self.tbar = 0.0;
            self.land(from, to);
            return;
        }
        if to.is_none() {
            return;
        }
        let before = self.on_air();
        self.project.program = to;
        self.project.preview = from;
        self.note_going_on(to, &before);
        self.note_going_off(from);
        self.version += 1;
    }

    /// Straight to air, leaving the preview where it is.
    pub fn cut_to(&mut self, id: u64) {
        if let Some(tr) = self.trans {
            self.finish_transition(tr);
        }
        self.drop_tbar();
        let from = self.project.program;
        if from == Some(id) {
            return;
        }
        let before = self.on_air();
        self.project.program = Some(id);
        self.note_going_on(Some(id), &before);
        self.note_going_off(from);
        self.version += 1;
    }

    /// Lets go of a half-made T-bar move: its target leaves the air again.
    fn drop_tbar(&mut self) {
        if self.tbar > 0.0 {
            self.tbar = 0.0;
            let target = self.project.preview;
            self.note_going_off(target);
            self.version += 1;
        }
    }

    pub fn run_transition(&mut self, now: Instant, kind: TransKind, ms: u32) {
        if kind == TransKind::Cut {
            self.cut();
            return;
        }
        if self.trans.is_some() || self.project.preview.is_none() {
            return;
        }
        let stinger = match kind {
            TransKind::Stinger(n) => Some(self.project.stingers[n]),
            _ => None,
        };
        let ms = stinger.map_or(ms, |s| s.duration_ms).max(1);
        let (from, to) = (self.project.program, self.project.preview);
        // A T-bar part way along hands over from where it stands.
        let already = Duration::from_secs_f32(self.tbar * ms as f32 / 1000.0);
        let held = self.tbar > 0.0;
        self.tbar = 0.0;
        let before = self.on_air();
        let started = now.checked_sub(already).unwrap_or(now);
        self.trans = Some(Trans { from, to, kind, started, ms, stinger });
        if !held {
            self.note_going_on(to, &before);
        }
        if let Some(id) = stinger.and_then(|s| s.input) {
            self.notes.push(Note::Restart(id));
            self.notes.push(Note::Play(id));
        }
        self.version += 1;
    }

    /// Runs one of the four transition buttons.
    pub fn auto(&mut self, now: Instant, slot: usize) {
        let t = self.project.trans[slot];
        self.run_transition(now, t.kind, t.ms);
    }

    pub fn quick_play_preview(&mut self, now: Instant) {
        let t = self.project.quick_play;
        self.run_transition(now, t.kind, t.ms);
    }

    /// Sends one given input to air. If another transition is running it is
    /// finished first, so this request is not lost.
    pub fn take_to_air(&mut self, now: Instant, id: u64, kind: TransKind, ms: u32) {
        if let Some(tr) = self.trans {
            if tr.to == Some(id) {
                return;
            }
            self.finish_transition(tr);
        }
        if self.project.program == Some(id) {
            return;
        }
        self.drop_tbar();
        self.project.preview = Some(id);
        self.version += 1;
        self.run_transition(now, kind, ms);
    }

    pub fn quick_play(&mut self, now: Instant, id: u64) {
        let t = self.project.quick_play;
        self.take_to_air(now, id, t.kind, t.ms);
    }

    pub fn set_preview(&mut self, id: u64) {
        // A T-bar in mid-travel is showing the preview on air.
        if self.tbar > 0.0 {
            return;
        }
        self.project.preview = Some(id);
        self.version += 1;
    }

    /// The T-bar drives the first transition button.
    pub fn set_tbar(&mut self, t: f32) {
        if self.trans.is_some() || self.project.preview.is_none() {
            return;
        }
        let was = self.tbar;
        let target = self.project.preview;
        if was == 0.0 && t > 0.0 {
            let before = self.on_air();
            self.note_going_on(target, &before);
        }
        if t >= 0.995 {
            self.tbar = 0.0;
            self.land(self.project.program, target);
            return;
        }
        self.tbar = t.max(0.0);
        if was > 0.0 && self.tbar == 0.0 {
            self.note_going_off(target);
        }
        self.version += 1;
    }

    pub fn toggle_overlay(&mut self, now: Instant, slot: usize, id: u64) {
        let on = self.project.overlays[slot] == Some(id);
        self.set_overlay(now, slot, if on { None } else { Some(id) });
    }

    pub fn set_overlay(&mut self, now: Instant, slot: usize, id: Option<u64>) {
        let old = self.project.overlays[slot];
        if old == id {
            return;
        }
        let before = self.on_air();
        self.project.overlays[slot] = id;
        self.overlay_since[slot] = id.map(|_| now);
        if let Some(old) = old {
            self.project.overlay_last[slot] = Some(old);
            self.notes.push(Note::Trigger(old, TriggerEvent::OnOverlayOut));
        }
        if let Some(new) = id {
            self.project.overlay_last[slot] = Some(new);
            self.notes.push(Note::Trigger(new, TriggerEvent::OnOverlayIn));
            self.note_arriving(new, &before);
        }
        self.version += 1;
    }

    /// The channel button: off if on, else back with what it last showed.
    /// A channel that never held anything takes the input in Preview.
    pub fn overlay_button(&mut self, now: Instant, slot: usize) {
        if self.project.overlays[slot].is_some() {
            self.set_overlay(now, slot, None);
        } else {
            let last = self.project.overlay_last[slot].filter(|id| self.input(*id).is_some());
            self.set_overlay(now, slot, last.or(self.project.preview));
        }
    }

    pub fn all_overlays_off(&mut self, now: Instant) {
        for slot in 0..OVERLAYS {
            if self.project.overlays[slot].is_some() {
                self.set_overlay(now, slot, None);
            }
        }
    }

    /// Moves the playlist on by itself once its item is over at `now`: see
    /// `playlist_step`.
    pub fn playlist_tick(&mut self, now: Instant, remaining_ms: impl Fn(u64) -> u64) -> Option<PlaylistItem> {
        let due =
            self.playlist_on && !self.project.playlist.manual && self.playlist_next.is_none_or(|n| now >= n);
        if due { self.playlist_step(now, remaining_ms) } else { None }
    }

    /// Shows the playlist's next item, by its transition or on overlay 1, and
    /// times the one after: its own duration, else what `remaining_ms` says
    /// its input has left to play, a second at least. Gives the item shown,
    /// whose input starts where it says; `None` once the list is empty or,
    /// unless it loops, ended.
    pub fn playlist_step(&mut self, now: Instant, remaining_ms: impl Fn(u64) -> u64) -> Option<PlaylistItem> {
        let list = &self.project.playlist;
        if list.items.is_empty() {
            self.playlist_on = false;
            return None;
        }
        if self.playlist_index >= list.items.len() {
            if !list.looped {
                self.playlist_on = false;
                self.playlist_index = 0;
                return None;
            }
            self.playlist_index = 0;
        }
        if self.playlist_index == 0 && list.clear_overlays {
            self.all_overlays_off(now);
        }
        let item = self.project.playlist.items[self.playlist_index].clone();
        self.playlist_index += 1;
        if item.overlay {
            self.set_overlay(now, 0, Some(item.input));
        } else {
            self.set_preview(item.input);
            self.run_transition(now, item.trans, item.trans_ms);
        }
        let wait = if item.duration_ms > 0 { item.duration_ms } else { remaining_ms(item.input).max(1000) };
        self.playlist_next = Some(now + Duration::from_millis(wait));
        Some(item)
    }

    pub fn advance(&mut self, now: Instant, dt: f32) {
        if let Some(tr) = self.trans
            && now.saturating_duration_since(tr.started).as_millis() as u32 >= tr.ms
        {
            self.finish_transition(tr);
        }
        for i in 0..OVERLAYS {
            let target = self.project.overlays[i];
            let cfg = self.project.overlay_cfg[i];
            let step =
                if cfg.effect == TransKind::Cut { 1.0 } else { dt * 1000.0 / cfg.effect_ms.max(1) as f32 };
            if self.overlay_shown[i] == target {
                if target.is_some() && self.overlay_t[i] < 1.0 {
                    self.overlay_t[i] = (self.overlay_t[i] + step).min(1.0);
                }
            } else if self.overlay_t[i] > 0.0 {
                self.overlay_t[i] = (self.overlay_t[i] - step).max(0.0);
            } else {
                // Only now is the old input really off the screen.
                let old = std::mem::replace(&mut self.overlay_shown[i], target);
                if let Some(old) = old {
                    self.note_leaving(old);
                }
            }
            if let (Some(since), true) = (self.overlay_since[i], cfg.duration_ms > 0)
                && now.saturating_duration_since(since).as_millis() as u32 >= cfg.duration_ms
            {
                self.set_overlay(now, i, None);
            }
        }
        let dark = if self.ftb { 1.0 } else { 0.0 };
        let step = dt / FTB_SECS;
        self.ftb_level = if self.ftb_level < dark {
            (self.ftb_level + step).min(dark)
        } else {
            (self.ftb_level - step).max(dark)
        };
        self.finish_mix_fades(now);
        // The resting view is the chosen preset itself, so nothing else
        // needs to change when a move ends.
        self.set_moves.retain(|_, m| m.progress(now) < 1.0);
        self.layer_glides.retain(|_, g| g.progress(now) < 1.0);
    }

    fn finish_mix_fades(&mut self, now: Instant) {
        let done: Vec<u64> = self
            .mix_fades
            .iter()
            .filter(|(_, f)| now.saturating_duration_since(f.started).as_millis() as u32 >= f.ms)
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            self.mix_fades.remove(&id);
            self.version += 1;
        }
    }

    /// Swaps a Mix input's two pictures, instantly or fading.
    pub fn mix_switch(&mut self, now: Instant, id: u64, fade: bool) {
        let Some(input) = self.input_mut(id) else { return };
        let Kind::Mix { preview, output, ms } = &mut input.kind else { return };
        let from = *output;
        std::mem::swap(preview, output);
        let ms = *ms;
        if fade {
            self.mix_fades.insert(id, MixFade { from, started: now, ms: ms.max(1) });
        } else {
            self.mix_fades.remove(&id);
        }
    }

    /// Sends a virtual set's camera to one of its presets, from wherever it
    /// stands now, even part way through another move. `ms` replaces the
    /// set's own move time.
    pub fn set_camera(&mut self, id: u64, n: usize, ms: Option<u32>, now: Instant) -> bool {
        let from = self.set_view(id, now);
        let Some(input) = self.input_mut(id) else { return false };
        let Kind::VirtualSet { cameras, camera, move_ms, .. } = &mut input.kind else { return false };
        let Some(to) = cameras.get(n).map(|c| c.view.clamped()) else { return false };
        *camera = n;
        let ms = ms.unwrap_or(*move_ms);
        match from {
            Some(from) if ms > 0 && from != to => {
                self.set_moves.insert(id, SetMove { from, started: now, ms });
            }
            _ => {
                self.set_moves.remove(&id);
            }
        }
        true
    }

    /// Where a virtual set's camera looks at `now`.
    pub fn set_view(&self, id: u64, now: Instant) -> Option<SetView> {
        let target = crate::sets::resting_view(&self.input(id)?.kind)?;
        Some(match self.set_moves.get(&id) {
            Some(m) => m.from.toward(target, m.progress(now)),
            None => target,
        })
    }

    /// Moves an input's layers to a layout's places, the first layer to the
    /// first place and so on; the pictures in them stay. Over `ms` they glide
    /// there from where they stand, even part way through another glide.
    pub fn apply_layout(&mut self, id: u64, layout: &LayerTemplate, ms: u32, now: Instant) -> bool {
        let Some(from) = self.layer_view(id, now) else { return false };
        let Some(input) = self.input_mut(id) else { return false };
        for (l, place) in input.layers.iter_mut().zip(&layout.layers) {
            l.placement = place.placement;
            l.crop = place.crop;
            l.border = place.border;
            l.shape = place.shape;
        }
        let moved = input.layers != from;
        if ms > 0 && moved {
            self.layer_glides.insert(id, LayerGlide { from, started: now, ms });
        } else {
            self.layer_glides.remove(&id);
        }
        true
    }

    /// An input's layers as they stand at `now`.
    pub fn layer_view(&self, id: u64, now: Instant) -> Option<Vec<Layer>> {
        let layers = &self.input(id)?.layers;
        let Some(g) = self.layer_glides.get(&id) else { return Some(layers.clone()) };
        let p = g.progress(now);
        let t = p * p * (3.0 - 2.0 * p);
        // A layer added, removed or moved since the glide started rests where it is.
        let start = |n: usize, l: &Layer| g.from.get(n).filter(|f| f.input == l.input);
        Some(
            layers
                .iter()
                .enumerate()
                .map(|(n, l)| start(n, l).map_or(*l, |f| layer_between(f, l, t)))
                .collect(),
        )
    }

    pub fn on_air(&self) -> HashSet<u64> {
        let mut set: HashSet<u64> = self.overlay_shown.iter().flatten().copied().collect();
        set.extend(self.project.overlays.iter().flatten());
        set.extend(self.project.program);
        if let Some(tr) = self.trans {
            set.extend(tr.from);
            set.extend(tr.to);
            set.extend(tr.stinger.and_then(|s| s.input));
        }
        if self.tbar > 0.0 {
            set.extend(self.project.preview);
        }
        self.with_layers(set)
    }

    /// Adds whatever the inputs in `set` show, however deep. A Video Delay
    /// shows its source later, not now: that source is not on air with it.
    pub fn with_layers(&self, set: HashSet<u64>) -> HashSet<u64> {
        shown_by(set, Reach::Now, |id| self.input(id))
    }

    /// The sources of every Video Delay: a delay records whether anyone
    /// watches it or not, so its source is always being watched, with all
    /// its picture is made of, a key's fill too: a page used as fill off
    /// air would otherwise send a picture or two a second, and the delay
    /// would record that.
    pub fn delay_sources(&self) -> HashSet<u64> {
        let sources = self.project.inputs.iter().filter_map(|i| match i.kind {
            Kind::VideoDelay { source, .. } => source,
            _ => None,
        });
        shown_by(sources.collect(), Reach::Composed, |id| self.input(id))
    }

    /// Points a Video Delay at another input, or at nothing. An input that
    /// would bring the delay back into its own picture is refused.
    pub fn set_delay_source(&mut self, id: u64, source: Option<u64>) -> Result<(), String> {
        if let Some(s) = source
            && (self.input(s).is_none() || delay_loops(id, s, |i| self.input(i)))
        {
            return Err(t!("functions.delay_loops").into());
        }
        let Some(Kind::VideoDelay { source: slot, .. }) = self.input_mut(id).map(|i| &mut i.kind) else {
            return Err(t!("functions.not_a_delay").into());
        };
        // The same source again asks nothing more: what it holds stays.
        if std::mem::replace(slot, source) != source {
            self.fit_delay(id);
        }
        Ok(())
    }

    /// Holds Video Delay `id`, once it has a source, to the memory the other
    /// delays leave: one given a source, or a source back, must not take what
    /// delays already on air keep, nor make them drop pictures. Only for a
    /// delay that asks for more: one left as it was keeps its time, even
    /// past what is left, as a file or a larger format can leave it.
    pub fn fit_delay(&mut self, id: u64) {
        let p = &self.project;
        let room = crate::delay::room_ms(&listed_delays(&p.inputs), id, p.out_w, p.out_h, p.fps);
        let delay = self.project.inputs.iter_mut().find(|i| i.id == id).map(|i| &mut i.kind);
        if let Some(Kind::VideoDelay { source: Some(_), ms }) = delay
            && *ms > room
        {
            *ms = room;
            self.version += 1;
        }
    }

    /// Sets how late a Video Delay shows its source, held to the memory the
    /// other delays leave at the project's size and frame rate. Returns what
    /// was set.
    pub fn set_delay_ms(&mut self, id: u64, ms: u32) -> Result<u32, String> {
        let p = &self.project;
        let ms = ms.min(crate::delay::room_ms(&listed_delays(&p.inputs), id, p.out_w, p.out_h, p.fps));
        let Some(Kind::VideoDelay { ms: slot, .. }) = self.input_mut(id).map(|i| &mut i.kind) else {
            return Err(t!("functions.not_a_delay").into());
        };
        *slot = ms;
        Ok(ms)
    }

    pub fn close_input(&mut self, id: u64) {
        let Some(at) = self.project.inputs.iter().position(|i| i.id == id) else { return };
        let input = self.project.inputs.remove(at);
        let p = &mut self.project;
        let mut closed = Closed {
            at,
            input,
            layers: Vec::new(),
            overlays: Vec::new(),
            playlist: Vec::new(),
            was_preview: p.preview == Some(id),
            was_program: p.program == Some(id),
            delays: Vec::new(),
        };
        if closed.was_preview {
            p.preview = None;
        }
        if closed.was_program {
            p.program = None;
        }
        for (slot, o) in p.overlays.iter_mut().enumerate() {
            if *o == Some(id) {
                *o = None;
                closed.overlays.push(slot);
            }
        }
        // Nothing may keep pointing at an input that no longer exists: every
        // link to it goes.
        let forget = |v: &mut Option<u64>| {
            if *v == Some(id) {
                *v = None;
            }
        };
        for i in &mut p.inputs {
            for (n, l) in i.layers.iter().enumerate().filter(|(_, l)| l.input == id) {
                closed.layers.push((i.id, n, *l));
            }
            i.layers.retain(|l| l.input != id);
            let owner = i.id;
            i.links_mut(|link, v| {
                // What a delay holds still plays out, then it shows nothing.
                if link == Link::DelaySource && *v == Some(id) {
                    closed.delays.push(owner);
                }
                forget(v);
            });
        }
        p.stingers.iter_mut().for_each(|s| forget(&mut s.input));
        for route in &mut p.fullscreen_route {
            if *route == Route::Input(id) {
                *route = Route::Output;
            }
        }
        for s in &mut p.srt {
            if s.route == Route::Input(id) {
                s.route = Route::Output;
            }
        }
        p.net_outs.iter_mut().for_each(|o| o.forget_input(id));
        let mut index = 0;
        let mut removed_before = 0;
        p.playlist.items.retain(|item| {
            let keep = item.input != id;
            if !keep {
                closed.playlist.push((index, item.clone()));
                if index < self.playlist_index {
                    removed_before += 1;
                }
            }
            index += 1;
            keep
        });
        self.playlist_index -= removed_before;
        if let Some(tr) = &mut self.trans {
            forget(&mut tr.from);
            forget(&mut tr.to);
            if let Some(s) = &mut tr.stinger {
                forget(&mut s.input);
            }
        }
        self.mix_fades.remove(&id);
        self.set_moves.remove(&id);
        self.layer_glides.remove(&id);
        self.undo = Some(closed);
        self.solo.remove(&id);
        self.version += 1;
    }

    /// Puts a closed input back in every place it was. A Video Delay that
    /// would show itself through it, as edits since the close can make it,
    /// is left showing nothing instead; their names are returned.
    pub fn restore(&mut self, now: Instant, closed: Closed) -> Vec<String> {
        let looping = self.looping_delays();
        let input = closed.input;
        let id = input.id;
        let at = closed.at.min(self.project.inputs.len());
        self.project.inputs.insert(at, input);
        // A delay brought back keeps its source: it takes only what the
        // delays given memory since its close leave.
        self.fit_delay(id);
        for (owner, n, layer) in closed.layers {
            if let Some(i) = self.input_mut(owner) {
                let n = n.min(i.layers.len());
                i.layers.insert(n, layer);
            }
        }
        for (n, item) in closed.playlist {
            let n = n.min(self.project.playlist.items.len());
            self.project.playlist.items.insert(n, item);
        }
        for slot in closed.overlays {
            if self.project.overlays[slot].is_none() {
                self.set_overlay(now, slot, Some(id));
            }
        }
        if closed.was_preview && self.project.preview.is_none() {
            self.project.preview = Some(id);
        }
        if closed.was_program && self.project.program.is_none() {
            let before = self.on_air();
            self.project.program = Some(id);
            self.note_arriving(id, &before);
        }
        for delay in closed.delays {
            if let Some(Kind::VideoDelay { source: source @ None, .. }) =
                self.input_mut(delay).map(|i| &mut i.kind)
            {
                *source = Some(id);
                self.fit_delay(delay);
            }
        }
        let mut unlinked = Vec::new();
        for delay in self.looping_delays().difference(&looping) {
            if let Some(i) = self.input_mut(*delay) {
                if let Kind::VideoDelay { source, .. } = &mut i.kind {
                    *source = None;
                }
                unlinked.push(i.name.clone());
            }
        }
        self.version += 1;
        unlinked
    }

    /// The Video Delays that can show themselves now.
    fn looping_delays(&self) -> HashSet<u64> {
        looping_delays(self.project.inputs.iter(), |id| self.input(id))
    }

    /// Puts an edited input in place of its former self, unless the edit lets
    /// a Video Delay show itself: through a new layer, a key's fill, a Mix's
    /// picture, a set's backdrop or desk. Then nothing changes, and the reason
    /// is returned.
    pub fn put_input(&mut self, next: Input) -> Result<(), String> {
        let id = next.id;
        let find = |i: u64| if i == id { Some(&next) } else { self.input(i) };
        let after =
            looping_delays(self.project.inputs.iter().map(|i| if i.id == id { &next } else { i }), find);
        if let Some(delay) = after.difference(&self.looping_delays()).next() {
            let name = find(*delay).map_or(String::new(), |i| i.name.clone());
            return Err(t!("functions.edit_loops", name = name));
        }
        // A delay given another source or more time takes only what is left;
        // renamed or keyed, it keeps what it holds.
        let asks_more = match (self.input(id).map(|i| &i.kind), &next.kind) {
            (Some(Kind::VideoDelay { source: was, ms: had }), Kind::VideoDelay { source, ms }) => {
                source != was || ms > had
            }
            _ => true,
        };
        if let Some(slot) = self.input_mut(id) {
            *slot = next;
        }
        if asks_more {
            self.fit_delay(id);
        }
        Ok(())
    }
}

/// The Video Delays among `inputs` that can show themselves.
fn looping_delays<'a>(
    inputs: impl Iterator<Item = &'a Input>,
    find: impl Fn(u64) -> Option<&'a Input> + Copy,
) -> HashSet<u64> {
    inputs
        .filter_map(|i| match i.kind {
            Kind::VideoDelay { source: Some(s), .. } => delay_loops(i.id, s, find).then_some(i.id),
            _ => None,
        })
        .collect()
}

/// Whether `owner` showing `target`, as a layer, a key's fill, a Mix's
/// picture or a set's backdrop or desk, would let a Video Delay show itself:
/// for the lists to leave out.
pub fn link_loops(inputs: &[Input], owner: u64, target: u64) -> bool {
    let find = |id: u64| inputs.iter().find(|i| i.id == id);
    let mut from_target: Option<HashSet<u64>> = None;
    for i in inputs {
        let Kind::VideoDelay { source: Some(s), .. } = i.kind else { continue };
        let reached = from_target.get_or_insert_with(|| shown_by(HashSet::from([target]), Reach::Ever, find));
        if reached.contains(&i.id) && shown_by(HashSet::from([s]), Reach::Ever, find).contains(&owner) {
            return true;
        }
    }
    false
}

/// The Video Delays of a project in its order, as (input, source, time).
pub fn listed_delays(inputs: &[Input]) -> Vec<(u64, Option<u64>, u32)> {
    inputs
        .iter()
        .filter_map(|i| match i.kind {
            Kind::VideoDelay { source, ms } => Some((i.id, source, ms)),
            _ => None,
        })
        .collect()
}

/// Every Video Delay as the loops run it, in the order to feed them, its
/// time held to its share of the memory all of them may use.
pub fn delays_to_run(p: &Project) -> Vec<crate::delay::Run> {
    let (runs, _) = crate::delay::share(&listed_delays(&p.inputs), p.out_w, p.out_h, p.fps);
    delays_in_order(&p.inputs)
        .iter()
        .filter_map(|(id, ..)| runs.iter().find(|r| r.id == *id).copied())
        .collect()
}

/// How far `shown_by` looks.
#[derive(Clone, Copy, PartialEq)]
pub enum Reach {
    /// What is on air with an input: its visible layers, a Mix's two
    /// pictures, a set's backdrop and desk. Tally, auto-play and sound that
    /// follows the air go by this.
    Now,
    /// What its picture is made of now: that, and a key's fill too.
    Composed,
    /// All it can ever bring on screen: hidden layers, which a button shows
    /// at any moment, a key's fill, and what a Video Delay shows later.
    Ever,
}

/// `set` with every input its members show, however deep.
pub fn shown_by<'a>(
    mut set: HashSet<u64>,
    reach: Reach,
    input: impl Fn(u64) -> Option<&'a Input>,
) -> HashSet<u64> {
    let ever = reach == Reach::Ever;
    let fills = reach != Reach::Now;
    let mut todo: Vec<u64> = set.iter().copied().collect();
    while let Some(id) = todo.pop() {
        let Some(input) = input(id) else { continue };
        let inner = input.links().filter(|(link, _)| match *link {
            Link::Layer { visible } => ever || visible,
            Link::Fill { active } => fills && active,
            Link::MixPreview | Link::MixOutput | Link::SetBackdrop | Link::SetFront => true,
            Link::DelaySource => ever,
            // Drawn over, never shown by it.
            Link::TelestratorBackdrop => false,
        });
        for (_, i) in inner {
            if set.insert(i) {
                todo.push(i);
            }
        }
    }
    set
}

/// Whether Video Delay `delay` showing `source` would show itself again: its
/// own input, or one able to show it however deep, through other delays too.
pub fn delay_loops<'a>(delay: u64, source: u64, input: impl Fn(u64) -> Option<&'a Input>) -> bool {
    shown_by(HashSet::from([source]), Reach::Ever, input).contains(&delay)
}

/// Every Video Delay with its source and time, in the order to feed them: a
/// delay that shows another one, even inside a scene, comes after it, so it
/// gets that one's picture of the same tick. A loop, which the desk refuses
/// but a file might hold, is broken anywhere.
pub fn delays_in_order(inputs: &[Input]) -> Vec<(u64, Option<u64>, u32)> {
    let find = |id: u64| inputs.iter().find(|i| i.id == id);
    let mut waiting: Vec<(u64, Option<u64>, u32, HashSet<u64>)> = inputs
        .iter()
        .filter_map(|i| match i.kind {
            Kind::VideoDelay { source, ms } => {
                let shown =
                    source.map_or_else(HashSet::new, |s| shown_by(HashSet::from([s]), Reach::Composed, find));
                let before = shown
                    .into_iter()
                    .filter(|o| {
                        *o != i.id && find(*o).is_some_and(|o| matches!(o.kind, Kind::VideoDelay { .. }))
                    })
                    .collect();
                Some((i.id, source, ms, before))
            }
            _ => None,
        })
        .collect();
    let mut order: Vec<(u64, Option<u64>, u32)> = Vec::with_capacity(waiting.len());
    while !waiting.is_empty() {
        let ready = waiting
            .iter()
            .position(|(_, _, _, before)| before.iter().all(|b| order.iter().any(|(done, _, _)| done == b)));
        let (id, source, ms, _) = waiting.remove(ready.unwrap_or(0));
        order.push((id, source, ms));
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State::new(Project::sample(), later(0))
    }

    #[test]
    fn the_show_clock_counts_pauses_resumes_and_resets_exactly() {
        let t0 = later(0);
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut c = ShowClock::default();
        assert_eq!(c.elapsed(at(50)), Duration::ZERO, "a clock never started stays at zero");
        c.start(at(10));
        assert!(c.running());
        assert_eq!(c.elapsed(at(70)), Duration::from_secs(60));
        c.start(at(40));
        assert_eq!(c.elapsed(at(70)), Duration::from_secs(60), "starting a running clock changes nothing");
        c.pause(at(70));
        assert!(!c.running());
        assert_eq!(c.elapsed(at(500)), Duration::from_secs(60), "paused time does not count");
        c.start(at(600));
        assert_eq!(c.elapsed(at(660)), Duration::from_secs(120));
        c.toggle(at(660));
        assert!(!c.running());
        c.toggle(at(700));
        assert_eq!(c.elapsed(at(700) + Duration::from_secs(62)), Duration::from_secs(182));
        c.reset();
        assert!(!c.running());
        assert_eq!(c.elapsed(at(9000)), Duration::ZERO);
    }

    fn clip(id: u64) -> Input {
        let kind = Kind::Video { path: "x.mp4".into(), looped: false, mark_in: 0, mark_out: 0, rate: 1.0 };
        Input::new(id, "Clip", kind)
    }

    thread_local! {
        /// The one reading of the clock: from here on the desk sees only
        /// the times a test gives it.
        static T0: Instant = Instant::now();
    }

    /// `ms` after the test's start.
    fn later(ms: u64) -> Instant {
        T0.with(|t| *t) + Duration::from_millis(ms)
    }

    #[test]
    fn blank_project_is_empty_and_unnamed() {
        let p = Project::blank();
        assert!(p.inputs.is_empty());
        assert_eq!(p.categories.len(), 6);
        assert!(p.categories.iter().all(|c| c.name.is_empty()));
        assert_eq!(p.quick_play.ms, 500);
    }

    #[test]
    fn cut_swaps_preview_and_program() {
        let mut s = state();
        s.cut();
        assert_eq!(s.project.program, Some(8));
        assert_eq!(s.project.preview, Some(7));
    }

    #[test]
    fn nothing_in_preview_means_nothing_goes_to_air() {
        let mut s = state();
        s.project.preview = None;
        s.cut();
        s.auto(later(0), 0);
        s.set_tbar(1.0);
        assert_eq!(s.project.program, Some(7));
    }

    #[test]
    fn cut_to_leaves_the_preview() {
        let mut s = state();
        s.cut_to(3);
        assert_eq!(s.project.program, Some(3));
        assert_eq!(s.project.preview, Some(8));
    }

    #[test]
    fn layers_count_as_on_air() {
        let s = state();
        let air = s.on_air();
        assert!(air.contains(&5) && air.contains(&6));
        assert!(!air.contains(&2));
    }

    #[test]
    fn fade_to_black_reaches_black_and_returns() {
        let mut s = state();
        s.ftb = true;
        s.advance(later(0), 2.0);
        assert_eq!(s.ftb_level, 1.0);
        s.ftb = false;
        s.advance(later(0), 2.0);
        assert_eq!(s.ftb_level, 0.0);
    }

    #[test]
    fn transition_finishes_as_a_swap() {
        let mut s = state();
        s.project.trans[0].ms = 10;
        s.auto(later(0), 0);
        assert!(s.trans.is_some());
        s.advance(later(50), 0.05);
        assert!(s.trans.is_none());
        assert_eq!(s.project.program, Some(8));
        assert_eq!(s.project.preview, Some(7));
    }

    #[test]
    fn a_preview_chosen_during_a_transition_stays() {
        let mut s = state();
        s.project.trans[0].ms = 10;
        s.auto(later(0), 0);
        s.set_preview(3);
        s.advance(later(50), 0.05);
        assert_eq!(s.project.program, Some(8));
        assert_eq!(s.project.preview, Some(3));
    }

    #[test]
    fn a_cut_finishes_a_running_transition_without_doubling_triggers() {
        let mut s = state();
        s.project.trans[0].ms = 100_000;
        s.notes.clear();
        s.auto(later(0), 0);
        s.cut();
        assert!(s.trans.is_none());
        assert_eq!(s.project.program, Some(8));
        let ins = s.notes.iter().filter(|n| **n == Note::Trigger(8, TriggerEvent::OnTransitionIn));
        assert_eq!(ins.count(), 1);
    }

    #[test]
    fn go_on_another_input_during_a_transition_is_not_lost() {
        let mut s = state();
        s.project.trans[0].ms = 100_000;
        s.project.quick_play.ms = 10;
        s.auto(later(0), 0);
        s.quick_play(later(0), 3);
        s.advance(later(50), 0.05);
        assert_eq!(s.project.program, Some(3));
    }

    #[test]
    fn pressing_twice_does_not_bounce_back() {
        let mut s = state();
        s.project.quick_play.ms = 100_000;
        s.quick_play(later(0), 3);
        s.quick_play(later(0), 3);
        assert_eq!(s.trans.unwrap().to, Some(3));
    }

    #[test]
    fn tbar_at_the_end_commits_and_can_go_back() {
        let mut s = state();
        s.set_tbar(0.5);
        assert_eq!(s.project.program, Some(7));
        s.set_tbar(1.0);
        assert_eq!(s.project.program, Some(8));
        assert_eq!(s.project.preview, Some(7));
        assert_eq!(s.tbar, 0.0);
    }

    #[test]
    fn tbar_is_ignored_during_a_transition() {
        let mut s = state();
        s.project.trans[0].ms = 100_000;
        s.auto(later(0), 0);
        s.set_tbar(0.5);
        assert!(s.trans.is_some());
    }

    #[test]
    fn a_button_takes_over_from_the_tbar_without_jumping() {
        let mut s = state();
        s.project.trans[0].ms = 1000;
        s.set_tbar(0.5);
        s.auto(later(0), 0);
        let tr = s.trans.unwrap();
        let t = later(0).duration_since(tr.started).as_secs_f32();
        assert!(t >= 0.45, "starts halfway, not from zero");
    }

    #[test]
    fn tbar_back_to_rest_releases_its_target() {
        let mut s = state();
        s.notes.clear();
        s.set_tbar(0.4);
        s.set_tbar(0.0);
        assert!(s.notes.contains(&Note::Trigger(8, TriggerEvent::OnTransitionOut)));
    }

    #[test]
    fn all_eight_overlays_work_and_fade_out() {
        let mut s = state();
        s.toggle_overlay(later(0), 7, 11);
        s.advance(later(0), 0.01);
        s.advance(later(0), 1.0);
        assert_eq!(s.overlay_t[7], 1.0);
        s.toggle_overlay(later(0), 7, 11);
        assert_eq!(s.project.overlays[7], None);
        s.advance(later(0), 1.0);
        assert_eq!(s.overlay_t[7], 0.0);
        s.advance(later(0), 0.01);
        assert_eq!(s.overlay_shown[7], None);
    }

    #[test]
    fn overlay_closes_itself_after_its_duration() {
        let mut s = state();
        s.project.overlay_cfg[0].duration_ms = 100;
        s.set_overlay(later(0), 0, Some(11));
        s.advance(later(200), 0.2);
        assert_eq!(s.project.overlays[0], None);
    }

    #[test]
    fn a_saved_overlay_still_closes_itself() {
        let mut p = Project::sample();
        p.overlays[0] = Some(11);
        p.overlay_cfg[0].duration_ms = 100;
        let mut s = State::new(p, later(0));
        s.advance(later(200), 0.2);
        assert_eq!(s.project.overlays[0], None);
    }

    #[test]
    fn overlay_button_returns_to_its_last_input() {
        let mut s = state();
        s.set_overlay(later(0), 0, Some(11));
        s.set_overlay(later(0), 0, None);
        s.set_preview(2);
        s.overlay_button(later(0), 0);
        assert_eq!(s.project.overlays[0], Some(11));
        s.overlay_button(later(0), 0);
        s.close_input(11);
        s.overlay_button(later(0), 0);
        assert_eq!(s.project.overlays[0], Some(2), "a closed input cannot return");
    }

    #[test]
    fn a_hidden_overlay_video_pauses_once_it_has_faded_out() {
        let mut s = state();
        s.project.inputs.push(clip(50));
        s.set_overlay(later(0), 0, Some(50));
        s.advance(later(0), 0.01);
        s.advance(later(0), 1.0);
        s.notes.clear();
        s.set_overlay(later(0), 0, None);
        assert!(!s.notes.contains(&Note::Pause(50)), "still fading out");
        s.advance(later(0), 1.0);
        s.advance(later(0), 0.01);
        assert!(s.notes.contains(&Note::Pause(50)));
    }

    #[test]
    fn going_on_air_asks_videos_to_play_and_fires_triggers() {
        let mut s = state();
        s.project.inputs.push(clip(50));
        s.input_mut(8).unwrap().layers.push(Layer::new(50, Placement::FULL));
        s.notes.clear();
        s.cut();
        assert!(s.notes.contains(&Note::Trigger(8, TriggerEvent::OnTransitionIn)));
        assert!(s.notes.contains(&Note::Play(50)), "a video inside the scene plays");
        assert!(!s.notes.contains(&Note::Play(1)), "nothing to play in a test card");
        assert!(s.notes.contains(&Note::Trigger(7, TriggerEvent::OnTransitionOut)));
    }

    #[test]
    fn going_on_air_leaves_a_countdown_alone() {
        let mut s = state();
        s.notes.clear();
        s.set_preview(13);
        s.cut();
        assert!(!s.notes.contains(&Note::Play(13)));
        s.cut();
        assert!(!s.notes.contains(&Note::Pause(13)));
    }

    #[test]
    fn a_clip_already_on_air_does_not_jump_back_to_its_start() {
        let mut s = state();
        let mut c = clip(50);
        c.auto_restart = true;
        s.project.inputs.push(c);
        s.cut_to(50);
        s.notes.clear();
        s.set_overlay(later(0), 0, Some(50));
        assert!(!s.notes.contains(&Note::Restart(50)));
    }

    #[test]
    fn stinger_uses_its_own_duration_and_ignores_later_edits() {
        let mut s = state();
        s.project.stingers[2].duration_ms = 1234;
        s.project.stingers[2].input = Some(2);
        s.run_transition(later(0), TransKind::Stinger(2), 10);
        assert_eq!(s.trans.unwrap().ms, 1234);
        s.project.stingers[2].cut_ms = 1;
        assert_eq!(s.trans.unwrap().stinger.unwrap().cut_ms, 1000);
    }

    #[test]
    fn closing_an_input_clears_every_reference_and_undo_restores_them() {
        let mut s = state();
        s.project.stingers[0].input = Some(1);
        s.project.fullscreen_route[0] = Route::Input(1);
        s.project.playlist.items.push(PlaylistItem {
            input: 1,
            start_ms: None,
            duration_ms: 1000,
            trans: TransKind::Fade,
            trans_ms: 100,
            overlay: false,
        });
        s.set_overlay(later(0), 2, Some(1));
        s.close_input(1);
        assert!(s.input(8).unwrap().layers.is_empty());
        assert_eq!(s.project.stingers[0].input, None);
        assert_eq!(s.project.fullscreen_route[0], Route::Output);
        assert!(s.project.playlist.items.is_empty());
        let closed = s.undo.take().unwrap();
        s.restore(later(0), closed);
        assert_eq!(s.input(8).unwrap().layers.len(), 1);
        assert_eq!(s.project.playlist.items.len(), 1);
        assert_eq!(s.project.overlays[2], Some(1));
    }

    /// Every kind of link, layers aside, to the closed input goes.
    #[test]
    fn closing_an_input_clears_every_link_to_it() {
        let mut s = state();
        let set = Kind::VirtualSet {
            look: SetLook::default(),
            background: Some(1),
            foreground: Some(1),
            cameras: Vec::new(),
            camera: 0,
            move_ms: 0,
        };
        let mut keyed = Input::new(93, "Clé", Kind::Telestrator { background: Some(1) });
        keyed.key.fill_input = Some(1);
        s.project.inputs.extend([Input::new(91, "Décor", set), keyed]);
        s.close_input(1);
        assert!(s.project.inputs.iter().all(|i| i.links().all(|(_, to)| to != 1)));
    }

    #[test]
    fn closing_what_is_on_air_leaves_a_clean_desk() {
        let mut s = state();
        s.project.trans[0].ms = 10;
        s.auto(later(0), 0);
        s.close_input(8);
        s.advance(later(50), 0.05);
        assert_eq!(s.project.program, None);
    }

    #[test]
    fn the_playlist_keeps_its_place_when_an_earlier_item_closes() {
        let mut s = state();
        for id in [1, 2, 3] {
            s.project.playlist.items.push(PlaylistItem {
                input: id,
                start_ms: None,
                duration_ms: 1000,
                trans: TransKind::Fade,
                trans_ms: 100,
                overlay: false,
            });
        }
        s.playlist_index = 1;
        s.close_input(1);
        assert_eq!(s.playlist_index, 0);
        assert_eq!(s.project.playlist.items[0].input, 2, "next is still the second one");
    }

    fn playlist_of(s: &mut State, durations: [u64; 2]) {
        for (n, duration_ms) in durations.into_iter().enumerate() {
            s.project.playlist.items.push(PlaylistItem {
                input: n as u64 + 1,
                start_ms: None,
                duration_ms,
                trans: TransKind::Cut,
                trans_ms: 0,
                overlay: false,
            });
        }
    }

    /// The playlist moves on by itself only once started, and when its item
    /// is over: after its own duration, or what its input has left to play,
    /// a second at least. A list that does not loop stops at its end.
    #[test]
    fn the_playlist_moves_on_when_its_item_is_over() {
        let mut s = state();
        playlist_of(&mut s, [0, 2000]);
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let left = |_: u64| 400;
        assert!(s.playlist_tick(t0, left).is_none(), "not started");
        s.playlist_on = true;
        assert_eq!(s.playlist_tick(t0, left).map(|i| i.input), Some(1));
        assert_eq!(s.playlist_next, Some(t0 + ms(1000)), "a second at least");
        assert!(s.playlist_tick(t0 + ms(999), left).is_none(), "not over yet");
        assert_eq!(s.playlist_tick(t0 + ms(1000), left).map(|i| i.input), Some(2));
        assert_eq!(s.playlist_next, Some(t0 + ms(3000)), "its own duration");
        assert!(s.playlist_tick(t0 + ms(3000), left).is_none());
        assert!(!s.playlist_on && s.playlist_index == 0, "ended");
    }

    #[test]
    fn a_looped_playlist_starts_again_and_a_manual_one_waits() {
        let mut s = state();
        playlist_of(&mut s, [1000, 1000]);
        s.project.playlist.looped = true;
        s.playlist_on = true;
        s.playlist_index = 2;
        let t0 = Instant::now();
        assert_eq!(s.playlist_tick(t0, |_| 0).map(|i| i.input), Some(1), "from the top");
        s.project.playlist.manual = true;
        assert!(s.playlist_tick(t0 + Duration::from_secs(5), |_| 0).is_none(), "a manual list waits");
        assert_eq!(s.playlist_step(t0, |_| 0).map(|i| i.input), Some(2), "and moves when asked");
    }

    #[test]
    fn mix_input_swaps_its_two_pictures_and_a_cut_cancels_a_fade() {
        let mut s = state();
        let id = 99;
        let mix = Kind::Mix { preview: Some(1), output: Some(2), ms: 500 };
        s.project.inputs.push(Input::new(id, "Mix", mix));
        s.mix_switch(later(0), id, true);
        assert!(matches!(s.input(id).unwrap().kind, Kind::Mix { preview: Some(2), output: Some(1), .. }));
        assert!(s.mix_fades.contains_key(&id));
        s.mix_switch(later(0), id, false);
        assert!(!s.mix_fades.contains_key(&id));
    }

    fn with_set() -> (State, u64) {
        let mut s = state();
        let id = 98;
        s.project.inputs.push(Input::new(id, "Plateau", crate::sets::new_set(SetLook::Studio)));
        (s, id)
    }

    /// Asked for another preset mid-move, the camera turns from where it
    /// stands instead of jumping back to where it started.
    #[test]
    fn a_set_camera_changes_course_without_a_jump() {
        let (mut s, id) = with_set();
        let t0 = later(0);
        let wide = s.set_view(id, t0).unwrap();
        assert!(s.set_camera(id, 2, Some(1000), t0));
        assert_eq!(s.set_view(id, t0), Some(wide), "a move starts where the camera was");
        let half = t0 + Duration::from_millis(500);
        let there = s.set_view(id, half).unwrap();
        assert!(there.zoom > wide.zoom && there.zoom < 2.4);
        assert!(s.set_camera(id, 3, Some(1000), half));
        assert_eq!(s.set_view(id, half), Some(there));
        let end = half + Duration::from_millis(1000);
        s.advance(end, 0.0);
        assert!(s.set_moves.is_empty(), "the move is over");
        let screen = s.set_view(id, end).unwrap();
        assert!((screen.zoom - 2.0).abs() < 1e-5 && (screen.x - 0.73).abs() < 1e-5);
    }

    #[test]
    fn a_set_camera_with_no_time_cuts_and_bad_presets_are_refused() {
        let (mut s, id) = with_set();
        let now = later(0);
        assert!(s.set_camera(id, 1, Some(0), now));
        assert!(s.set_moves.is_empty());
        assert!((s.set_view(id, now).unwrap().zoom - 1.5).abs() < 1e-5);
        assert!(!s.set_camera(id, 9, None, now), "no such preset");
        assert!(!s.set_camera(1, 0, None, now), "not a set");
        assert!(matches!(s.input(id).unwrap().kind, Kind::VirtualSet { camera: 1, .. }));
    }

    /// A video behind the presenters must play when the set goes on air.
    #[test]
    fn a_set_shows_its_own_pictures_and_forgets_closed_ones() {
        let (mut s, id) = with_set();
        if let Some(Kind::VirtualSet { background, foreground, .. }) = s.input_mut(id).map(|i| &mut i.kind) {
            *background = Some(5);
            *foreground = Some(6);
        }
        s.input_mut(id).unwrap().layers.push(Layer::new(1, crate::sets::presenter_spot(0)));
        let shown = s.with_layers(HashSet::from([id]));
        assert!([1, 5, 6].iter().all(|i| shown.contains(i)), "{shown:?}");
        s.close_input(5);
        assert!(matches!(
            s.input(id).unwrap().kind,
            Kind::VirtualSet { background: None, foreground: Some(6), .. }
        ));
    }

    fn delay(id: u64, source: Option<u64>) -> Input {
        Input::new(id, "Retard", Kind::VideoDelay { source, ms: 1000 })
    }

    #[test]
    fn a_delay_never_ends_up_showing_itself() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(1)));
        s.project.inputs.push(delay(51, Some(50)));
        assert!(s.set_delay_source(50, Some(50)).is_err(), "itself");
        assert!(s.set_delay_source(50, Some(51)).is_err(), "through the delay that shows it");
        let mut hidden = Layer::new(51, Placement::FULL);
        hidden.visible = false;
        s.input_mut(9).unwrap().layers.push(hidden);
        assert!(s.set_delay_source(50, Some(9)).is_err(), "through a scene that can show that delay");
        assert!(s.set_delay_source(50, Some(999)).is_err(), "no such input");
        assert!(s.set_delay_source(1, Some(2)).is_err(), "not a delay");
        assert!(matches!(s.input(50).unwrap().kind, Kind::VideoDelay { source: Some(1), .. }), "unchanged");
        assert!(s.set_delay_source(50, Some(2)).is_ok());
        assert!(matches!(s.input(50).unwrap().kind, Kind::VideoDelay { source: Some(2), .. }));
        assert!(s.set_delay_source(50, None).is_ok());
    }

    #[test]
    fn a_delay_is_held_to_the_memory_the_others_leave() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(1)));
        s.project.inputs.push(delay(51, Some(1)));
        s.project.inputs.push(delay(52, Some(2)));
        assert_eq!(s.set_delay_ms(50, 60_000), Ok(10_000), "ten seconds of 1080p30 fit");
        assert_eq!(s.set_delay_ms(51, 60_000), Ok(10_000), "the same camera's pictures, kept once");
        assert_eq!(s.set_delay_ms(52, 60_000), Ok(2866), "what the first camera leaves");
        let runs = delays_to_run(&s.project);
        assert_eq!(runs.iter().map(|r| r.ms).collect::<Vec<_>>(), [10_000, 10_000, 2866]);
        s.project.fps = 60;
        let runs = delays_to_run(&s.project);
        assert_eq!(runs[2].ms, 0, "at twice the rate the first camera takes it all");
        assert!(s.set_delay_ms(1, 100).is_err(), "not a delay");
    }

    #[test]
    fn delays_are_fed_after_the_delays_they_show() {
        let mut s = state();
        // 52 shows a scene holding 51, which shows 50.
        s.project.inputs.push(delay(52, Some(60)));
        let scene = Input::new(60, "Scène", Kind::Scene).with_layers(vec![Layer::new(51, Placement::FULL)]);
        s.project.inputs.push(scene);
        s.project.inputs.push(delay(51, Some(50)));
        s.project.inputs.push(delay(50, Some(1)));
        let order: Vec<u64> = delays_in_order(&s.project.inputs).iter().map(|d| d.0).collect();
        assert_eq!(order, [50, 51, 52]);
        // A loop read from a file is broken somewhere, not followed forever.
        s.project.inputs.push(delay(53, Some(54)));
        s.project.inputs.push(delay(54, Some(53)));
        assert_eq!(delays_in_order(&s.project.inputs).len(), 5);
    }

    /// A delay records whether shown or not, so its source is watched; but
    /// on air, it plays its source later, and the source itself stays off.
    #[test]
    fn a_delays_source_is_watched_but_not_on_air_with_it() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(9)));
        let watched = s.delay_sources();
        assert!([9, 1, 2].iter().all(|i| watched.contains(i)), "{watched:?}");
        s.cut_to(50);
        let air = s.on_air();
        assert!(air.contains(&50) && !air.contains(&9) && !air.contains(&1), "{air:?}");
    }

    #[test]
    fn closing_a_delays_source_leaves_it_pointing_at_nothing_until_undone() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(1)));
        s.close_input(1);
        assert!(matches!(s.input(50).unwrap().kind, Kind::VideoDelay { source: None, ms: 1000 }));
        let closed = s.undo.take().unwrap();
        assert_eq!(s.restore(later(0), closed), Vec::<String>::new());
        assert!(matches!(s.input(50).unwrap().kind, Kind::VideoDelay { source: Some(1), .. }));
    }

    /// The review's case at 1080p30: delay A of camera 1 comes first; camera 1
    /// is closed and delay B of camera 2 takes all ten seconds; Undo gives A
    /// its camera back. B is on air with its pictures: A gets what is left,
    /// and B keeps every one of them. The same through the setter.
    #[test]
    fn a_delay_given_its_source_back_takes_only_what_is_left() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(1)));
        s.project.inputs.push(delay(51, Some(2)));
        assert_eq!(s.set_delay_ms(50, 10_000), Ok(10_000));
        s.close_input(1);
        assert_eq!(s.set_delay_ms(51, 10_000), Ok(10_000), "camera 1 gone, B takes it all");
        let closed = s.undo.take().unwrap();
        s.restore(later(0), closed);
        let runs = delays_to_run(&s.project);
        let run = |id: u64| *runs.iter().find(|r| r.id == id).unwrap();
        assert_eq!((run(51).ms, run(51).pictures), (10_000, 301), "B keeps what it holds");
        assert_eq!((run(50).source, run(50).ms), (Some(1), 2866), "A gets what B leaves");
        s.project.inputs.push(Input::new(52, "Retard", Kind::VideoDelay { source: None, ms: 10_000 }));
        s.set_delay_source(52, Some(3)).unwrap();
        assert!(matches!(s.input(52).unwrap().kind, Kind::VideoDelay { ms: 0, .. }), "nothing is left");
        let runs = delays_to_run(&s.project);
        assert!(runs.iter().all(|r| r.id != 51 || (r.ms, r.pictures) == (10_000, 301)));

        // The same when delay A itself is closed and brought back: it keeps
        // its camera, and comes back with what B leaves.
        let mut s = state();
        s.project.inputs.push(delay(50, Some(1)));
        s.project.inputs.push(delay(51, Some(2)));
        assert_eq!(s.set_delay_ms(50, 10_000), Ok(10_000));
        s.close_input(50);
        assert_eq!(s.set_delay_ms(51, 10_000), Ok(10_000), "A gone, B takes it all");
        let closed = s.undo.take().unwrap();
        s.restore(later(0), closed);
        assert_eq!(s.project.inputs.iter().position(|i| i.id == 50), Some(16), "A back ahead of B");
        let runs = delays_to_run(&s.project);
        let run = |id: u64| *runs.iter().find(|r| r.id == id).unwrap();
        assert_eq!((run(51).ms, run(51).pictures), (10_000, 301), "B keeps what it holds");
        assert_eq!((run(50).source, run(50).ms), (Some(1), 2866), "A gets what B leaves");
    }

    /// A delay records its source whole, a key's fill included: the fill is
    /// watched, so a page used as fill keeps its rate off air, yet it is not
    /// on air for all that.
    #[test]
    fn a_delays_source_is_watched_with_its_keys_fill() {
        let mut s = state();
        let keyed =
            with(&s, 2, |i| i.key = Key { mode: KeyMode::Fill, fill_input: Some(15), ..Key::default() });
        s.put_input(keyed).unwrap();
        s.project.inputs.push(delay(50, Some(2)));
        let watched = s.delay_sources();
        assert!(watched.contains(&2) && watched.contains(&15), "{watched:?}");
        assert!(!s.on_air().contains(&15), "watched, not on air");
    }

    /// Only a delay that asks for more is held to what is left. Two delays of
    /// ten seconds at 1080p30, more than memory allows, as a file can hold:
    /// renaming the first or giving it its own source again changes nothing,
    /// while the second, given another source, gets what the first leaves.
    #[test]
    fn an_edit_that_asks_no_more_memory_keeps_the_time() {
        let mut s = state();
        s.project.inputs.push(Input::new(50, "Retard", Kind::VideoDelay { source: Some(1), ms: 10_000 }));
        s.project.inputs.push(Input::new(51, "Retard", Kind::VideoDelay { source: Some(2), ms: 10_000 }));
        let renamed = with(&s, 50, |i| i.name = "Retard A".into());
        s.put_input(renamed).unwrap();
        s.set_delay_source(50, Some(1)).unwrap();
        assert_eq!(s.input(50).unwrap().kind, Kind::VideoDelay { source: Some(1), ms: 10_000 });
        let moved = with(&s, 51, |i| i.kind = Kind::VideoDelay { source: Some(3), ms: 10_000 });
        s.put_input(moved).unwrap();
        assert_eq!(s.input(51).unwrap().kind, Kind::VideoDelay { source: Some(3), ms: 2866 });
    }

    /// Edits since a close can make its undo close a loop: that delay is
    /// left without a source and named, the rest comes back.
    #[test]
    fn an_undo_never_lets_a_delay_show_itself() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(60)));
        s.project
            .inputs
            .push(Input::new(60, "Scène", Kind::Scene).with_layers(vec![Layer::new(8, Placement::FULL)]));
        s.close_input(60);
        // Scene 8, which 60 shows, now holds the delay.
        let edited = s.input(8).cloned().map(|mut i| {
            i.layers.push(Layer::new(50, Placement::FULL));
            i
        });
        s.put_input(edited.unwrap()).unwrap();
        let closed = s.undo.take().unwrap();
        assert_eq!(s.restore(later(0), closed), vec!["Retard".to_string()]);
        assert!(s.input(60).is_some());
        assert!(matches!(s.input(50).unwrap().kind, Kind::VideoDelay { source: None, .. }));
    }

    fn with(s: &State, id: u64, edit: impl FnOnce(&mut Input)) -> Input {
        let mut i = s.input(id).unwrap().clone();
        edit(&mut i);
        i
    }

    /// The loop rule holds for every way an input comes to show another,
    /// whatever edit makes it: the edit is refused and says which delay.
    #[test]
    fn no_edit_lets_a_delay_show_itself() {
        let mut s = state();
        s.project.inputs.push(delay(50, Some(9)));
        s.project.inputs.push(Input::new(61, "Mix", Kind::Mix { preview: None, output: None, ms: 500 }));
        s.project.inputs.push(Input::new(62, "Plateau", crate::sets::new_set(SetLook::Studio)));
        let layer = with(&s, 1, |i| i.layers.push(Layer::new(50, Placement::FULL)));
        let fill =
            with(&s, 2, |i| i.key = Key { mode: KeyMode::Fill, fill_input: Some(50), ..Key::default() });
        let mix = with(&s, 61, |i| i.kind = Kind::Mix { preview: None, output: Some(50), ms: 500 });
        let set = with(&s, 62, |i| {
            if let Kind::VirtualSet { background, .. } = &mut i.kind {
                *background = Some(50);
            }
        });
        // Scene 9 shows 1 and 2; the mix and the set get shown by scene 9 below.
        let shown = with(&s, 9, |i| {
            i.layers.extend([Layer::new(61, Placement::FULL), Layer::new(62, Placement::FULL)])
        });
        s.put_input(shown).unwrap();
        for (what, edit) in [("layer", layer), ("fill", fill), ("mix", mix), ("set", set)] {
            let before = s.project.clone();
            let refused = s.put_input(edit).expect_err(what);
            assert!(refused.contains("Retard"), "{what}: {refused}");
            assert_eq!(s.project, before, "{what}: nothing changed");
            for owner in [1, 2, 61, 62] {
                assert!(link_loops(&s.project.inputs, owner, 50), "{what}: the lists leave the delay out");
            }
        }
        assert!(!link_loops(&s.project.inputs, 1, 3), "an input that shows no delay is offered");
        let renamed = with(&s, 1, |i| i.name = "Caméra un".into());
        assert!(s.put_input(renamed).is_ok(), "other edits go through");
    }

    /// A key's fill is part of the picture, for loops and for the order
    /// delays are fed in, but it does not go on air with its keyed input:
    /// no tally, no auto-play, and no sound that follows the air.
    #[test]
    fn a_keys_fill_is_composed_in_but_not_on_air() {
        let mut s = state();
        s.project.inputs.push(clip(70));
        let keyed =
            with(&s, 1, |i| i.key = Key { mode: KeyMode::Fill, fill_input: Some(70), ..Key::default() });
        s.put_input(keyed).unwrap();
        s.notes.clear();
        s.cut_to(1);
        let air = s.on_air();
        assert!(air.contains(&1) && !air.contains(&70), "{air:?}");
        assert!(!s.notes.contains(&Note::Play(70)), "the fill does not start with it");
        let find = |id: u64| s.input(id);
        assert!(shown_by(HashSet::from([1]), Reach::Composed, find).contains(&70));
        assert!(shown_by(HashSet::from([1]), Reach::Ever, find).contains(&70));
        let off = with(&s, 1, |i| i.key.mode = KeyMode::Chroma);
        s.put_input(off).unwrap();
        let find = |id: u64| s.input(id);
        assert!(!shown_by(HashSet::from([1]), Reach::Ever, find).contains(&70), "only while the key fills");
        s.project.inputs.push(delay(50, Some(15)));
        s.project.inputs.push(delay(51, Some(2)));
        let keyed =
            with(&s, 2, |i| i.key = Key { mode: KeyMode::Fill, fill_input: Some(50), ..Key::default() });
        s.put_input(keyed).unwrap();
        let order: Vec<u64> = delays_in_order(&s.project.inputs).iter().map(|d| d.0).collect();
        assert_eq!(order, [50, 51], "a delay keyed into another's source is fed first");
    }
}
