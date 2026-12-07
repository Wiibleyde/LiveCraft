//! The line script format: `API.Function("Fade",Input:="2",Duration:=1000)`,
//! `Sleep(500)` and simple loops, one per line. Rhai scripts are in `scripting.rs`.

use crate::engine::Engine;
use crate::functions::Args;
use crate::model::Script;
use crate::scripting::{sleep_unless_stopped, stopped};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

/// One parsed line of a script.
#[derive(Debug, PartialEq)]
pub enum Line {
    Call { name: String, args: Vec<(String, String)> },
    Sleep(u64),
    LoopStart(Option<u32>),
    LoopEnd,
}

/// `API.Function("Fade",Input:="2",Duration:=1000)`, or the short form
/// `Fade Input=2 Duration=1000`.
fn parse_line(text: &str) -> Option<Line> {
    let t = text.trim();
    let low = t.to_lowercase();
    if t.is_empty() || t.starts_with('\'') {
        return None;
    }
    if let Some(v) = low.strip_prefix("sleep(") {
        return v.trim_end_matches(')').trim().parse().ok().map(Line::Sleep);
    }
    if low == "do" || low.starts_with("do while") {
        return Some(Line::LoopStart(None));
    }
    if low == "loop" || low.starts_with("loop ") || low == "next" || low.starts_with("next ") {
        return Some(Line::LoopEnd);
    }
    if low.starts_with("for ") {
        let count = low.split(" to ").nth(1).and_then(|v| v.trim().parse().ok());
        return Some(Line::LoopStart(Some(count.unwrap_or(1))));
    }
    let call = "api.function(";
    let inner = low.starts_with(call).then(|| t[call.len()..].strip_suffix(')')).flatten();
    if let Some(inner) = inner {
        let parts = split_args(inner);
        let name = parts.first()?.trim().trim_matches('"').to_string();
        let args = parts[1..]
            .iter()
            .filter_map(|p| {
                let (k, v) = p.split_once(":=")?;
                Some((k.trim().to_string(), v.trim().trim_matches('"').to_string()))
            })
            .collect();
        return Some(Line::Call { name, args });
    }
    let mut words = t.split_whitespace();
    let name = words.next()?.to_string();
    let args = words.filter_map(|w| w.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Some(Line::Call { name, args })
}

/// Splits on commas outside quotes.
fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                out.last_mut().unwrap().push(c);
            }
            ',' if !quoted => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

fn parse_script(code: &str) -> Vec<Line> {
    code.lines().filter_map(parse_line).collect()
}

impl Engine {
    /// Runs on its own thread; a stop request ends it at the next line. A failed
    /// call is reported and ends the script, as in a Rhai script.
    pub fn run_script(self: &Arc<Self>, script: &Script) {
        let engine = self.clone();
        let started_at = self.script_stop.load(Ordering::Relaxed);
        let (script, code) = (script.name.clone(), script.code.clone());
        thread::spawn(move || {
            let lines = parse_script(&code);
            let mut loops: Vec<(usize, Option<u32>)> = Vec::new();
            let mut at = 0;
            while at < lines.len() && !stopped(&engine, started_at) {
                match &lines[at] {
                    Line::Sleep(ms) => {
                        sleep_unless_stopped(&engine, started_at, *ms);
                    }
                    Line::Call { name, args } => {
                        let (a, _) = Args::from_pairs(args.iter().map(|(k, v)| (k, v)));
                        if let Err(e) = engine.call(name, &a) {
                            engine.report_script_error(format!("{script}: {e}"));
                            return;
                        }
                    }
                    Line::LoopStart(count) => loops.push((at, *count)),
                    Line::LoopEnd => {
                        if let Some(top) = loops.last_mut() {
                            let again = match &mut top.1 {
                                None => true,
                                Some(left) => {
                                    *left = left.saturating_sub(1);
                                    *left > 0
                                }
                            };
                            if again {
                                at = top.0;
                            } else {
                                loops.pop();
                            }
                        }
                    }
                }
                at += 1;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Input, Kind, Project, ScriptLanguage};
    use std::time::{Duration, Instant};

    #[test]
    fn script_lines_parse() {
        let code = "' note\nAPI.Function(\"Fade\",Input:=\"CAM, 2\",Duration:=1000)\nSleep(500)\nFor i = 1 To 3\nCut\nNext\n";
        let lines = parse_script(code);
        assert_eq!(lines.len(), 5);
        match &lines[0] {
            Line::Call { name, args } => {
                assert_eq!(name, "Fade");
                assert_eq!(args[0], ("Input".to_string(), "CAM, 2".to_string()));
                assert_eq!(args[1], ("Duration".to_string(), "1000".to_string()));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(lines[1], Line::Sleep(500));
        assert_eq!(lines[2], Line::LoopStart(Some(3)));
        assert_eq!(lines[4], Line::LoopEnd);
    }

    #[test]
    fn loops_with_conditions_still_close() {
        assert_eq!(parse_line("Loop While x"), Some(Line::LoopEnd));
        assert_eq!(parse_line("loop until y"), Some(Line::LoopEnd));
        assert!(matches!(parse_line("api.function(\"Cut\")"), Some(Line::Call { .. })));
    }

    /// A failed call used to be dropped without a word, and the lines after it ran.
    #[test]
    fn a_failing_line_is_reported_and_ends_the_script() {
        let mut p = Project::blank();
        p.inputs = vec![Input::new(1, "Caméra", Kind::Bars), Input::new(2, "Plateau", Kind::Bars)];
        let engine = Engine::start(p);
        let script = Script {
            name: "lignes".into(),
            code: "CutDirect Input=Personne\nCutDirect Input=2\n".into(),
            language: ScriptLanguage::LineFormat,
        };
        engine.start_script(&script).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while engine.script_error.lock().unwrap().is_none() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        let error = engine.script_error.lock().unwrap().clone().unwrap_or_default();
        assert!(error.starts_with("lignes: "), "{error}");
        thread::sleep(Duration::from_millis(50));
        assert_eq!(engine.state.lock().unwrap().project.program, None, "nothing after the failure ran");
        engine.shutdown();
    }
}
