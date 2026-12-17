//! Production clocks: what each shows, for the desk's clock panel, the XML
//! state and the Production Clock input, which draws one large for the
//! presenter with the operator's message under it.

use crate::engine::{Engine, State};
use crate::frame::Frame;
use crate::model::{ClockCfg, ClockType, Kind};
use crate::text;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

const WHITE: [u8; 3] = [255, 255, 255];
const AMBER: [u8; 3] = [255, 190, 40];
const GREEN: [u8; 3] = [70, 220, 90];
const RED: [u8; 3] = [240, 60, 60];
const GREY: [u8; 3] = [160, 160, 160];

/// What the clocks count from, read once for all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub show: Duration,
    pub recording: Option<Duration>,
    pub streaming: Option<Duration>,
    /// Seconds left of the timeline on air, 0 without one.
    pub remaining_s: f64,
}

/// The clock's text, and the colour it is drawn in on black.
pub fn text_of(c: &ClockCfg, r: &Readings) -> (String, [u8; 3]) {
    let span = |d: Option<Duration>| format_span(d.map_or(0.0, |d| d.as_secs_f64()), c.precision);
    match c.kind {
        ClockType::Clock => {
            let now = chrono::Local::now() + chrono::Duration::hours(c.hour_offset as i64);
            let f = match (c.precision, c.am_pm) {
                (0, false) => "%H:%M",
                (0, true) => "%I:%M %p",
                (_, false) => "%H:%M:%S",
                (_, true) => "%I:%M:%S %p",
            };
            (now.format(f).to_string(), WHITE)
        }
        ClockType::Recording => (span(r.recording), WHITE),
        ClockType::Streaming => (span(r.streaming), WHITE),
        ClockType::TimeRemaining => (format!("{:04.1}", r.remaining_s), WHITE),
        ClockType::Show => (span(Some(r.show)), WHITE),
        ClockType::Event => event_clock(c),
    }
}

/// The name a clock's type has in function values and the XML state.
pub fn type_name(kind: ClockType) -> &'static str {
    TYPES.iter().find(|(_, k)| *k == kind).map_or("Clock", |(n, _)| n)
}

/// A clock's type from its name, in any case.
pub fn type_named(name: &str) -> Option<ClockType> {
    TYPES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name.trim())).map(|(_, k)| *k)
}

const TYPES: [(&str, ClockType); 6] = [
    ("Clock", ClockType::Clock),
    ("Event", ClockType::Event),
    ("Recording", ClockType::Recording),
    ("Streaming", ClockType::Streaming),
    ("TimeRemaining", ClockType::TimeRemaining),
    ("Show", ClockType::Show),
];

pub fn format_span(secs: f64, precision: u8) -> String {
    let s = secs as u64;
    match precision {
        0 => format!("{:02}:{:02}", s / 3600, s / 60 % 60),
        1 => format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
        _ => format!("{:02}:{:04.1}", s / 60, secs % 60.0),
    }
}

/// An event from 22:00 to 01:00 ends the next day: the end moves a day on,
/// and the small hours count as part of the evening before.
fn across_midnight(now: i64, start: Option<i64>, end: Option<i64>) -> (i64, Option<i64>) {
    const DAY: i64 = 86_400;
    let (Some(st), Some(en)) = (start, end) else { return (now, end) };
    if en > st {
        return (now, end);
    }
    let en = en + DAY;
    (if now < st && now + DAY < en { now + DAY } else { now }, Some(en))
}

/// Amber before the start, green during, red once it has run over.
fn event_clock(c: &ClockCfg) -> (String, [u8; 3]) {
    use chrono::Timelike;
    let now = chrono::Local::now();
    let now_s = now.num_seconds_from_midnight() as i64;
    let parse = |t: &str| {
        let (h, m) = t.trim().split_once(':')?;
        Some(h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60)
    };
    let (start, end) = (parse(&c.start), parse(&c.end));
    let span = |v: i64| format_span(v.max(0) as f64, c.precision.min(1));
    let (now_s, end) = across_midnight(now_s, start, end);
    match (start, end) {
        (Some(st), _) if now_s < st => (span(st - now_s), AMBER),
        (Some(_), Some(en)) if now_s < en => (span(en - now_s), GREEN),
        (Some(_), Some(en)) => (span(now_s - en), RED),
        (Some(st), None) => (span(now_s - st), GREEN),
        _ => ("--:--".to_string(), GREY),
    }
}

/// The Production Clock input's picture: the clock large, the message under it.
pub fn draw(clock: &str, colour: [u8; 3], inverted: bool, message: &str, w: usize, h: usize) -> Frame {
    let (bg, fg) = if inverted { (WHITE, [0, 0, 0]) } else { ([0, 0, 0], colour) };
    let mut f = Frame::solid(w, h, bg);
    let room = w as f32 * 0.92;
    let fit = |text: &str, px: f32| px.min(px * room / text::measure(text, px).max(1.0));
    let message = message.trim();
    let (clock_px, clock_y) = if message.is_empty() { (0.36, 0.5) } else { (0.30, 0.36) };
    let px = fit(clock, h as f32 * clock_px);
    let x = (w as f32 - text::measure(clock, px)) / 2.0;
    text::draw(&mut f, clock, x, h as f32 * clock_y - px * 0.6, px, fg, true);
    if !message.is_empty() {
        let px = fit(message, h as f32 * 0.11);
        let x = (w as f32 - text::measure(message, px)) / 2.0;
        let tint = if inverted { [150, 20, 20] } else { [255, 210, 70] };
        text::draw(&mut f, message, x, h as f32 * 0.74 - px * 0.6, px, tint, true);
    }
    f
}

impl Engine {
    /// What the clocks count from now, read with `s` held.
    pub fn clock_readings(&self, s: &State, now: Instant) -> Readings {
        let since = |t: &std::sync::Mutex<Option<Instant>>| {
            t.lock().unwrap().map(|t| now.saturating_duration_since(t))
        };
        let p = &s.project;
        let on_air = p.program.filter(|id| p.inputs.iter().any(|i| i.id == *id && i.kind.has_timeline()));
        let remaining_s = on_air
            .and_then(|id| self.rt(id))
            .map_or(0.0, |rt| (rt.dur_ms() as f64 - rt.pos_ms() as f64).max(0.0) / 1000.0);
        Readings {
            show: s.clock.elapsed(now),
            recording: since(&self.record_started),
            streaming: since(&self.stream_started),
            remaining_s,
        }
    }

    /// Draws each Production Clock input when what it shows changes.
    pub(crate) fn production_clock_loop(self: Arc<Self>) {
        type Shown = (Weak<crate::sources::InputRt>, (String, [u8; 3], bool, String, usize, usize));
        let mut shown: HashMap<u64, Shown> = HashMap::new();
        while !self.quit.load(Ordering::Relaxed) {
            let wanted: Vec<(u64, ClockCfg, String, Readings, usize, usize)> = {
                let s = self.state.lock().unwrap();
                let p = &s.project;
                let clocks: Vec<(u64, ClockCfg)> = p
                    .inputs
                    .iter()
                    .filter_map(|i| match i.kind {
                        Kind::ProductionClock { clock } => Some((i.id, p.clocks.get(clock)?.clone())),
                        _ => None,
                    })
                    .collect();
                if clocks.is_empty() {
                    Vec::new()
                } else {
                    let r = self.clock_readings(&s, Instant::now());
                    let (w, h) = (p.out_w, p.out_h);
                    clocks.into_iter().map(|(id, c)| (id, c, s.clock_message.clone(), r, w, h)).collect()
                }
            };
            shown.retain(|id, _| wanted.iter().any(|(w, ..)| w == id));
            for (id, c, message, r, w, h) in wanted {
                let Some(rt) = self.rt(id) else { continue };
                let (clock, colour) = text_of(&c, &r);
                let colour = if c.inverted { WHITE } else { colour };
                let key = (clock, colour, c.inverted, message, w, h);
                // A source started again is a new one, with nothing on it yet.
                let same =
                    shown.get(&id).is_some_and(|(was, k)| was.as_ptr() == Arc::as_ptr(&rt) && *k == key);
                if !same {
                    rt.publish(draw(&key.0, colour, c.inverted, &key.3, w, h));
                    shown.insert(id, (Arc::downgrade(&rt), key));
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_can_run_past_midnight() {
        const H: i64 = 3600;
        let (start, end) = (Some(22 * H), Some(H));
        assert_eq!(across_midnight(21 * H, start, end), (21 * H, Some(25 * H)), "before it starts");
        assert_eq!(across_midnight(23 * H, start, end), (23 * H, Some(25 * H)), "evening");
        assert_eq!(across_midnight(H / 2, start, end), (24 * H + H / 2, Some(25 * H)), "small hours");
        assert_eq!(across_midnight(10 * H, Some(9 * H), Some(11 * H)), (10 * H, Some(11 * H)), "same day");
    }

    #[test]
    fn clock_types_are_named_both_ways() {
        for (name, kind) in TYPES {
            assert_eq!(type_name(kind), name);
            assert_eq!(type_named(&name.to_lowercase()), Some(kind));
        }
        assert_eq!(type_named("Sablier"), None);
    }

    /// The message takes the lower part of the picture, and the clock moves
    /// up to make room for it.
    #[test]
    fn the_message_is_drawn_under_the_clock() {
        let lit = |f: &Frame, from: f32, to: f32| {
            let rows = (f.h as f32 * from) as usize..(f.h as f32 * to) as usize;
            rows.flat_map(|y| (0..f.w).map(move |x| (y * f.w + x) * 4)).filter(|&i| f.data[i] > 100).count()
        };
        let bare = draw("12:34:56", WHITE, false, "", 320, 180);
        let told = draw("12:34:56", WHITE, false, "Wrap up", 320, 180);
        assert_eq!(lit(&bare, 0.66, 0.84), 0, "nothing under the clock without a message");
        assert!(lit(&told, 0.66, 0.84) > 50, "the message is drawn");
        assert!(lit(&told, 0.10, 0.50) > lit(&told, 0.50, 0.62), "the clock sits higher");
    }
}
