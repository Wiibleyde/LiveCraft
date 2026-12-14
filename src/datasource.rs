//! Data sources: titles linked to a CSV or text file follow its rows.

use crate::engine::Engine;
use crate::model::{CellFormat, DataLink, Kind, TextCase};
use chrono::format::{Item, StrftimeItems};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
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
                let bound: Vec<(u64, DataLink, String, String, [u8; 3])> = s
                    .project
                    .inputs
                    .iter()
                    .filter_map(|i| match &i.kind {
                        Kind::Title { text, sub, color, data: Some(link), .. } => {
                            Some((i.id, link.clone(), text.clone(), sub.clone(), *color))
                        }
                        _ => None,
                    })
                    .collect();
                (sources, bound)
            };
            // Each file once per tick, however many titles show it.
            let mut tables: Vec<Option<Vec<Vec<String>>>> = vec![None; sources.len()];
            for (id, link, text, sub, color) in bound {
                let Some(source) = sources.get(link.source) else { continue };
                let rows = tables[link.source].get_or_insert_with(|| read_table(&source.path));
                if rows.is_empty() {
                    continue;
                }
                let row = &rows[source.row % rows.len()];
                let cell = |c: usize| row.get(c).map_or("", String::as_str);
                let new_text = format_cell(cell(link.text), &link.text_format);
                let new_sub = format_cell(cell(link.sub), &link.sub_format);
                let new_color = link.colour.and_then(|c| parse_colour(cell(c))).unwrap_or(color);
                if new_text != text || new_sub != sub || new_color != color {
                    {
                        let mut s = self.state.lock().unwrap();
                        if let Some(Kind::Title { text, sub, color, .. }) =
                            s.input_mut(id).map(|i| &mut i.kind)
                        {
                            *text = new_text;
                            *sub = new_sub;
                            *color = new_color;
                        }
                    }
                    self.restart_input(id, true);
                }
            }
        }
    }
}

/// A cell shaped by its format. One that does not fit it is shown as it is,
/// so a bad row is seen rather than lost.
pub fn format_cell(cell: &str, format: &CellFormat) -> String {
    let shaped = match format {
        CellFormat::AsIs => None,
        CellFormat::Number { decimals, thousands, decimal_comma, prefix, suffix } => {
            number(cell, *decimals, thousands, *decimal_comma).map(|n| format!("{prefix}{n}{suffix}"))
        }
        CellFormat::Duration { seconds, hours, tenths } => duration(cell, *seconds, *hours, *tenths),
        CellFormat::DateTime { pattern } => date_time(cell, pattern),
        CellFormat::Text { case, trim, max } => Some(text(cell, *case, *trim, *max)),
    };
    shaped.unwrap_or_else(|| cell.to_string())
}

/// What a date with no pattern shows.
pub const DEFAULT_DATE_PATTERN: &str = "%d/%m/%Y %H:%M";

fn parse_number(cell: &str) -> Option<f64> {
    // Spaces group thousands, no-break ones included.
    let plain: String = cell.chars().filter(|c| !c.is_whitespace()).collect();
    // A comma alone is a decimal comma, as a French spreadsheet writes it.
    let plain = if plain.contains('.') { plain.replace(',', "") } else { plain.replace(',', ".") };
    plain.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn number(cell: &str, decimals: u8, thousands: &str, decimal_comma: bool) -> Option<String> {
    let v = parse_number(cell)?;
    let fixed = format!("{:.*}", decimals as usize, v.abs());
    let (whole, frac) = fixed.split_once('.').map_or((fixed.as_str(), None), |(w, f)| (w, Some(f)));
    let mut grouped = String::new();
    for (n, digit) in whole.chars().enumerate() {
        if n > 0 && (whole.len() - n).is_multiple_of(3) {
            grouped.push_str(thousands);
        }
        grouped.push(digit);
    }
    let zero = fixed.chars().all(|c| c == '0' || c == '.');
    let sign = if v < 0.0 && !zero { "-" } else { "" };
    let mark = if decimal_comma { ',' } else { '.' };
    Some(match frac {
        Some(f) => format!("{sign}{grouped}{mark}{f}"),
        None => format!("{sign}{grouped}"),
    })
}

fn duration(cell: &str, seconds: bool, hours: bool, tenths: bool) -> Option<String> {
    let v = parse_number(cell)?;
    let ms = if seconds { v * 1000.0 } else { v };
    // A clock shows the tenth or second it is in, not the nearest one.
    let total_tenths = (ms.abs() / 100.0 + 1e-6).floor() as u64;
    let secs = total_tenths / 10;
    let sign = if ms < 0.0 && total_tenths > 0 { "-" } else { "" };
    let mut out = if hours {
        format!("{sign}{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{sign}{:02}:{:02}", secs / 60, secs % 60)
    };
    if tenths {
        out.push_str(&format!(".{}", total_tenths % 10));
    }
    Some(out)
}

fn date_time(cell: &str, pattern: &str) -> Option<String> {
    let pattern = if pattern.trim().is_empty() { DEFAULT_DATE_PATTERN } else { pattern };
    let items: Vec<Item> = StrftimeItems::new(pattern).collect();
    if items.iter().any(|i| matches!(i, Item::Error)) {
        return None;
    }
    let when = parse_date_time(cell.trim())?;
    Some(when.format_with_items(items.into_iter()).to_string())
}

fn parse_date_time(cell: &str) -> Option<DateTime<Local>> {
    if !cell.is_empty() && cell.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) {
        let n: i64 = cell.parse().ok()?;
        // Thirteen digits and more are milliseconds, as JavaScript writes them.
        let utc = if cell.trim_start_matches('-').len() >= 13 {
            DateTime::from_timestamp_millis(n)
        } else {
            DateTime::from_timestamp(n, 0)
        };
        return utc.map(|t| t.with_timezone(&Local));
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(cell) {
        return Some(t.with_timezone(&Local));
    }
    // Without a zone, the time is the local one.
    let naive = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(cell, f).ok())
        .or_else(|| NaiveDate::parse_from_str(cell, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)))?;
    Local.from_local_datetime(&naive).earliest()
}

fn text(cell: &str, case: TextCase, trim: bool, max: usize) -> String {
    let cell = if trim { cell.trim() } else { cell };
    let cased = match case {
        TextCase::AsIs => cell.to_string(),
        TextCase::Upper => cell.to_uppercase(),
        TextCase::Lower => cell.to_lowercase(),
    };
    if max > 0 { cased.chars().take(max).collect() } else { cased }
}

/// A colour written `#RRGGBB`, the `#` optional.
pub fn parse_colour(cell: &str) -> Option<[u8; 3]> {
    let hex = cell.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |n: usize| u8::from_str_radix(&hex[n..n + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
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

    fn number(decimals: u8, thousands: &str, decimal_comma: bool, prefix: &str, suffix: &str) -> CellFormat {
        CellFormat::Number {
            decimals,
            thousands: thousands.into(),
            decimal_comma,
            prefix: prefix.into(),
            suffix: suffix.into(),
        }
    }

    #[test]
    fn numbers_get_decimals_groups_and_units() {
        assert_eq!(format_cell("1234567.891", &number(2, " ", true, "", " €")), "1 234 567,89 €");
        assert_eq!(format_cell("1234,6", &number(0, ",", false, "$", "")), "$1,235");
        assert_eq!(format_cell(" -42 ", &number(1, "", false, "", " pts")), "-42.0 pts");
        assert_eq!(format_cell("999", &number(0, ".", false, "", "")), "999");
        assert_eq!(format_cell("-0.001", &number(1, "", false, "", "")), "0.0");
        assert_eq!(format_cell("n/a", &number(2, " ", false, "", "")), "n/a", "a bad cell is shown as it is");
        assert_eq!(format_cell("", &number(2, " ", false, "", "")), "");
    }

    #[test]
    fn durations_read_milliseconds_or_seconds() {
        let ms = |hours, tenths| CellFormat::Duration { seconds: false, hours, tenths };
        assert_eq!(format_cell("83500", &ms(false, false)), "01:23");
        assert_eq!(format_cell("83560", &ms(false, true)), "01:23.5");
        assert_eq!(format_cell("3723000", &ms(true, false)), "01:02:03");
        assert_eq!(format_cell("3723000", &ms(false, false)), "62:03", "minutes go on without hours");
        let secs = CellFormat::Duration { seconds: true, hours: false, tenths: true };
        assert_eq!(format_cell("90.25", &secs), "01:30.2");
        assert_eq!(format_cell("-5", &secs), "-00:05.0");
        assert_eq!(format_cell("soon", &secs), "soon", "a bad cell is shown as it is");
    }

    #[test]
    fn dates_from_iso_or_unix_time_in_local_time() {
        let at = |pattern: &str| CellFormat::DateTime { pattern: pattern.into() };
        assert_eq!(format_cell("2026-12-14T20:30:00", &at("%H:%M")), "20:30");
        assert_eq!(format_cell("2026-12-14", &at("%d/%m/%Y")), "14/12/2026");
        assert_eq!(format_cell("2026-12-14 08:05", &at("")), "14/12/2026 08:05");
        let local = |secs| DateTime::from_timestamp(secs, 0).unwrap().with_timezone(&Local);
        let want = local(1_797_000_000).format("%Y-%m-%d %H:%M").to_string();
        assert_eq!(format_cell("1797000000", &at("%Y-%m-%d %H:%M")), want);
        assert_eq!(format_cell("1797000000000", &at("%Y-%m-%d %H:%M")), want, "milliseconds");
        let zoned = local(DateTime::parse_from_rfc3339("2026-12-14T19:30:00Z").unwrap().timestamp());
        assert_eq!(format_cell("2026-12-14T19:30:00Z", &at("%H:%M")), zoned.format("%H:%M").to_string());
        assert_eq!(format_cell("tomorrow", &at("%H:%M")), "tomorrow", "a bad cell is shown as it is");
        assert_eq!(format_cell("2026-12-14", &at("%Q")), "2026-12-14", "a bad pattern too");
    }

    #[test]
    fn text_is_trimmed_cased_and_cut() {
        let f = |case, trim, max| CellFormat::Text { case, trim, max };
        assert_eq!(format_cell("  Équipe A  ", &f(TextCase::Upper, true, 0)), "ÉQUIPE A");
        assert_eq!(format_cell("Bordeaux", &f(TextCase::Lower, false, 4)), "bord");
        assert_eq!(format_cell("  x ", &f(TextCase::AsIs, false, 0)), "  x ");
    }

    #[test]
    fn a_colour_is_read_with_or_without_its_hash() {
        assert_eq!(parse_colour("#FF8000"), Some([255, 128, 0]));
        assert_eq!(parse_colour(" 00ff7f "), Some([0, 255, 127]));
        assert_eq!(parse_colour("#F80"), None);
        assert_eq!(parse_colour("rouge"), None);
        assert_eq!(parse_colour("#ééé"), None);
    }

    #[test]
    fn excel_text_keeps_its_accents() {
        assert_eq!(decode_text(b"caf\xe9;\x80"), "café;€");
        assert_eq!(decode_text("\u{feff}été".as_bytes()), "été");
        assert_eq!(decode_text(&[0xff, 0xfe, 0xe9, 0x00]), "é");
    }
}
