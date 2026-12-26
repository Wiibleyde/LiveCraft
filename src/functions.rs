//! One list of named functions behind shortcuts, triggers, GO buttons,
//! scripts and remote control. The names follow the published shortcut
//! reference, so existing control surfaces and scripts carry over.

use crate::engine::{Engine, State};
use crate::model::*;
use crate::sources::Transport;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Default, Clone, Debug)]
pub struct Args {
    pub input: Option<String>,
    pub value: Option<String>,
    pub duration: Option<u32>,
    pub selected_name: Option<String>,
}

/// What `Args::from_pairs` could not take. The remote control and line scripts
/// pass over it; a Rhai script refuses it, as a misspelt key would do nothing.
#[derive(Debug, PartialEq)]
pub enum ArgProblem {
    UnknownKey(String),
    BadDuration(String),
}

impl Args {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn input(mut self, v: &str) -> Self {
        if !v.is_empty() {
            self.input = Some(v.to_string());
        }
        self
    }

    pub fn value(mut self, v: &str) -> Self {
        if !v.is_empty() {
            self.value = Some(v.to_string());
        }
        self
    }

    /// The arguments of every caller, by key in any case: `Input`, `Value`,
    /// `Duration` in milliseconds and `SelectedName` (also `selected_name`).
    /// A later key replaces an earlier one; an empty value is still given.
    pub fn from_pairs<K: AsRef<str>, V: AsRef<str>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> (Self, Vec<ArgProblem>) {
        let mut a = Self::default();
        let mut problems = Vec::new();
        for (key, v) in pairs {
            let (key, v) = (key.as_ref(), v.as_ref());
            let is = |name: &str| key.eq_ignore_ascii_case(name);
            if is("input") {
                a.input = Some(v.to_string());
            } else if is("value") {
                a.value = Some(v.to_string());
            } else if is("selectedname") || is("selected_name") {
                a.selected_name = Some(v.to_string());
            } else if is("duration") {
                a.duration = v.trim().parse().ok();
                if a.duration.is_none() {
                    problems.push(ArgProblem::BadDuration(v.to_string()));
                }
            } else {
                problems.push(ArgProblem::UnknownKey(key.to_string()));
            }
        }
        (a, problems)
    }

    /// The input named, or the one in Preview without one, as on the desk.
    fn target(&self, s: &State) -> Result<u64, String> {
        resolve(s, self.input.as_deref().or(Some("0")))
            .ok_or_else(|| t!("functions.input_not_found").to_string())
    }

    pub(crate) fn number(&self) -> Result<f32, String> {
        let v = self.value.as_deref().ok_or(t!("functions.missing_value"))?;
        v.trim().parse().map_err(|_| t!("functions.unreadable_value", value = v))
    }
}

/// Input by number (1 and up; 0 Preview, -1 Output), name or key.
pub fn resolve(s: &State, spec: Option<&str>) -> Option<u64> {
    let spec = spec?.trim();
    if let Ok(n) = spec.parse::<i64>() {
        return match n {
            0 => s.project.preview,
            -1 => s.project.program,
            n if n > 0 => s.project.inputs.get(n as usize - 1).map(|i| i.id),
            _ => None,
        };
    }
    s.project.inputs.iter().find(|i| i.name == spec || i.key_id().eq_ignore_ascii_case(spec)).map(|i| i.id)
}

/// What an `OverlayInputN` function does with its channel, after the number.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum OverlayAction {
    /// `OverlayInput1`: the input in or out of the channel.
    Toggle,
    In,
    Out,
    Off,
    /// The channel's last input back, or out.
    Last,
}

impl OverlayAction {
    const ALL: [(&str, OverlayAction); 5] = [
        ("", OverlayAction::Toggle),
        ("In", OverlayAction::In),
        ("Out", OverlayAction::Out),
        ("Off", OverlayAction::Off),
        ("Last", OverlayAction::Last),
    ];
}

/// The functions with a name of their own: each name once, written as in the reference.
macro_rules! named_functions {
    ($($name:ident),* $(,)?) => {
        /// A function, read once from its name by `parse` (any case, as control
        /// surfaces and hand-written scripts vary).
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum Function {
            $($name,)*
            /// `Fade`, `Merge`, `Stinger1`...: a transition by its kind.
            Transition(TransKind),
            /// `Transition1` to `Transition4`: one of the four transition buttons, from 0.
            TransitionButton(usize),
            /// `OverlayInput1` to `OverlayInput8`, the channel from 0, and what to do.
            Overlay(usize, OverlayAction),
            OverlayAllOff,
        }

        impl Function {
            pub const NAMED: &[(&str, Function)] = &[$((stringify!($name), Function::$name)),*];
        }
    };
}

named_functions! {
    ActiveInput,
    ApplyLayerTemplate,
    Audio,
    AudioAuto,
    AudioAutoOff,
    AudioAutoOn,
    AudioBus,
    AudioBusOff,
    AudioBusOn,
    AudioOff,
    AudioOn,
    CutDirect,
    FadeToBlack,
    LayerOff,
    LayerOn,
    LayerOnOff,
    ListItemOff,
    ListItemOn,
    ListItemOnOff,
    Loop,
    LoopOff,
    LoopOn,
    MasterAudio,
    MasterAudioOff,
    MasterAudioOn,
    MirrorOff,
    MirrorOn,
    NextItem,
    NextPicture,
    NextPlayListEntry,
    Pause,
    PauseShowClock,
    PauseCountdown,
    Play,
    PlayPause,
    PreviewInput,
    PreviewInputNext,
    PreviewInputPrevious,
    PreviousItem,
    PreviousPicture,
    QuickPlay,
    RemoveInput,
    ReplayChangeSpeed,
    ReplayExportAllEvents,
    ReplayExportLastEvent,
    ReplayExportSelectedEvents,
    ReplayLastEventSingleCameraOn,
    ReplayMarkCancel,
    ReplayMarkIn,
    ReplayMarkInOut,
    ReplayMarkOut,
    ReplayPause,
    ReplayPlay,
    ReplayPlayEvent,
    ReplayPlayLastEvent,
    ReplayPlayPause,
    ReplayPlaySelectedEvent,
    ReplayQuadModeOff,
    ReplayQuadModeOn,
    ReplaySelectFirstEvent,
    ReplaySelectLastEvent,
    ReplaySelectNextEvent,
    ReplaySelectPreviousEvent,
    ReplaySelectedEventSingleCameraOn,
    ReplaySetSpeed,
    ReplayStartRecording,
    ReplayStartStopRecording,
    ReplayStopEvents,
    ReplayStopRecording,
    ReplayToggleQuadMode,
    ReplayUpdateSelectedSpeedFromValue,
    ResetShowClock,
    Restart,
    ScriptStart,
    ScriptStopAll,
    SelectIndex,
    SetAlpha,
    SetBalance,
    SetClockMessage,
    SetClockType,
    SetCountdown,
    SetFader,
    SetGain,
    SetInputName,
    SetMasterVolume,
    SetPanX,
    SetPanY,
    SetPosition,
    SetText,
    SetVideoDelay,
    SetVideoDelaySource,
    SetVolume,
    SetZoom,
    Solo,
    SoloAllOff,
    SoloOff,
    SoloOn,
    StartShowClock,
    StartCountdown,
    StartMultiCorder,
    StartNetOutput,
    StartPauseShowClock,
    StartPlayList,
    StartRecording,
    StartSRTOutput,
    StartStopMultiCorder,
    StartStopNetOutput,
    StartStopRecording,
    StartStopStreaming,
    StartStreaming,
    StopCountdown,
    StopMultiCorder,
    StopNetOutput,
    StopPlayList,
    StopRecording,
    StopSRTOutput,
    StopStreaming,
    Undo,
    VirtualSet,
}

impl Function {
    /// The name of a function with a name of its own.
    fn named(self) -> Option<&'static str> {
        Self::NAMED.iter().find(|(_, f)| *f == self).map(|(n, _)| *n)
    }

    /// `OverlayInput` without its prefix: `1In`, `AllOff`...
    fn overlay(rest: &str) -> Result<Self, String> {
        if rest.eq_ignore_ascii_case("AllOff") {
            return Ok(Function::OverlayAllOff);
        }
        let digit =
            rest.chars().next().and_then(|c| c.to_digit(10)).ok_or(t!("functions.unknown_channel"))?;
        if !(1..=8).contains(&digit) {
            return Err(t!("functions.unknown_channel").into());
        }
        let action = OverlayAction::ALL.iter().find(|(n, _)| n.eq_ignore_ascii_case(&rest[1..]));
        let (_, action) =
            action.ok_or_else(|| t!("functions.unknown_function", name = format!("OverlayInput{rest}")))?;
        Ok(Function::Overlay(digit as usize - 1, *action))
    }
}

fn strip_prefix_any_case<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let head = name.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &name[prefix.len()..])
}

/// Unknown names are an error, not silence.
impl FromStr for Function {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        if let Some((_, f)) = Self::NAMED.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            return Ok(*f);
        }
        if let Some(kind) = TransKind::from_api(name) {
            return Ok(Function::Transition(kind));
        }
        if let Some(rest) = strip_prefix_any_case(name, "OverlayInput") {
            return Self::overlay(rest);
        }
        if let Some(n) = strip_prefix_any_case(name, "Transition").and_then(|v| v.parse::<usize>().ok())
            && (1..=4).contains(&n)
        {
            return Ok(Function::TransitionButton(n - 1));
        }
        Err(t!("functions.unknown_function", name = name))
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            Function::Transition(kind) => f.write_str(&kind.api_name()),
            Function::TransitionButton(n) => write!(f, "Transition{}", n + 1),
            Function::Overlay(n, action) => {
                let suffix = OverlayAction::ALL.iter().find(|(_, a)| *a == action).map_or("", |(s, _)| s);
                write!(f, "OverlayInput{}{suffix}", n + 1)
            }
            Function::OverlayAllOff => f.write_str("OverlayInputAllOff"),
            named => f.write_str(named.named().unwrap_or_default()),
        }
    }
}

fn volume_from_value(v: f32) -> f32 {
    (v / 100.0).clamp(0.0, 1.2)
}

fn parse_time(v: &str) -> Option<u64> {
    let mut total = 0f64;
    for part in v.split(':') {
        total = total * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    Some((total * 1000.0) as u64)
}

impl Engine {
    fn target(&self, a: &Args) -> Result<u64, String> {
        a.target(&self.state.lock().unwrap())
    }

    /// The type of the production clock a Production Clock input shows.
    fn set_clock_type(&self, a: &Args) -> Result<(), String> {
        let value = a.value.as_deref().unwrap_or_default();
        let kind = crate::production_clock::type_named(value)
            .ok_or_else(|| t!("functions.unknown_clock_type", value = value).to_string())?;
        let mut s = self.state.lock().unwrap();
        let id = a.target(&s)?;
        let Some(Kind::ProductionClock { clock }) = s.input(id).map(|i| i.kind.clone()) else {
            return Err(t!("functions.not_a_production_clock").into());
        };
        let c = s.project.clocks.get_mut(clock).ok_or(t!("functions.not_a_production_clock"))?;
        c.kind = kind;
        // At minutes a running show clock would look frozen, as in the Clocks window.
        if kind == ClockType::Show && c.precision == 0 {
            c.precision = 1;
        }
        Ok(())
    }

    fn with_input(&self, a: &Args, f: impl FnOnce(&mut Input)) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        let id = a.target(&s)?;
        s.input_mut(id).map(f).ok_or_else(|| t!("functions.input_not_found").to_string())
    }

    /// Runs a function by name, written in any case, as control surfaces and
    /// hand-written scripts vary. Unknown names are an error, not silence.
    pub fn call(self: &Arc<Self>, name: &str, a: &Args) -> Result<(), String> {
        use Function as F;
        let function: Function = name.parse()?;
        match function {
            F::Transition(kind) => return self.transition(kind, a),
            F::TransitionButton(n) => self.state.lock().unwrap().auto(Instant::now(), n),
            F::Overlay(slot, action) => return self.overlay_function(slot, action, a),
            F::OverlayAllOff => self.state.lock().unwrap().all_overlays_off(Instant::now()),
            F::CutDirect | F::ActiveInput => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                s.cut_to(id);
            }
            F::QuickPlay => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                s.quick_play(Instant::now(), id);
            }
            F::FadeToBlack => {
                let mut s = self.state.lock().unwrap();
                s.ftb = !s.ftb;
            }
            F::SetFader => {
                let v = a.number()? / 255.0;
                self.state.lock().unwrap().set_tbar(v);
            }
            F::PreviewInput => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                s.set_preview(id);
            }
            F::PreviewInputNext | F::PreviewInputPrevious => {
                let step = if function == F::PreviewInputNext { 1 } else { -1 };
                let mut s = self.state.lock().unwrap();
                let list: Vec<u64> = s.project.inputs.iter().map(|i| i.id).collect();
                if !list.is_empty() {
                    let at = s.project.preview.and_then(|p| list.iter().position(|i| *i == p));
                    let n = list.len() as i64;
                    let i = (at.map_or(0, |v| v as i64 + step) + n) % n;
                    s.set_preview(list[i as usize]);
                }
            }
            F::Play
            | F::Pause
            | F::PlayPause
            | F::Restart
            | F::Loop
            | F::LoopOn
            | F::LoopOff
            | F::SetPosition
            | F::NextItem
            | F::PreviousItem
            | F::NextPicture
            | F::PreviousPicture
            | F::SelectIndex => {
                return self.playback_function(function.named().unwrap_or_default(), a);
            }
            F::StartCountdown | F::StopCountdown | F::PauseCountdown | F::SetCountdown => {
                return self.countdown_function(function.named().unwrap_or_default(), a);
            }
            F::SetText => return self.set_text(a),
            // Without a value, the message is cleared.
            F::SetClockMessage => {
                let message = a.value.as_deref().unwrap_or_default().trim().to_string();
                self.state.lock().unwrap().clock_message = message;
            }
            F::SetClockType => return self.set_clock_type(a),
            F::SetInputName => {
                let v = a.value.clone().unwrap_or_default();
                self.with_input(a, |i| i.name = v)?;
            }
            F::SetZoom => {
                let v = a.number()?;
                self.with_input(a, |i| i.position.zoom = v)?;
            }
            F::SetPanX => {
                let v = a.number()?;
                self.with_input(a, |i| i.position.pan_x = v)?;
            }
            F::SetPanY => {
                let v = a.number()?;
                self.with_input(a, |i| i.position.pan_y = v)?;
            }
            F::SetAlpha => {
                let v = a.number()? / 255.0;
                self.with_input(a, |i| i.colour.alpha = v)?;
            }
            F::MirrorOn => self.with_input(a, |i| i.mirror = true)?,
            F::MirrorOff => self.with_input(a, |i| i.mirror = false)?,
            F::RemoveInput => {
                let id = self.target(a)?;
                self.close_input(id);
            }
            F::LayerOn | F::LayerOff | F::LayerOnOff => return self.layer_function(function, a),
            F::ListItemOn | F::ListItemOff | F::ListItemOnOff => return self.list_item_function(function, a),
            F::VirtualSet => return self.virtual_set_function(a),
            F::ApplyLayerTemplate => return self.layout_function(a),
            // Milliseconds, held to what memory allows at the project's size.
            F::SetVideoDelay => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                let ms = a.number()?.max(0.0) as u32;
                s.set_delay_ms(id, ms)?;
            }
            // The source by number, name or key; none without a value.
            F::SetVideoDelaySource => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                let source = match a.value.as_deref() {
                    None => None,
                    v => Some(resolve(&s, v).ok_or(t!("functions.input_not_found"))?),
                };
                s.set_delay_source(id, source)?;
            }
            F::Audio | F::AudioOn | F::AudioOff => {
                self.with_input(a, |i| {
                    i.audio.muted = match function {
                        F::AudioOn => false,
                        F::AudioOff => true,
                        _ => !i.audio.muted,
                    }
                })?;
            }
            F::AudioAuto | F::AudioAutoOn | F::AudioAutoOff => {
                self.with_input(a, |i| {
                    i.audio.follow = match function {
                        F::AudioAutoOn => true,
                        F::AudioAutoOff => false,
                        _ => !i.audio.follow,
                    }
                })?;
            }
            F::SetVolume => {
                let v = volume_from_value(a.number()?);
                self.with_input(a, |i| i.audio.volume = v)?;
            }
            F::SetBalance => {
                let v = a.number()?;
                self.with_input(a, |i| i.audio.balance = v)?;
            }
            F::SetGain => {
                let v = a.number()?;
                self.with_input(a, |i| i.audio.gain_db = v)?;
            }
            F::SetMasterVolume => {
                let v = volume_from_value(a.number()?);
                self.state.lock().unwrap().project.master_level = v;
            }
            F::MasterAudio | F::MasterAudioOn | F::MasterAudioOff => {
                let mut s = self.state.lock().unwrap();
                s.project.master_muted = match function {
                    F::MasterAudioOn => false,
                    F::MasterAudioOff => true,
                    _ => !s.project.master_muted,
                };
            }
            F::AudioBus | F::AudioBusOn | F::AudioBusOff => {
                let letter = a.value.as_deref().unwrap_or("M").to_uppercase();
                let bit = "MABCDEFG".find(&letter).ok_or(t!("functions.unknown_bus"))?;
                self.with_input(a, |i| {
                    let mask = 1u8 << bit;
                    i.audio.buses = match function {
                        F::AudioBusOn => i.audio.buses | mask,
                        F::AudioBusOff => i.audio.buses & !mask,
                        _ => i.audio.buses ^ mask,
                    };
                })?;
            }
            F::SoloAllOff => self.state.lock().unwrap().solo.clear(),
            F::Solo | F::SoloOn | F::SoloOff => {
                let mut s = self.state.lock().unwrap();
                let id = a.target(&s)?;
                let on = match function {
                    F::SoloOn => true,
                    F::SoloOff => false,
                    _ => !s.solo.contains(&id),
                };
                if on {
                    s.solo.insert(id);
                } else {
                    s.solo.remove(&id);
                }
            }
            F::StartRecording => {
                self.start_recording(&default_record_dir())?;
            }
            F::StopRecording => self.stop_recording(),
            F::StartStopRecording => {
                if self.is_recording() {
                    self.stop_recording();
                } else {
                    self.start_recording(&default_record_dir())?;
                }
            }
            F::StartStreaming => {
                self.start_streaming()?;
            }
            F::StopStreaming => self.stop_streaming(),
            F::StartStopStreaming => {
                if self.is_streaming() {
                    self.stop_streaming();
                } else {
                    self.start_streaming()?;
                }
            }
            F::StartMultiCorder => self.start_multi_live()?,
            F::StopMultiCorder => self.stop_multi(),
            F::StartStopMultiCorder => {
                if self.is_multi() {
                    self.stop_multi();
                } else {
                    self.start_multi_live()?;
                }
            }
            F::StartSRTOutput => {
                self.start_srt()?;
            }
            F::StopSRTOutput => self.stop_srt(),
            // Value: NDI, OMT or both ("NDI,OMT") to tick before starting, so
            // a show can be put on the network without the settings. Without
            // one, what is ticked in the project starts. Already sending, it
            // changes nothing: a tick then would only start at the next start.
            F::StartNetOutput => {
                if !self.is_net() {
                    self.tick_net_outputs(a.value.as_deref())?;
                    self.start_net()?;
                }
            }
            F::StopNetOutput => self.stop_net(),
            F::StartStopNetOutput => {
                if self.is_net() {
                    self.stop_net();
                } else {
                    self.tick_net_outputs(a.value.as_deref())?;
                    self.start_net()?;
                }
            }
            F::ReplayChangeSpeed
            | F::ReplayExportAllEvents
            | F::ReplayExportLastEvent
            | F::ReplayExportSelectedEvents
            | F::ReplayLastEventSingleCameraOn
            | F::ReplayMarkCancel
            | F::ReplayMarkIn
            | F::ReplayMarkInOut
            | F::ReplayMarkOut
            | F::ReplayPause
            | F::ReplayPlay
            | F::ReplayPlayEvent
            | F::ReplayPlayLastEvent
            | F::ReplayPlayPause
            | F::ReplayPlaySelectedEvent
            | F::ReplayQuadModeOff
            | F::ReplayQuadModeOn
            | F::ReplaySelectFirstEvent
            | F::ReplaySelectLastEvent
            | F::ReplaySelectNextEvent
            | F::ReplaySelectPreviousEvent
            | F::ReplaySelectedEventSingleCameraOn
            | F::ReplaySetSpeed
            | F::ReplayStartRecording
            | F::ReplayStartStopRecording
            | F::ReplayStopEvents
            | F::ReplayStopRecording
            | F::ReplayToggleQuadMode
            | F::ReplayUpdateSelectedSpeedFromValue => {
                return self.replay_function(function, a);
            }
            F::StartShowClock => self.state.lock().unwrap().clock.start(Instant::now()),
            F::PauseShowClock => self.state.lock().unwrap().clock.pause(Instant::now()),
            F::StartPauseShowClock => self.state.lock().unwrap().clock.toggle(Instant::now()),
            F::ResetShowClock => self.state.lock().unwrap().clock.reset(),
            F::StartPlayList => {
                let mut s = self.state.lock().unwrap();
                s.playlist_on = true;
                s.playlist_index = 0;
                s.playlist_next = None;
            }
            F::StopPlayList => self.state.lock().unwrap().playlist_on = false,
            F::NextPlayListEntry => self.playlist_step(),
            F::Undo => {
                self.undo();
            }
            F::ScriptStart => {
                let wanted = a.value.clone().unwrap_or_default();
                let script = {
                    let s = self.state.lock().unwrap();
                    s.project.scripts.iter().find(|x| x.name == wanted).cloned()
                };
                // A Rhai script that does not compile is an error here, with its line.
                self.start_script(&script.ok_or(t!("functions.script_not_found"))?)?;
            }
            F::ScriptStopAll => {
                self.script_stop.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn start_multi_live(&self) -> Result<(), String> {
        let ids: Vec<u64> = {
            let s = self.state.lock().unwrap();
            let live = s.project.inputs.iter().filter(|i| i.kind.is_recordable());
            live.map(|i| i.id).collect()
        };
        self.start_multi(&default_record_dir(), &ids, AudioPick::MASTER).map(|_| ())
    }

    /// `Fade` and friends: with an input, that input goes through Preview.
    fn transition(&self, kind: TransKind, a: &Args) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        if a.input.is_some() {
            let id = resolve(&s, a.input.as_deref()).ok_or(t!("functions.input_not_found"))?;
            s.set_preview(id);
        }
        s.run_transition(Instant::now(), kind, a.duration.unwrap_or(1000));
        Ok(())
    }

    /// OverlayInput1, OverlayInput1In, OverlayInput1Out, OverlayInput1Off, OverlayInput1Last.
    fn overlay_function(&self, slot: usize, action: OverlayAction, a: &Args) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        let id = a.target(&s);
        match action {
            OverlayAction::Toggle => s.toggle_overlay(Instant::now(), slot, id?),
            OverlayAction::In => s.set_overlay(Instant::now(), slot, Some(id?)),
            OverlayAction::Out | OverlayAction::Off => s.set_overlay(Instant::now(), slot, None),
            OverlayAction::Last => s.overlay_button(Instant::now(), slot),
        }
        Ok(())
    }

    fn playback_function(&self, name: &str, a: &Args) -> Result<(), String> {
        let id = self.target(a)?;
        let rt = self.rt(id).ok_or(t!("functions.input_not_found"))?;
        match name {
            "Play" => rt.control(Transport::Play),
            "Pause" => rt.control(Transport::Pause),
            "PlayPause" => rt.control(Transport::Toggle),
            "Restart" => rt.control(Transport::Seek(0)),
            // A negative position or index asks for nothing.
            "SetPosition" => {
                if let Ok(at) = u64::try_from(a.number()? as i64) {
                    rt.control(Transport::Seek(at));
                }
            }
            "SelectIndex" => {
                if let Ok(n) = u64::try_from(a.number()? as i64 - 1) {
                    rt.control(Transport::Select(n));
                }
            }
            "NextItem" | "PreviousItem" | "NextPicture" | "PreviousPicture" => {
                let step = if name.starts_with("Next") { 1 } else { -1 };
                let count = rt.items().max(1) as i64;
                let at = rt.item() as i64 + step;
                // A presentation stops at its ends, as in PowerPoint: one click
                // too many must not put the title slide back on air.
                let slides = matches!(
                    self.state.lock().unwrap().input(id).map(|i| &i.kind),
                    Some(Kind::PowerPoint { .. })
                );
                let to = if slides { at.clamp(0, count - 1) } else { (at + count) % count };
                let chosen = rt.chosen_next().filter(|_| slides && step > 0);
                rt.control(Transport::Select(chosen.unwrap_or(to as u64)));
            }
            _ => {
                {
                    let mut s = self.state.lock().unwrap();
                    if let Some(Kind::Video { looped, .. }) = s.input_mut(id).map(|i| &mut i.kind) {
                        *looped = match name {
                            "LoopOn" => true,
                            "LoopOff" => false,
                            _ => !*looped,
                        };
                    }
                }
                self.restart_input(id, true);
            }
        }
        Ok(())
    }

    fn countdown_function(&self, name: &str, a: &Args) -> Result<(), String> {
        let id = self.target(a)?;
        let rt = self.rt(id).ok_or(t!("functions.input_not_found"))?;
        match name {
            "StartCountdown" => rt.control(Transport::Play),
            "PauseCountdown" => rt.control(Transport::Pause),
            "StopCountdown" => rt.control(Transport::Stop),
            _ => {
                let v = a.value.as_deref().unwrap_or("");
                let ms = parse_time(v).ok_or_else(|| t!("functions.unreadable_duration", value = v))?;
                rt.control(Transport::Length(ms));
            }
        }
        Ok(())
    }

    fn set_text(&self, a: &Args) -> Result<(), String> {
        let value = a.value.clone().unwrap_or_default();
        let second =
            a.selected_name.as_deref().is_some_and(|n| n.to_lowercase().contains("sub") || n.ends_with('1'));
        let id = {
            let mut s = self.state.lock().unwrap();
            let id = a.target(&s)?;
            let kind = s.input_mut(id).map(|i| &mut i.kind).ok_or(t!("functions.input_not_found"))?;
            let Kind::Title { text, sub, .. } = kind else {
                return Err(t!("functions.not_a_title").into());
            };
            *(if second { sub } else { text }) = value;
            id
        };
        self.restart_input(id, true);
        Ok(())
    }

    fn layer_function(&self, function: Function, a: &Args) -> Result<(), String> {
        let n = a.number()? as usize;
        self.with_input(a, |i| {
            if let Some(l) = n.checked_sub(1).and_then(|n| i.layers.get_mut(n)) {
                l.visible = match function {
                    Function::LayerOn => true,
                    Function::LayerOff => false,
                    _ => !l.visible,
                };
            }
        })
    }

    /// Switches a list's item on or off, by its number in the list from 1,
    /// counting the items switched off.
    fn list_item_function(&self, function: Function, a: &Args) -> Result<(), String> {
        let n = a.number()? as i64;
        let id = {
            let mut s = self.state.lock().unwrap();
            let id = a.target(&s)?;
            let Some(Kind::List { items, .. }) = s.input_mut(id).map(|i| &mut i.kind) else {
                return Err(t!("functions.not_a_list").into());
            };
            let item = usize::try_from(n - 1)
                .ok()
                .and_then(|n| items.get_mut(n))
                .ok_or_else(|| t!("functions.no_such_item", n = n))?;
            let enabled = match function {
                Function::ListItemOn => true,
                Function::ListItemOff => false,
                _ => !item.enabled,
            };
            if enabled == item.enabled {
                return Ok(());
            }
            item.enabled = enabled;
            id
        };
        self.restart_input(id, true);
        Ok(())
    }

    /// Moves a virtual set's camera to a preset, by number from 1 or by name.
    /// A Duration replaces the set's own move time; 0 cuts straight there.
    fn virtual_set_function(&self, a: &Args) -> Result<(), String> {
        let wanted = a.value.as_deref().unwrap_or("").trim();
        let mut s = self.state.lock().unwrap();
        let id = a.target(&s)?;
        let Some(Kind::VirtualSet { cameras, .. }) = s.input(id).map(|i| &i.kind) else {
            return Err(t!("functions.not_a_set").into());
        };
        let n = match wanted.parse::<usize>() {
            Ok(n) => n.checked_sub(1),
            Err(_) => cameras.iter().position(|c| {
                c.name.eq_ignore_ascii_case(wanted)
                    || crate::sets::camera_label(&c.name).eq_ignore_ascii_case(wanted)
            }),
        };
        let n = n
            .filter(|n| *n < cameras.len())
            .ok_or_else(|| t!("functions.camera_not_found", name = wanted))?;
        s.set_camera(id, n, a.duration, Instant::now());
        Ok(())
    }

    /// Moves an input's layers to a built-in layout (`SideBySide`...) or to
    /// one of the operator's templates by name, gliding over a Duration.
    fn layout_function(&self, a: &Args) -> Result<(), String> {
        let wanted = a.value.as_deref().unwrap_or("").trim();
        let mut s = self.state.lock().unwrap();
        let id = a.target(&s)?;
        let layout = crate::layouts::find(wanted, &s.project.layer_templates)
            .ok_or_else(|| t!("functions.layout_not_found", name = wanted))?;
        if s.input(id).is_none_or(|i| i.layers.is_empty()) {
            return Err(t!("functions.no_layers").into());
        }
        s.apply_layout(id, &layout, a.duration.unwrap_or(0), Instant::now());
        Ok(())
    }
}

pub(crate) fn default_record_dir() -> String {
    crate::platform::videos_dir().join("LiveCraft").to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_resolve_by_number_name_and_key() {
        let s = State::new(Project::sample(), Instant::now());
        assert_eq!(resolve(&s, Some("1")), Some(1));
        assert_eq!(resolve(&s, Some("0")), Some(8));
        assert_eq!(resolve(&s, Some("-1")), Some(7));
        assert_eq!(resolve(&s, Some("CAM 2")), Some(2));
        let key = s.input(3).unwrap().key_id();
        assert_eq!(resolve(&s, Some(&key)), Some(3));
        assert_eq!(resolve(&s, Some("nobody")), None);
    }

    #[test]
    fn countdown_times_read_as_clock_values() {
        assert_eq!(parse_time("00:01:30"), Some(90_000));
        assert_eq!(parse_time("45"), Some(45_000));
        assert_eq!(parse_time("x"), None);
    }

    /// Every function reads back from its own name, in any case.
    #[test]
    fn every_function_name_reads_back_as_its_function() {
        let mut all: Vec<Function> = Function::NAMED.iter().map(|(_, f)| *f).collect();
        all.extend(TransKind::ALL.map(Function::Transition));
        all.extend((0..8).map(|n| Function::Transition(TransKind::Stinger(n))));
        all.extend((0..4).map(Function::TransitionButton));
        for slot in 0..8 {
            all.extend(OverlayAction::ALL.map(|(_, action)| Function::Overlay(slot, action)));
        }
        all.push(Function::OverlayAllOff);
        for f in all {
            let name = f.to_string();
            assert_eq!(name.parse::<Function>(), Ok(f), "{name}");
            assert_eq!(name.to_lowercase().parse::<Function>(), Ok(f), "{name}");
            assert_eq!(name.to_uppercase().parse::<Function>(), Ok(f), "{name}");
        }
        for (name, f) in Function::NAMED {
            assert_eq!(f.to_string(), *name);
        }
        for wrong in ["", "Stinger9", "Transition5", "OverlayInput9", "OverlayInput1Up", "PasUneFonction"] {
            assert!(wrong.parse::<Function>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn list_items_are_switched_on_and_off_by_number() {
        let mut p = Project::blank();
        let items = ["a.mp4", "b.mp4", "c.mp4"].map(ListItem::new).to_vec();
        let kind = Kind::List { items, auto_next: true, auto_first: false, looped: false, shuffle: false };
        p.inputs = vec![Input::new(1, "Liste", kind), Input::new(2, "Caméra", Kind::Bars)];
        let engine = Engine::start(p);
        let enabled = || match &engine.state.lock().unwrap().input(1).unwrap().kind {
            Kind::List { items, .. } => items.iter().map(|i| i.enabled).collect::<Vec<_>>(),
            _ => unreachable!(),
        };
        let at = |n: &str| Args::new().input("Liste").value(n);
        engine.call("ListItemOff", &at("2")).unwrap();
        assert_eq!(enabled(), [true, false, true]);
        engine.call("ListItemOnOff", &at("1")).unwrap();
        assert_eq!(enabled(), [false, false, true]);
        engine.call("ListItemOn", &at("2")).unwrap();
        engine.call("listitemonoff", &at("1")).unwrap();
        assert_eq!(enabled(), [true, true, true]);
        assert!(engine.call("ListItemOff", &at("4")).is_err(), "there is no fourth item");
        assert!(engine.call("ListItemOff", &at("0")).is_err());
        assert!(engine.call("ListItemOff", &Args::new().input("Caméra").value("1")).is_err());
        engine.shutdown();
    }

    /// The presenter's message is set and cleared by function, and the
    /// Production Clock input's picture changes with it; the clock's type is
    /// set by function too, and the XML state carries both.
    #[test]
    fn the_presenter_message_and_the_clock_type_are_set_by_function() {
        let mut p = Project::blank();
        (p.out_w, p.out_h) = (320, 180);
        p.inputs = vec![
            Input::new(1, "Horloge", Kind::ProductionClock { clock: 0 }),
            Input::new(2, "Caméra", Kind::Bars),
        ];
        let engine = Engine::start(p);
        let rt = engine.rt(1).unwrap();
        let under_the_clock = || {
            rt.latest().map(|f| {
                let (w, rows) = (f.w, f.h * 66 / 100..f.h * 84 / 100);
                rows.flat_map(|y| (0..w).map(move |x| (y * w + x) * 4)).filter(|&i| f.data[i] > 100).count()
            })
        };
        let until = |what: &str, ok: &dyn Fn() -> bool| {
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while !ok() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        until("the clock is drawn", &|| under_the_clock().is_some());
        assert_eq!(under_the_clock(), Some(0), "no message yet");

        engine.call("SetClockMessage", &Args::new().value("Wrap up")).unwrap();
        until("the message is drawn", &|| under_the_clock().is_some_and(|n| n > 50));
        assert!(engine.xml_state().contains("<clocks message=\"Wrap up\">"));

        engine.call("setclocktype", &Args::new().input("Horloge").value("show")).unwrap();
        assert_eq!(engine.state.lock().unwrap().project.clocks[0].kind, ClockType::Show);
        assert!(engine.xml_state().contains("<clock number=\"1\" type=\"Show\">"));
        assert!(
            engine.call("SetClockType", &Args::new().input("Caméra").value("Show")).is_err(),
            "not a clock"
        );
        assert!(engine.call("SetClockType", &Args::new().input("Horloge").value("Sablier")).is_err());

        engine.call("SetClockMessage", &Args::new()).unwrap();
        until("the message is cleared", &|| under_the_clock() == Some(0));
        assert!(engine.xml_state().contains("<clocks message=\"\">"));
        engine.shutdown();
    }

    #[test]
    fn a_video_delay_is_pointed_and_timed_by_name() {
        let mut p = Project::blank();
        p.inputs = vec![
            Input::new(1, "Caméra", Kind::Bars),
            Input::new(2, "Retard", Kind::VideoDelay { source: None, ms: 0 }),
        ];
        let engine = Engine::start(p);
        let kind = || engine.state.lock().unwrap().input(2).unwrap().kind.clone();
        let call =
            |name: &str, input: &str, value: &str| engine.call(name, &Args::new().input(input).value(value));
        call("SetVideoDelaySource", "Retard", "Caméra").unwrap();
        call("setvideodelay", "2", "1500").unwrap();
        assert_eq!(kind(), Kind::VideoDelay { source: Some(1), ms: 1500 });
        assert!(call("SetVideoDelaySource", "2", "2").is_err(), "never itself");
        assert!(call("SetVideoDelaySource", "2", "Personne").is_err());
        assert!(call("SetVideoDelay", "1", "100").is_err(), "not a delay");
        call("SetVideoDelay", "2", "999999").unwrap();
        assert_eq!(kind(), Kind::VideoDelay { source: Some(1), ms: 10_000 }, "held to ten seconds");
        call("SetVideoDelaySource", "2", "").unwrap();
        assert_eq!(kind(), Kind::VideoDelay { source: None, ms: 10_000 });
        engine.shutdown();
    }

    /// A built-in layout or one of the operator's, by name, at once or gliding.
    #[test]
    fn a_layout_is_applied_by_name_with_an_optional_glide() {
        let mut p = Project::blank();
        p.inputs = vec![
            Input::new(1, "Caméra", Kind::Bars),
            Input::new(2, "Écran", Kind::Bars),
            Input::new(3, "Scène", Kind::Scene)
                .with_layers(vec![Layer::new(1, Placement::FULL), Layer::new(2, Placement::FULL)]),
        ];
        p.layer_templates = vec![LayerTemplate {
            name: "Coin".into(),
            layers: vec![Layer::new(0, Placement { x: 0.5, y: 0.5, scale: 0.5 })],
        }];
        let engine = Engine::start(p);
        let call = |value: &str, duration: Option<u32>| {
            let mut a = Args::new().input("Scène").value(value);
            a.duration = duration;
            engine.call("ApplyLayerTemplate", &a)
        };
        call("splittopbottom", None).unwrap();
        let layers = || engine.state.lock().unwrap().input(3).unwrap().layers.clone();
        assert_eq!(
            layers()[1].crop,
            crate::layouts::Builtin::named("SplitTopBottom").unwrap().layers()[1].crop
        );
        assert_eq!((layers()[0].input, layers()[1].input), (1, 2), "the pictures stay");
        assert!(engine.state.lock().unwrap().layer_glides.is_empty(), "no Duration, no glide");
        call("Coin", Some(60_000)).unwrap();
        assert_eq!(layers()[0].placement, Placement { x: 0.5, y: 0.5, scale: 0.5 });
        assert!(engine.state.lock().unwrap().layer_glides.contains_key(&3));
        assert!(call("Nulle part", None).is_err());
        let bare = Args::new().input("Caméra").value("SideBySide");
        assert!(engine.call("ApplyLayerTemplate", &bare).is_err(), "no layers");
        engine.shutdown();
    }

    #[test]
    fn argument_keys_ignore_case_and_both_spellings_of_the_selected_name() {
        let (a, problems) = Args::from_pairs([("input", "3"), ("DURATION", "500"), ("SelectedName", "Sub")]);
        assert_eq!(a.input.as_deref(), Some("3"));
        assert_eq!(a.duration, Some(500));
        assert_eq!(a.selected_name.as_deref(), Some("Sub"));
        assert!(problems.is_empty());
        let (a, problems) =
            Args::from_pairs([("selected_name", "x"), ("Function", "Cut"), ("Duration", "vite")]);
        assert_eq!(a.selected_name.as_deref(), Some("x"));
        assert_eq!(a.duration, None);
        let expected = [ArgProblem::UnknownKey("Function".into()), ArgProblem::BadDuration("vite".into())];
        assert_eq!(problems, expected);
    }
}
