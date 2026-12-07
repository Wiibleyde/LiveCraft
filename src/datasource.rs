//! Data sources: titles linked to a CSV or text file follow its rows.

use crate::engine::Engine;
use crate::model::{DataLink, Kind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

impl Engine {
    /// Keeps titles linked to a data source up to date.
    pub(crate) fn data_loop(self: Arc<Self>) {
        let mut tick = 0u64;
        while !self.quit.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(1));
            tick += 1;
            let (sources, bound) = {
                let mut s = self.state.lock().unwrap();
                for d in &mut s.project.data_sources {
                    let every = d.auto_next_secs as u64;
                    if every > 0 && tick.is_multiple_of(every) {
                        d.row += 1;
                    }
                }
                let sources = s.project.data_sources.clone();
                let bound: Vec<(u64, DataLink, String, String)> = s
                    .project
                    .inputs
                    .iter()
                    .filter_map(|i| match &i.kind {
                        Kind::Title { text, sub, data: Some(link), .. } => {
                            Some((i.id, *link, text.clone(), sub.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                (sources, bound)
            };
            // Each file once per tick, however many titles show it.
            let mut tables: Vec<Option<Vec<Vec<String>>>> = vec![None; sources.len()];
            for (id, DataLink { source: src, text: col_text, sub: col_sub }, text, sub) in bound {
                let Some(source) = sources.get(src) else { continue };
                let rows = tables[src].get_or_insert_with(|| read_table(&source.path));
                if rows.is_empty() {
                    continue;
                }
                let row = &rows[source.row % rows.len()];
                let cell = |c: usize| row.get(c).cloned().unwrap_or_default();
                let (new_text, new_sub) = (cell(col_text), cell(col_sub));
                if new_text != text || new_sub != sub {
                    {
                        let mut s = self.state.lock().unwrap();
                        if let Some(Kind::Title { text, sub, .. }) = s.input_mut(id).map(|i| &mut i.kind) {
                            *text = new_text;
                            *sub = new_sub;
                        }
                    }
                    self.restart_input(id, true);
                }
            }
        }
    }
}

/// Reads a CSV or plain text file into rows of cells.
fn read_table(path: &str) -> Vec<Vec<String>> {
    std::fs::read(path).map(|b| parse_csv(&decode_text(&b))).unwrap_or_default()
}

/// Spreadsheets save text in several encodings; Excel's plain CSV is not UTF-8.
fn decode_text(bytes: &[u8]) -> String {
    if let [0xff, 0xfe, rest @ ..] = bytes {
        let units: Vec<u16> =
            rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(t) => t.to_string(),
        Err(_) => bytes.iter().map(|b| windows_1252(*b)).collect(),
    }
}

fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xa0).contains(&b) { HIGH[b as usize - 0x80] } else { b as char }
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let sep =
        if text.lines().next().is_some_and(|l| l.contains(';') && !l.contains(',')) { ';' } else { ',' };
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut row = vec![String::new()];
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted && chars.peek() == Some(&'"') => {
                    chars.next();
                    row.last_mut().unwrap().push('"');
                }
                '"' => quoted = !quoted,
                c if c == sep && !quoted => row.push(String::new()),
                c => row.last_mut().unwrap().push(c),
            }
        }
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_handles_quotes_and_semicolons() {
        let rows = parse_csv("Nom,Rôle\n\"Dupont, Jean\",\"Il dit \"\"oui\"\"\"\n");
        assert_eq!(rows[1][0], "Dupont, Jean");
        assert_eq!(rows[1][1], "Il dit \"oui\"");
        let rows = parse_csv("a;b\nc;d\n");
        assert_eq!(rows[1], ["c", "d"]);
    }

    #[test]
    fn excel_text_keeps_its_accents() {
        assert_eq!(decode_text(b"caf\xe9;\x80"), "café;€");
        assert_eq!(decode_text("\u{feff}été".as_bytes()), "été");
        assert_eq!(decode_text(&[0xff, 0xfe, 0xe9, 0x00]), "é");
    }
}
