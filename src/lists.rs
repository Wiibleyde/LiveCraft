//! A List input's times: each item's length, read once beside the show so
//! that playing never waits on ffprobe, and where the whole list stands.

use crate::engine::Engine;
use crate::model::{Kind, ListItem};
use crate::sources::InputRt;
use std::collections::HashSet;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

const PROBE_LIMIT: Duration = Duration::from_secs(10);

impl Engine {
    /// Reads the length of every list item that has none yet, once per file:
    /// items just added, and those of projects saved before lengths were kept.
    pub(crate) fn list_length_loop(self: Arc<Self>) {
        let mut asked: HashSet<String> = HashSet::new();
        while !self.quit.load(Ordering::Relaxed) {
            let wanted: Vec<String> = {
                let s = self.state.lock().unwrap();
                s.project
                    .inputs
                    .iter()
                    .filter_map(|i| match &i.kind {
                        Kind::List { items, .. } => Some(items),
                        _ => None,
                    })
                    .flatten()
                    .filter(|item| item.ms == 0 && !asked.contains(&item.path))
                    .map(|item| item.path.clone())
                    .collect()
            };
            for path in wanted {
                if self.quit.load(Ordering::Relaxed) || !asked.insert(path.clone()) {
                    continue;
                }
                let Some(ms) = probe_length(&path) else { continue };
                let mut s = self.state.lock().unwrap();
                for input in &mut s.project.inputs {
                    if let Kind::List { items, .. } = &mut input.kind {
                        items.iter_mut().filter(|i| i.path == path && i.ms == 0).for_each(|i| i.ms = ms);
                    }
                }
            }
            thread::sleep(Duration::from_secs(2));
        }
    }
}

fn probe_length(path: &str) -> Option<u64> {
    let mut cmd = Command::new(crate::ffmpeg::program("ffprobe"));
    cmd.args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]).arg(path);
    read_length(&crate::decode::run_limited(cmd, PROBE_LIMIT)?)
}

/// ffprobe's duration in seconds, as milliseconds; a still picture has none.
fn read_length(text: &str) -> Option<u64> {
    let secs: f64 = text.lines().find_map(|l| l.trim().parse().ok())?;
    (secs.is_finite() && secs > 0.0).then(|| (secs * 1000.0).round() as u64)
}

/// Where a list stands, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListTimes {
    pub pos: u64,
    pub left: u64,
    pub total: u64,
}

/// The lengths of what plays: the enabled items, in the order the running
/// list plays them, or in the list's own order before it runs.
pub fn played_lengths(items: &[ListItem], order: &[String]) -> Vec<u64> {
    let enabled = items.iter().filter(|i| i.enabled);
    if order.is_empty() {
        return enabled.map(|i| i.ms).collect();
    }
    order.iter().map(|path| enabled.clone().find(|i| &i.path == path).map_or(0, |i| i.ms)).collect()
}

/// With Auto Next on, the whole list counts, as it will play on by itself;
/// otherwise the playing item only. The playing item's length as its decoder
/// knows it wins over the one read when it was added.
pub fn list_times(lengths: &[u64], index: usize, pos: u64, dur: u64, auto_next: bool) -> ListTimes {
    let index = index.min(lengths.len().saturating_sub(1));
    let current = if dur > 0 { dur } else { lengths.get(index).copied().unwrap_or(0) };
    let (before, after): (u64, u64) = match auto_next && !lengths.is_empty() {
        true => (lengths[..index].iter().sum(), lengths[index + 1..].iter().sum()),
        false => (0, 0),
    };
    let pos = before + pos.min(current);
    let total = before + current + after;
    ListTimes { pos, left: total - pos, total }
}

/// A List input's times as it plays now.
pub fn times_of(kind: &Kind, rt: &InputRt) -> Option<ListTimes> {
    let Kind::List { items, auto_next, .. } = kind else { return None };
    let lengths = played_lengths(items, &rt.play_order());
    Some(list_times(&lengths, rt.item() as usize, rt.pos_ms(), rt.dur_ms(), *auto_next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, ms: u64, enabled: bool) -> ListItem {
        ListItem { path: path.into(), enabled, ms }
    }

    #[test]
    fn the_whole_list_counts_with_auto_next_and_skips_disabled_items() {
        let items = [item("a", 60_000, true), item("b", 30_000, false), item("c", 90_000, true)];
        let lengths = played_lengths(&items, &[]);
        assert_eq!(lengths, [60_000, 90_000]);
        let t = list_times(&lengths, 1, 10_000, 0, true);
        assert_eq!(t, ListTimes { pos: 70_000, left: 80_000, total: 150_000 });
        let t = list_times(&lengths, 0, 15_000, 0, true);
        assert_eq!(t, ListTimes { pos: 15_000, left: 135_000, total: 150_000 });
    }

    #[test]
    fn without_auto_next_only_the_playing_item_counts() {
        let lengths = [60_000, 90_000];
        let t = list_times(&lengths, 1, 10_000, 0, false);
        assert_eq!(t, ListTimes { pos: 10_000, left: 80_000, total: 90_000 });
    }

    #[test]
    fn a_shuffled_list_counts_in_the_order_it_plays() {
        let items = [item("a", 1_000, true), item("b", 2_000, true), item("c", 4_000, true)];
        let order = ["c".to_string(), "a".to_string(), "b".to_string()];
        let lengths = played_lengths(&items, &order);
        assert_eq!(lengths, [4_000, 1_000, 2_000]);
        assert_eq!(list_times(&lengths, 1, 500, 0, true).pos, 4_500);
    }

    #[test]
    fn the_decoders_length_wins_and_unknown_lengths_count_nothing() {
        let lengths = [0, 60_000];
        let t = list_times(&lengths, 0, 5_000, 20_000, true);
        assert_eq!(t, ListTimes { pos: 5_000, left: 75_000, total: 80_000 });
        assert_eq!(list_times(&[], 0, 0, 0, true), ListTimes::default());
    }

    /// An item added without a length gets one from ffprobe, beside the show.
    /// Needs FFmpeg; skipped where it is not installed.
    #[test]
    fn an_added_item_gets_its_length_once() {
        let dir = std::env::temp_dir().join(format!("livecraft-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        let made = crate::ffmpeg::command()
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=d=3.5:s=160x90"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("pas de FFmpeg : essai sauté");
            return;
        }
        let mut p = crate::model::Project::blank();
        let items = vec![ListItem::new(clip.to_string_lossy())];
        let kind = Kind::List { items, auto_next: true, auto_first: false, looped: false, shuffle: false };
        p.inputs = vec![crate::model::Input::new(1, "Liste", kind)];
        let engine = Engine::start(p);
        let length = || match &engine.state.lock().unwrap().input(1).unwrap().kind {
            Kind::List { items, .. } => items[0].ms,
            _ => unreachable!(),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while length() == 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let ms = length();
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        assert!((3_400..=3_700).contains(&ms), "{ms} ms");
    }

    #[test]
    fn ffprobe_lengths_are_read_in_milliseconds() {
        assert_eq!(read_length("12.345678\n"), Some(12_346));
        assert_eq!(read_length("N/A\n"), None);
        assert_eq!(read_length(""), None);
    }
}
