//! What the desk asks of the running inputs, and the triggers: functions an
//! input runs by itself when something happens to it, or when it reaches a
//! time while it plays.

use crate::engine::*;
use crate::functions::Args;
use crate::model::{Trigger, TriggerEvent};
use crate::sources::{InputRt, Transport};
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// The longest a trigger waits before it runs.
const LONGEST_DELAY_MS: u32 = 30_000;

/// Where each input with triggers stood at the last tick, to see what it
/// passed since.
#[derive(Default)]
pub struct Timelines {
    completions: HashMap<u64, u64>,
    positions: HashMap<u64, u64>,
}

impl Timelines {
    /// Closed inputs are forgotten.
    pub fn forget_closed(&mut self, snap: &Snapshot) {
        let open = |id: &u64| snap.inputs.contains_key(id);
        self.completions.retain(|id, _| open(id));
        self.positions.retain(|id, _| open(id));
    }
}

impl Engine {
    /// Does what the desk noted for the running inputs since the last tick.
    pub(crate) fn carry_out(self: &Arc<Self>, notes: &[Note], rts: &HashMap<u64, Arc<InputRt>>) {
        for note in notes {
            match *note {
                Note::Trigger(id, event) => self.fire(id, event),
                Note::Play(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(Transport::Play);
                    }
                }
                Note::Pause(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(Transport::Pause);
                    }
                }
                Note::Restart(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(Transport::Seek(0));
                    }
                }
                Note::FirstItem(id) => {
                    if let Some(rt) = rts.get(&id) {
                        rt.control(Transport::Select(0));
                    }
                }
            }
        }
    }

    /// Runs an input's triggers for an event, each after its own delay. One
    /// that fails says why, as a failed script does.
    pub(crate) fn fire(self: &Arc<Self>, id: u64, event: TriggerEvent) {
        let (name, list): (String, Vec<Trigger>) = {
            let s = self.state.lock().unwrap();
            let Some(input) = s.input(id) else { return };
            (input.name.clone(), input.triggers.iter().filter(|t| t.event == event).cloned().collect())
        };
        if list.is_empty() {
            return;
        }
        let engine = self.clone();
        // In list order, one after another, as tasks of the same event run.
        thread::spawn(move || {
            for t in list {
                thread::sleep(Duration::from_millis(t.delay_ms.min(LONGEST_DELAY_MS) as u64));
                let input = if t.input.is_empty() { id.to_string() } else { t.input.clone() };
                let given =
                    [("Input", &input), ("Value", &t.value)].into_iter().filter(|(_, v)| !v.is_empty());
                let (args, _) = Args::from_pairs(given);
                if let Err(e) = engine.call(&t.function, &args) {
                    let (event, function) = (event.label(), &t.function);
                    let said =
                        t!("trigger.failed", input = name, event = event, function = function, error = e);
                    engine.report_script_error(said);
                }
            }
        });
    }

    /// Fires the triggers that depend on playing position.
    pub(crate) fn watch_timelines(
        self: &Arc<Self>,
        seen: &mut Timelines,
        snap: &Snapshot,
        rts: &HashMap<u64, Arc<InputRt>>,
    ) {
        for input in snap.inputs.values().filter(|i| !i.triggers.is_empty()) {
            let Some(rt) = rts.get(&input.id) else { continue };
            let done = rt.completions();
            let before = seen.completions.insert(input.id, done).unwrap_or(done);
            if done > before {
                self.fire(input.id, TriggerEvent::OnCompletion);
                self.fire(input.id, TriggerEvent::OnCountdownCompleted);
            }
            let pos = rt.pos_ms();
            let dur = pos + rt.remaining_ms();
            let was = seen.positions.insert(input.id, pos).unwrap_or(pos);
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
}
