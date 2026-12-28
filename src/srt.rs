//! The srt:// address of a stream destination. Its stream id and passphrase
//! are secrets, as a stream key is: they are kept apart from the address, put
//! back only for ffmpeg, and hidden in whatever ffmpeg says.

use crate::api::percent_decode;
use crate::model::StreamCfg;
use crate::vmix_import::percent_encode;

const SCHEME: &str = "srt://";

/// What an error shows in place of a secret.
pub const HIDDEN: &str = "••••";

/// How long libsrt lets a passphrase be, in bytes.
const PASSPHRASE: std::ops::RangeInclusive<usize> = 10..=79;

pub fn is_srt(url: &str) -> bool {
    url.trim_start().get(..SCHEME.len()).is_some_and(|s| s.eq_ignore_ascii_case(SCHEME))
}

/// An address taken apart.
#[derive(Debug, Default, PartialEq)]
pub struct Parts {
    /// The address without its secrets, its scheme as ffmpeg wants it.
    pub plain: String,
    pub stream_id: String,
    pub passphrase: String,
}

/// Takes the secrets out of an srt:// address. Their names are found in any
/// letter case: ffmpeg would ignore "Passphrase=" and send in clear.
pub fn split(url: &str) -> Parts {
    let url = url.trim();
    let (head, query) = url.split_once('?').unwrap_or((url, ""));
    let mut parts = Parts::default();
    let mut kept = Vec::new();
    for param in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = param.split_once('=').unwrap_or((param, ""));
        match percent_decode(name).to_ascii_lowercase().as_str() {
            "streamid" | "srt_streamid" => parts.stream_id = decode(value),
            "passphrase" => parts.passphrase = decode(value),
            _ => kept.push(param),
        }
    }
    parts.plain = if is_srt(head) { format!("{SCHEME}{}", &head[SCHEME.len()..]) } else { head.into() };
    if !kept.is_empty() {
        parts.plain.push('?');
        parts.plain.push_str(&kept.join("&"));
    }
    parts
}

/// A `+` in an address stands for itself, not for a space as in a web form.
fn decode(value: &str) -> String {
    percent_decode(&value.replace('+', "%2B"))
}

/// The secrets inside an address, for hiding them.
pub fn secrets(url: &str) -> Vec<String> {
    if !is_srt(url) {
        return Vec::new();
    }
    let parts = split(url);
    [parts.stream_id, parts.passphrase].into_iter().filter(|s| !s.is_empty()).collect()
}

/// The address ffmpeg is given.
pub fn join(plain: &str, stream_id: &str, passphrase: &str) -> String {
    let mut url = split(plain).plain;
    for (name, value) in [("streamid", stream_id), ("passphrase", passphrase)] {
        if !value.is_empty() {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&format!("{name}={}", percent_encode(value)));
        }
    }
    url
}

/// Why destination `n` (from 1), encoded with `codec`, cannot be sent, when
/// that is known before starting: left to ffmpeg, it would be retried without
/// end, hold up the destinations sharing its encode, or arrive unreadable.
/// `None` for one that is not SRT.
pub fn refusal(n: usize, c: &StreamCfg, codec: &str, ffmpeg_has_srt: bool) -> Option<String> {
    if !is_srt(&c.url) {
        return None;
    }
    if !ffmpeg_has_srt {
        return Some(t!("outputs.srt_missing", n = n, name = crate::ffmpeg::VARIABLE));
    }
    let query = c.url.split_once('?').map_or("", |(_, q)| q).trim();
    if query.split('&').filter_map(|p| p.strip_prefix("mode=")).any(|mode| mode != "caller") {
        return Some(t!("outputs.srt_caller_only", n = n));
    }
    let mut taken = c.clone();
    taken.take_secrets();
    let passphrase = taken.passphrase.trim();
    if !passphrase.is_empty() && !PASSPHRASE.contains(&passphrase.len()) {
        return Some(t!("outputs.srt_passphrase_length", n = n));
    }
    codec.contains("av1").then(|| t!("outputs.srt_no_av1", n = n, encoder = codec))
}

/// Hides `secret` in `text` wherever it stands, in any letter case, as it is
/// or percent-encoded.
pub fn hide(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let found = [false, true].into_iter().find_map(|encoded| length_of(rest, secret, encoded));
        match found.and_then(|n| rest.get(n..)) {
            Some(after) => {
                out.push_str(HIDDEN);
                rest = after;
            }
            None => {
                out.push(first);
                rest = &rest[first.len_utf8()..];
            }
        }
    }
    out
}

/// How many bytes `secret` takes at the start of `text`, if it stands there.
fn length_of(text: &str, secret: &str, encoded: bool) -> Option<usize> {
    let text = text.as_bytes();
    let mut at = 0;
    for wanted in secret.bytes() {
        let hex = |i: usize| text.get(at + i).and_then(|b| (*b as char).to_digit(16));
        let (byte, len) = match (*text.get(at)?, hex(1), hex(2)) {
            (b'%', Some(high), Some(low)) if encoded => ((high * 16 + low) as u8, 3),
            (b'+', ..) if encoded && wanted == b' ' => (b' ', 1),
            (byte, ..) => (byte, 1),
        };
        if !byte.eq_ignore_ascii_case(&wanted) {
            return None;
        }
        at += len;
    }
    Some(at)
}

/// Hides what follows `passphrase=` and `streamid=` in `text`, known or not:
/// the address may be one that is no longer set.
pub fn hide_params(text: &str) -> String {
    const NAMES: [&str; 2] = ["passphrase=", "streamid="];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(value) = NAMES.iter().filter_map(|n| lower[at..].find(n).map(|i| at + i + n.len())).min() {
        out.push_str(&text[at..value]);
        let ends = |c: char| c.is_whitespace() || matches!(c, '&' | '|' | '\'' | '"');
        let end = text[value..].find(ends).map_or(text.len(), |i| value + i);
        // ffmpeg follows an address with a colon or a full stop.
        let end = value + text[value..end].trim_end_matches([':', '.']).len();
        if end > value {
            out.push_str(HIDDEN);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "Sup/er|secret &+%1";

    fn parts(plain: &str, stream_id: &str, passphrase: &str) -> Parts {
        Parts { plain: plain.into(), stream_id: stream_id.into(), passphrase: passphrase.into() }
    }

    #[test]
    fn an_address_gives_its_secrets_and_takes_them_back() {
        let url =
            "SRT://h:9000?latency=200000&StreamID=publish%3Alive/x&PASSPHRASE=ab+cd%20ef%2f&pkt_size=1316";
        let taken = split(url);
        assert_eq!(taken, parts("srt://h:9000?latency=200000&pkt_size=1316", "publish:live/x", "ab+cd ef/"));
        assert_eq!(split("srt://[::1]:9000"), parts("srt://[::1]:9000", "", ""));
        for id in ["#!::r=live/x,m=publish,u=me", "a?b&c=d", "clé"] {
            let whole = join("srt://h:9000?latency=1", id, PASS);
            assert_eq!(split(&whole), parts("srt://h:9000?latency=1", id, PASS), "{whole}");
        }
        assert_eq!(join("srt://h:1", "", ""), "srt://h:1");
        assert_eq!(join("srt://h:1", "", "0123456789"), "srt://h:1?passphrase=0123456789");
    }

    #[test]
    fn only_an_srt_address_is_one() {
        assert!(is_srt(" srt://h:1") && is_srt("Srt://h:1"));
        assert!(!is_srt("rtmp://h/srt://") && !is_srt("srt:/") && !is_srt("é") && !is_srt(""));
        assert!(secrets("rtmp://h/app?passphrase=x").is_empty());
    }

    #[test]
    fn a_secret_is_hidden_in_any_case_and_encoding() {
        let encoded = percent_encode(PASS);
        let every_byte: String = PASS.bytes().map(|b| format!("%{b:02x}")).collect();
        for form in [
            PASS.to_string(),
            PASS.to_uppercase(),
            PASS.to_lowercase(),
            encoded.to_lowercase(),
            encoded.replace("%20", "+"),
            encoded,
            every_byte,
        ] {
            assert_eq!(hide(&format!("é {form}, é"), PASS), format!("é {HIDDEN}, é"), "{form}");
        }
        assert_eq!(hide("50% de é", "50% DE"), format!("{HIDDEN} é"));
        assert_eq!(hide("nothing here %", PASS), "nothing here %");
        assert_eq!(hide("text", ""), "text");
    }

    #[test]
    fn unknown_secrets_are_hidden_by_their_name() {
        let line = "[tee @ 0] Slave '[f=mpegts:onfail=ignore]srt://h:1?StreamID=a%3Ab&latency=2&passphrase=xyz': error";
        let said = hide_params(line);
        assert_eq!(
            said,
            "[tee @ 0] Slave '[f=mpegts:onfail=ignore]srt://h:1?StreamID=••••&latency=2&passphrase=••••': error"
        );
        assert_eq!(hide_params("srt://h:1?srt_streamid=a:b: I/O"), "srt://h:1?srt_streamid=••••: I/O");
        assert_eq!(hide_params("passphrase= é"), "passphrase= é");
    }

    #[test]
    fn what_cannot_be_sent_is_said_before_starting() {
        let dest = |url: &str, passphrase: &str| StreamCfg {
            url: url.into(),
            passphrase: passphrase.into(),
            ..StreamCfg::default()
        };
        let refused = |c: &StreamCfg, codec: &str, srt: bool| refusal(3, c, codec, srt);
        let good = dest("srt://h:1?mode=caller", "0123456789");
        assert_eq!(refused(&good, "libx264", true), None);
        assert_eq!(refused(&dest("srt://h:1", ""), "auto", true), None);
        assert_eq!(
            refused(&good, "libx264", false),
            Some(t!("outputs.srt_missing", n = 3, name = "LIVECRAFT_FFMPEG"))
        );
        assert_eq!(
            refused(&good, "libsvtav1", true),
            Some(t!("outputs.srt_no_av1", n = 3, encoder = "libsvtav1"))
        );
        let listener = dest("srt://:1?latency=1&mode=listener", "");
        assert_eq!(refused(&listener, "libx264", true), Some(t!("outputs.srt_caller_only", n = 3)));
        let too_long = "x".repeat(80);
        for c in
            [dest("srt://h:1", "short"), dest("srt://h:1?passphrase=short", ""), dest("srt://h:1", &too_long)]
        {
            assert_eq!(refused(&c, "libx264", true), Some(t!("outputs.srt_passphrase_length", n = 3)));
        }
        assert_eq!(refused(&dest("rtmp://h/app", "short"), "libsvtav1", false), None);
    }
}
