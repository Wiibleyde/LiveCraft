//! Stream keys and passwords in the session file, sealed with the account:
//! another account, or a copy of the file, cannot read them. How depends on
//! the system, see `platform`.

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;

const MARK: &str = "sealed:";

pub fn is_sealed(text: &str) -> bool {
    text.starts_with(MARK)
}

static DROPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once after a secret was left out of the saved session because it
/// could not be sealed, so the interface can say so.
pub fn take_dropped() -> bool {
    DROPPED.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// What to save when sealing fails. Windows keeps the text as it was: a key
/// that is kept beats a key that is lost. Elsewhere the text is left out, so
/// a secret is never written in plain text; it has to be typed again.
#[cfg(windows)]
fn unsealed(text: &str) -> String {
    text.to_string()
}

#[cfg(not(windows))]
fn unsealed(_: &str) -> String {
    DROPPED.store(true, std::sync::atomic::Ordering::Relaxed);
    String::new()
}

/// Empty text stays empty.
pub fn seal(text: &str) -> String {
    if text.is_empty() || is_sealed(text) {
        return text.to_string();
    }
    match crate::platform::seal(text.as_bytes()) {
        Some(sealed) => format!("{MARK}{}", BASE64_STANDARD.encode(&sealed)),
        None => unsealed(text),
    }
}

/// Text that was never sealed comes back as it is. Text sealed by another
/// account comes back empty, to be typed again.
pub fn open(text: &str) -> String {
    let Some(coded) = text.strip_prefix(MARK) else { return text.to_string() };
    let Ok(bytes) = BASE64_STANDARD.decode(coded) else { return String::new() };
    crate::platform::open_sealed(&bytes)
        .map_or_else(String::new, |plain| String::from_utf8_lossy(&plain).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_survives_the_round_trip_and_is_not_readable() {
        let sealed = seal("clé-de-diffusion");
        assert!(is_sealed(&sealed));
        assert!(!sealed.contains("diffusion"));
        assert_eq!(open(&sealed), "clé-de-diffusion");
        assert_eq!(seal(&sealed), sealed, "sealing twice changes nothing");
    }

    #[test]
    fn plain_and_empty_text_pass_through() {
        assert_eq!(seal(""), "");
        assert_eq!(open("ancienne clé"), "ancienne clé");
        assert_eq!(open("sealed:AAAA"), "", "unreadable, never garbage");
    }
}
