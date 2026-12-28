//! The list of NDI and OMT outputs: what a project saves of it, starting and
//! stopping them one by one or together, and handing each its picture and its
//! sound. One sender is `net_out.rs`.
//!
//! Lock order: `net_starting`, then `state`, then `net`. The loops hold `net`
//! only to read what is wanted or to hand it over, never while composing.

use crate::engine::Engine;
use crate::frame::Frame;
use crate::model::{BUS_LETTERS, Route};
use crate::net_out::NetOut;
use crate::netvideo::Net;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// The most outputs the list takes.
pub const NET_OUTS: usize = 8;

/// The name of an output left without one.
const NO_NAME: &str = "LiveCraft";

/// How long a start waits for a sender just stopped to let go of its name.
const NAME_WAIT: Duration = Duration::from_secs(5);

/// The sound sent with an output's picture.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NetSound {
    #[default]
    Master,
    /// One bus, 1 to `BUSES` for A to G.
    Bus(u8),
    /// The sound of the input its route shows, as the input treats it and
    /// before its fader: heard even muted or off air. Master on another route.
    Input,
}

impl NetSound {
    /// The input whose own sound goes with `route`, if that is what is sent.
    pub fn own_input(self, route: Route) -> Option<u64> {
        match (self, route) {
            (NetSound::Input, Route::Input(id)) => Some(id),
            _ => None,
        }
    }
}

/// A picture and its sound, offered on the network as an NDI or OMT source.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct NetOutCfg {
    pub enabled: bool,
    pub net: Net,
    /// What receivers see after the computer's name.
    pub name: String,
    pub route: Route,
    pub sound: NetSound,
}

impl Default for NetOutCfg {
    fn default() -> Self {
        Self::new(Net::Ndi, NO_NAME)
    }
}

impl NetOutCfg {
    pub fn new(net: Net, name: &str) -> Self {
        Self { enabled: false, net, name: name.into(), route: Route::Output, sound: NetSound::Master }
    }

    /// The name it is sent under.
    pub fn sent_name(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() { NO_NAME } else { name }
    }

    /// Nothing may keep pointing at an input that closed: the program is sent
    /// instead, as SRT does.
    pub fn forget_input(&mut self, id: u64) {
        forget_input(&mut self.route, &mut self.sound, id);
    }
}

fn forget_input(route: &mut Route, sound: &mut NetSound, id: u64) {
    if *route == Route::Input(id) {
        *route = Route::Output;
        if *sound == NetSound::Input {
            *sound = NetSound::Master;
        }
    }
}

/// Two senders of one kind cannot share a name. Capitals do not tell them
/// apart: a person picking a source would not either.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The outputs of a project, in their order.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(from = "SavedNetOuts", into = "SavedNetOuts")]
pub struct NetOuts(Vec<NetOutCfg>);

impl Default for NetOuts {
    /// One of each, off, as a project always had.
    fn default() -> Self {
        Self(Net::ALL.map(|net| NetOutCfg::new(net, NO_NAME)).into())
    }
}

impl Deref for NetOuts {
    type Target = Vec<NetOutCfg>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for NetOuts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl NetOuts {
    /// Adds an NDI output of the program under a name still free, unless the
    /// list is full.
    pub fn add(&mut self) {
        if self.len() >= NET_OUTS {
            return;
        }
        let free = |name: &str| !self.iter().any(|o| o.net == Net::Ndi && same_name(o.sent_name(), name));
        let numbered = (2..).map(|n| format!("{NO_NAME} {n}"));
        let name = std::iter::once(NO_NAME.to_string()).chain(numbered).find(|n| free(n)).unwrap_or_default();
        self.push(NetOutCfg::new(Net::Ndi, &name));
    }

    /// The first other output that output `n` cannot run beside, as both would
    /// be the same source.
    pub fn clash(&self, n: usize) -> Option<usize> {
        let it = self.get(n)?;
        self.iter()
            .enumerate()
            .position(|(k, o)| k != n && o.net == it.net && same_name(o.sent_name(), it.sent_name()))
    }
}

/// The list as a file holds it. Before there was a list, a project had one NDI
/// and one OMT output of the program with Master: they become its first two.
/// Both are still written, so that an earlier LiveCraft opening a newer
/// project finds the first output of each kind that it could have made.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SavedNetOuts {
    net_outs: Option<Vec<NetOutCfg>>,
    ndi_out: SingleNetOut,
    omt_out: SingleNetOut,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct SingleNetOut {
    enabled: bool,
    name: String,
}

impl Default for SingleNetOut {
    fn default() -> Self {
        Self { enabled: false, name: NO_NAME.into() }
    }
}

impl From<SavedNetOuts> for NetOuts {
    fn from(saved: SavedNetOuts) -> Self {
        let mut list = saved.net_outs.unwrap_or_else(|| {
            let single =
                |net, o: SingleNetOut| NetOutCfg { enabled: o.enabled, ..NetOutCfg::new(net, &o.name) };
            vec![single(Net::Ndi, saved.ndi_out), single(Net::Omt, saved.omt_out)]
        });
        list.truncate(NET_OUTS);
        Self(list)
    }
}

impl From<NetOuts> for SavedNetOuts {
    fn from(list: NetOuts) -> Self {
        let single = |net| {
            let plain =
                |o: &&NetOutCfg| o.net == net && o.route == Route::Output && o.sound == NetSound::Master;
            let first = list.iter().find(plain);
            first.map_or(SingleNetOut::default(), |o| SingleNetOut {
                enabled: o.enabled,
                name: o.name.clone(),
            })
        };
        Self { ndi_out: single(Net::Ndi), omt_out: single(Net::Omt), net_outs: Some(list.0) }
    }
}

/// What a function's value names.
#[derive(Default, Debug, PartialEq)]
struct Named {
    kinds: Vec<Net>,
    /// Places in the list.
    outs: Vec<usize>,
}

/// Reads "NDI", "OMT" or both, in any case and split by a comma, a space or a
/// plus; or outputs by their number (1 and up) or their name, split by commas.
/// A kind comes before a number, and a number before a name. An NDI and an OMT
/// output may share a name, which then means both. `None` for one it does not
/// know.
fn read_named(value: &str, list: &[NetOutCfg]) -> Option<Named> {
    let kind = |w: &str| Net::ALL.into_iter().find(|n| n.label().eq_ignore_ascii_case(w));
    let words = value.split([',', ' ', '+']).filter(|w| !w.is_empty());
    if let Some(kinds) = words.map(kind).collect() {
        return Some(Named { kinds, outs: Vec::new() });
    }
    let read = |w: &str, named: &mut Named| {
        let w = w.trim();
        if let Some(net) = kind(w) {
            named.kinds.push(net);
            return true;
        }
        if let Some(n) = w.parse().ok().filter(|n| (1..=list.len()).contains(n)) {
            named.outs.push(n - 1);
            return true;
        }
        let before = named.outs.len();
        named.outs.extend((0..list.len()).filter(|n| same_name(list[*n].sent_name(), w)));
        named.outs.len() > before
    };
    // A name may hold a comma.
    let mut whole = Named::default();
    if read(value, &mut whole) {
        return Some(whole);
    }
    let mut each = Named::default();
    value.split(',').filter(|w| !w.trim().is_empty()).all(|w| read(w, &mut each)).then_some(each)
}

fn named_in(value: Option<&str>, list: &[NetOutCfg]) -> Result<Named, String> {
    let value = value.unwrap_or_default();
    read_named(value, list).ok_or_else(|| t!("outputs.net_unknown", value = value))
}

/// Senders being destroyed in the background, by what they were sent as: a
/// name stays taken until its sender is gone.
struct Teardowns {
    names: Mutex<Vec<(Net, String)>>,
    gone: Condvar,
}

impl Teardowns {
    const fn new() -> Self {
        Self { names: Mutex::new(Vec::new()), gone: Condvar::new() }
    }

    /// Drops `sender` on a thread of its own: it waits for its last picture to
    /// leave, which neither the window nor another sender waits for.
    fn take<T: Send + 'static>(&'static self, net: Net, name: String, sender: T) {
        self.names.lock().unwrap().push((net, name.clone()));
        thread::spawn(move || {
            drop(sender);
            let mut names = self.names.lock().unwrap();
            if let Some(at) = names.iter().position(|(k, n)| *k == net && *n == name) {
                names.swap_remove(at);
            }
            self.gone.notify_all();
        });
    }

    /// Returns when none of `wanted` is still held, or after `limit`.
    fn wait_for(&self, wanted: &[(Net, &str)], limit: Duration) {
        let held = |names: &mut Vec<(Net, String)>| {
            names.iter().any(|(net, n)| wanted.iter().any(|(k, w)| k == net && same_name(n, w)))
        };
        drop(self.gone.wait_timeout_while(self.names.lock().unwrap(), limit, held).unwrap());
    }
}

static TEARDOWNS: Teardowns = Teardowns::new();

fn stop_in_background(list: impl IntoIterator<Item = NetOut>) {
    for out in list {
        TEARDOWNS.take(out.net, out.name.clone(), out);
    }
}

/// One output sending now, for the window and the XML state.
pub struct NetStatus {
    /// Its place in the list, `None` once a project without it was opened.
    pub entry: Option<usize>,
    pub net: Net,
    /// The name it started with.
    pub name: String,
    pub connections: u32,
}

impl Engine {
    pub fn is_net(&self) -> bool {
        !self.net.lock().unwrap().is_empty()
    }

    /// The outputs sending now, in the order of the list.
    pub fn net_status(&self) -> Vec<NetStatus> {
        let status = |o: &NetOut| NetStatus {
            entry: o.entry,
            net: o.net,
            name: o.name.clone(),
            connections: o.connections(),
        };
        self.net.lock().unwrap().iter().map(status).collect()
    }

    /// Starts every ticked output that is not already sending; those that are
    /// go on. Returns how many started.
    pub fn start_net(&self) -> Result<usize, String> {
        self.start_net_as(None, NetOut::start)
    }

    /// `StartNetOutput`. A kind ("NDI", "OMT", "NDI,OMT") starts everything
    /// ticked, after ticking the first of that kind when none of it is, so a
    /// show can be put on the network without the settings. A number or a name
    /// ticks and starts that output alone.
    pub(crate) fn start_net_named(&self, value: Option<&str>) -> Result<usize, String> {
        self.start_net_as(value, NetOut::start)
    }

    fn start_net_as(
        &self,
        value: Option<&str>,
        open: impl Fn(Net, &str, u32) -> Result<NetOut, String>,
    ) -> Result<usize, String> {
        // One start at a time, or two would both open an output seen idle.
        let _starting = self.net_starting.lock().unwrap();
        let (wanted, fps) = {
            let mut s = self.state.lock().unwrap();
            let fps = s.project.fps;
            let list = &mut s.project.net_outs;
            let named = named_in(value, list)?;
            if let Some(net) = named.kinds.iter().find(|net| !list.iter().any(|o| o.net == **net)) {
                return Err(t!("outputs.net_none_of_kind", net = net.label()));
            }
            for net in &named.kinds {
                if !list.iter().any(|o| o.net == *net && o.enabled)
                    && let Some(first) = list.iter_mut().find(|o| o.net == *net)
                {
                    first.enabled = true;
                }
            }
            named.outs.iter().for_each(|n| list[*n].enabled = true);
            let alone = named.kinds.is_empty() && !named.outs.is_empty();
            let asked = |n: usize| if alone { named.outs.contains(&n) } else { list[n].enabled };
            let running = self.net.lock().unwrap();
            let mut taken: Vec<(Net, String)> = running.iter().map(|o| (o.net, o.name.clone())).collect();
            let mut wanted = Vec::new();
            for n in (0..list.len()).filter(|n| asked(*n)) {
                if running.iter().any(|o| o.entry == Some(n)) {
                    continue;
                }
                let (net, name) = (list[n].net, list[n].sent_name().to_string());
                if taken.iter().any(|(k, t)| *k == net && same_name(t, &name)) {
                    return Err(t!("outputs.net_same_name", net = net.label(), name = name));
                }
                taken.push((net, name.clone()));
                wanted.push((n, net, name));
            }
            if wanted.is_empty() && running.is_empty() {
                return Err(t!("outputs.net_none_ticked").into());
            }
            (wanted, fps)
        };
        let names: Vec<(Net, &str)> = wanted.iter().map(|(_, net, name)| (*net, name.as_str())).collect();
        TEARDOWNS.wait_for(&names, NAME_WAIT);
        let mut started = Vec::new();
        for (n, net, name) in &wanted {
            match open(*net, name, fps) {
                Ok(mut out) => {
                    out.entry = Some(*n);
                    started.push(out);
                }
                Err(e) => {
                    stop_in_background(started);
                    return Err(e);
                }
            }
        }
        // What each sends is read again here: an input closed meanwhile is no
        // longer in the list, and one closed from now on finds these running.
        let s = self.state.lock().unwrap();
        started.iter_mut().for_each(|o| o.follow(&s.project.net_outs));
        let mut net = self.net.lock().unwrap();
        net.extend(started);
        net.sort_by_key(|o| o.entry.unwrap_or(usize::MAX));
        Ok(wanted.len())
    }

    /// The window does not wait for them to be gone.
    fn stop_net_where(&self, which: impl Fn(&NetOut) -> bool) {
        let list: Vec<NetOut> = self.net.lock().unwrap().extract_if(.., |o| which(o)).collect();
        stop_in_background(list);
    }

    /// `StopNetOutput`: a number or a name stops that output alone. Without a
    /// value, or with a kind, all stop, as when there was one of each.
    pub(crate) fn stop_net_named(&self, value: Option<&str>) -> Result<(), String> {
        let named = named_in(value, &self.state.lock().unwrap().project.net_outs)?;
        let all = named.outs.is_empty() || !named.kinds.is_empty();
        self.stop_net_where(|o| all || o.entry.is_some_and(|n| named.outs.contains(&n)));
        Ok(())
    }

    /// `StartStopNetOutput`: stops what `stop_net_named` would, if any of it
    /// is sending, and starts it otherwise.
    pub(crate) fn toggle_net_named(&self, value: Option<&str>) -> Result<(), String> {
        let named = named_in(value, &self.state.lock().unwrap().project.net_outs)?;
        let all = named.outs.is_empty() || !named.kinds.is_empty();
        let on = |o: &NetOut| all || o.entry.is_some_and(|n| named.outs.contains(&n));
        let running = self.net.lock().unwrap().iter().any(on);
        if running { self.stop_net_named(value) } else { self.start_net_named(value).map(|_| ()) }
    }

    /// Takes output `n` out of the list, stopping it if it sends.
    pub fn remove_net_out(&self, n: usize) {
        let _starting = self.net_starting.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        if n >= s.project.net_outs.len() {
            return;
        }
        s.project.net_outs.remove(n);
        self.stop_net_where(|o| o.entry == Some(n));
        for out in self.net.lock().unwrap().iter_mut() {
            out.entry = out.entry.map(|k| if k > n { k - 1 } else { k });
        }
    }

    /// Gives the running outputs the picture and the sound now set for them.
    /// Their kind and name stay until they start again.
    pub fn follow_net_settings(&self) {
        let s = self.state.lock().unwrap();
        self.net.lock().unwrap().iter_mut().for_each(|o| o.follow(&s.project.net_outs));
    }

    /// Before another project opens: an output showing an input stops, as its
    /// number may be another input's there.
    pub(crate) fn stop_net_inputs(&self) {
        self.stop_net_where(|o| matches!(o.route, Route::Input(_)));
    }

    /// After another project opened: each output still sending takes the
    /// settings of the one of its kind and name there. Without one it goes on
    /// as it was, until everything is stopped.
    pub(crate) fn match_net_outs(&self) {
        let s = self.state.lock().unwrap();
        let list = &s.project.net_outs;
        for out in self.net.lock().unwrap().iter_mut() {
            out.entry = list.iter().position(|c| c.net == out.net && same_name(c.sent_name(), &out.name));
            out.follow(list);
        }
    }

    /// A closed input's picture gives way to the program where it is sent.
    pub(crate) fn net_forget_input(&self, id: u64) {
        for out in self.net.lock().unwrap().iter_mut() {
            forget_input(&mut out.route, &mut out.sound, id);
        }
    }

    /// The running outputs, by number, and what each shows.
    pub(crate) fn net_routes(&self) -> Vec<(u64, Route)> {
        self.net.lock().unwrap().iter().map(|o| (o.id, o.route)).collect()
    }

    /// Hands each picture to the output it was made for, if it still runs.
    pub(crate) fn hand_net_pictures(&self, made: Vec<(u64, Arc<Frame>)>) {
        let net = self.net.lock().unwrap();
        for (id, picture) in made {
            if let Some(out) = net.iter().find(|o| o.id == id) {
                out.push_video(picture);
            }
        }
    }

    /// The inputs whose own sound is sent.
    pub(crate) fn net_own_sounds(&self) -> Vec<u64> {
        self.net.lock().unwrap().iter().filter_map(|o| o.sound.own_input(o.route)).collect()
    }

    /// Hands each output its block of sound. `own` holds that of the inputs
    /// `net_own_sounds` asked for; one that is not playing is silent.
    pub(crate) fn feed_net_sound(&self, buses: &[Vec<f32>], own: &HashMap<u64, Vec<f32>>) {
        for out in self.net.lock().unwrap().iter() {
            match (out.sound.own_input(out.route), out.sound) {
                (Some(id), _) => match own.get(&id) {
                    Some(block) => out.push_audio(block),
                    None => out.push_audio(&vec![0.0; buses[0].len()]),
                },
                (None, NetSound::Bus(b)) => out.push_audio(buses.get(b as usize).unwrap_or(&buses[0])),
                (None, _) => out.push_audio(&buses[0]),
            }
        }
    }
}

/// The outputs in the XML state: the line there always was, then the list,
/// each output with its number as functions take it. `number` gives an input's.
pub(crate) fn xml(
    list: &[NetOutCfg],
    running: &[NetStatus],
    number: impl Fn(Option<u64>) -> usize,
    esc: impl Fn(&str) -> String,
) -> String {
    let flag = |b: bool| if b { "True" } else { "False" };
    let sends = |net| running.iter().any(|o| o.net == net);
    let mut x = format!(
        "<netOutput ndi=\"{}\" omt=\"{}\">{}</netOutput><netOutputs>",
        flag(sends(Net::Ndi)),
        flag(sends(Net::Omt)),
        flag(!running.is_empty()),
    );
    for (n, o) in list.iter().enumerate() {
        let route = match o.route {
            Route::Output => "Output",
            Route::Preview => "Preview",
            Route::MultiView => "MultiView",
            Route::MultiView2 => "MultiView2",
            Route::Input(_) => "Input",
        };
        let input = if let Route::Input(id) = o.route { number(Some(id)) } else { 0 };
        let sound = match o.sound {
            NetSound::Bus(b) => BUS_LETTERS.get(b as usize).copied().unwrap_or("Master"),
            NetSound::Input if input > 0 => "Input",
            _ => "Master",
        };
        let on = running.iter().find(|r| r.entry == Some(n));
        x.push_str(&format!(
            "<netOut number=\"{}\" type=\"{}\" name=\"{}\" enabled=\"{}\" route=\"{route}\" input=\"{input}\" \
             sound=\"{sound}\" connections=\"{}\">{}</netOut>",
            n + 1,
            o.net.label(),
            esc(on.map_or(o.sent_name(), |r| &r.name)),
            flag(o.enabled),
            on.map_or(0, |r| r.connections),
            flag(on.is_some()),
        ));
    }
    x.push_str("</netOutputs>");
    x
}

#[cfg(test)]
#[path = "net_outs_tests.rs"]
mod tests;
