//! What an output's ffmpeg log says went wrong. One table of the words ffmpeg
//! uses decides, for each line, whose fault an end is (the card's encoder or
//! the destination), whether the line is the one worth showing, and whether
//! waiting can heal what it names: a stream retries, falls back to software or
//! gives up by it.

/// Whose fault a line of the log says an end is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The hardware encoder could not start: no card for it, no session left,
    /// or a setting it refuses.
    Encoder,
    /// The destination: an address, a server, the network, a folder, a disk.
    Destination,
    /// The line does not say.
    Unsaid,
}

/// What one line of the log says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Said {
    pub fault: Fault,
    /// It names a problem: a line worth showing.
    pub cause: bool,
    /// What it names cannot heal by waiting: an address that cannot be used,
    /// a server that refused the key or the user, a missing encoder. Anything
    /// else, as a refused, reset or timed-out connection, is retried.
    pub lasting: bool,
}

/// The line names a problem.
const CAUSE: u8 = 1;
/// The line says something failed, which with `HARDWARE` blames the card.
const FAILED: u8 = 1 << 1;
/// The line is about hardware encoding.
const HARDWARE: u8 = 1 << 2;
/// The line blames the destination rather than the encoder.
const DESTINATION: u8 = 1 << 3;
/// The network failed: retried, whatever else the line says.
const NETWORK: u8 = 1 << 4;
/// Waiting cannot heal it.
const LASTING: u8 = 1 << 5;

/// The words ffmpeg's log is read by, lowercase, and what each says. A line
/// says all that the words it holds say.
const WORDS: &[(&str, u8)] = &[
    ("error", CAUSE | FAILED),
    ("failed", CAUSE | FAILED),
    ("invalid", CAUSE),
    ("unknown", CAUSE),
    ("refused", CAUSE | DESTINATION),
    ("not found", CAUSE),
    ("denied", CAUSE),
    ("unable", CAUSE),
    ("cannot", FAILED),
    ("could not", FAILED),
    ("no capable", FAILED),
    ("not supported", FAILED),
    ("unsupported", FAILED),
    ("incompatible", FAILED),
    ("nvenc", HARDWARE),
    ("amf", HARDWARE),
    ("qsv", HARDWARE),
    ("mfx", HARDWARE),
    ("cuda", HARDWARE),
    ("capable device", HARDWARE),
    ("openencodesession", HARDWARE),
    ("connection", DESTINATION),
    ("connection refused", NETWORK),
    ("connection reset", NETWORK),
    ("connection timed out", NETWORK),
    ("timed out", DESTINATION | NETWORK),
    ("broken pipe", DESTINATION | NETWORK),
    ("unreachable", DESTINATION | NETWORK),
    ("end of file", DESTINATION | NETWORK),
    ("i/o error", DESTINATION | NETWORK),
    // An operation timed out, as Windows numbers it.
    ("-138", DESTINATION | NETWORK),
    ("rtmp", DESTINATION),
    ("tcp", DESTINATION),
    // libsrt speaks under tags as "SRT.cn", and names its options "SRTO_...".
    (":srt.", DESTINATION),
    ("srto_", DESTINATION | LASTING),
    ("badsecret", LASTING),
    ("error:unsecure", LASTING),
    // The file cannot be made or written, whatever the encoder does.
    ("no such file", DESTINATION | LASTING),
    ("permission denied", DESTINATION | LASTING),
    ("access is denied", DESTINATION),
    ("no space left", DESTINATION),
    ("not enough space", DESTINATION),
    ("disk quota exceeded", DESTINATION),
    ("read-only file system", DESTINATION),
    ("file name too long", DESTINATION),
    ("is a directory", DESTINATION),
    ("write header", DESTINATION),
    // A packet the muxer could not write went nowhere: the encoder had made
    // it. A receiver that goes away says only this, with a socket error
    // number such as -10054 (connection reset) on Windows.
    ("submitting a packet to the muxer", DESTINATION),
    ("server returned", DESTINATION),
    ("server returned 4", LASTING),
    ("server returned 408", NETWORK),
    ("server returned 429", NETWORK),
    ("protocol not found", LASTING),
    ("unable to parse", LASTING),
    ("invalid argument", LASTING),
    ("invalid url", LASTING),
    ("invalid address", LASTING),
    ("unauthorized", LASTING),
    ("forbidden", LASTING),
    ("authentication failed", LASTING),
    ("unrecognized option", LASTING),
    ("encoder not found", LASTING),
    ("unknown encoder", LASTING),
];

/// What `line` says.
pub fn classify(line: &str) -> Said {
    let l = line.to_lowercase();
    let marks = WORDS.iter().filter(|(w, _)| l.contains(w)).fold(0, |m, (_, w)| m | w);
    // On its own "Invalid argument" is a bad address or path. Under the
    // encoder's tag ("Error while opening encoder ... Invalid argument") it is
    // an option the card refuses, which is the encoder's.
    let destination = marks & DESTINATION != 0 || (l.contains("invalid argument") && !under_encoder_tag(&l));
    let fault = if destination {
        Fault::Destination
    } else if marks & FAILED != 0 && marks & HARDWARE != 0 {
        // ffmpeg names the encoder on a muxer's error too ("[vost#0:0/h264_nvenc
        // @ ...] Error submitting a packet to the muxer"): that one ran.
        Fault::Encoder
    } else {
        Fault::Unsaid
    };
    // ffmpeg's description of a stream is never the problem, though an NV12
    // pipe's says "nv12(tv, bt709/unknown/unknown)"; nor is the generic line
    // it ends every failure with.
    let cause =
        marks & CAUSE != 0 && !line.trim_start().starts_with("Stream #") && !l.contains("conversion failed");
    Said { fault, cause, lasting: marks & LASTING != 0 && marks & NETWORK == 0 }
}

/// Whether the line is printed under a hardware encoder's own tag, as in
/// "[h264_nvenc @ ...]" or "[vost#0:0/h264_nvenc @ ...]".
fn under_encoder_tag(l: &str) -> bool {
    let Some(tag) = l.strip_prefix('[').and_then(|rest| rest.split_once(']')).map(|(tag, _)| tag) else {
        return false;
    };
    ["nvenc", "amf", "qsv"].iter().any(|w| tag.contains(w))
}

/// Reads an output's log a line at a time and keeps the line to show:
/// ffmpeg ends a failure with a generic one, so the first line naming the
/// problem beats the last, and for a hardware encoder the first blaming it
/// beats any.
#[derive(Default)]
pub struct Cause {
    shown: String,
    found: bool,
    previous: String,
    /// A line said the hardware encoder could not start.
    encoder: bool,
}

impl Cause {
    /// Takes the next line. `hardware`: the output runs a hardware encoder.
    /// Returns whether this is the first line blaming that encoder.
    pub fn read(&mut self, line: String, hardware: bool) -> bool {
        let said = classify(&line);
        let encoder = hardware && said.fault == Fault::Encoder && !self.encoder;
        self.encoder |= encoder;
        if encoder || (said.cause && !self.found) {
            self.found = true;
            self.shown = real_reason(&line, &self.previous).to_string();
        } else if !self.found {
            self.shown.clone_from(&line);
        }
        self.previous = line;
        encoder
    }

    /// The line to show so far.
    pub fn shown(&self) -> &str {
        &self.shown
    }
}

/// ffmpeg's "Error while opening encoder" only guesses at a cause; the
/// encoder says the real one on the line before, which may name no problem
/// at all, as with "Driver does not support the required nvenc API version".
fn real_reason<'a>(line: &'a str, previous: &'a str) -> &'a str {
    if line.to_lowercase().contains("error while opening encoder") && !previous.trim().is_empty() {
        previous
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line to show of `lines`, as an output reads its log.
    fn cause_line(lines: &[&str], hardware: bool) -> String {
        let mut cause = Cause::default();
        for line in lines {
            cause.read(line.to_string(), hardware);
        }
        cause.shown().to_string()
    }

    const E: Fault = Fault::Encoder;
    const D: Fault = Fault::Destination;
    const U: Fault = Fault::Unsaid;

    /// Every line the separate lists were tested with, with what they said:
    /// whose fault, whether it is shown, and whether waiting cannot heal it.
    /// Lines naming the network now always blame the destination (see the
    /// last rows), which the old lists said only of some of them.
    const TABLE: &[(&str, Fault, bool, bool)] = &[
        (
            "  Stream #1:0: Video: rawvideo (NV12 / 0x3231564E), nv12(tv, bt709/unknown/unknown), 1920x1080",
            U,
            false,
            false,
        ),
        (
            "[aost#0:1/aac @ 0] Error submitting a packet to the muxer: Error number -10054 occurred",
            D,
            true,
            false,
        ),
        ("[vost#0:0 @ 0] Unknown encoder 'nothing_nvenc'", U, true, true),
        ("Conversion failed!", U, false, false),
        ("Connection to tcp://x failed: Connection refused", D, true, false),
        (
            "[h264_nvenc @ 0x2] Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0",
            U,
            false,
            false,
        ),
        (
            "[vost#0:0/h264_nvenc @ 0x1] [enc:h264_nvenc @ 0x2] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.",
            E,
            true,
            false,
        ),
        ("[out#0/mp4 @ 0x3] Error opening output C:/rec/x.mp4: Permission denied", D, true, true),
        ("[flv @ 0] Error number -10054 occurred: Connection reset", D, true, false),
        (
            "[h264_nvenc @ 0000021] OpenEncodeSessionEx failed: out of memory (10): (no details)",
            E,
            true,
            false,
        ),
        ("[h264_nvenc @ 0000021] No capable devices found", E, false, false),
        (
            "[vost#0:0/h264_nvenc @ 0000] [enc:h264_nvenc @ 0000] Error while opening encoder - maybe incorrect parameters",
            E,
            true,
            false,
        ),
        ("[AMF @ 0000] DLL amfrt64.dll failed to open", E, true, false),
        ("[h264_qsv @ 0000] Error creating a MFX session: -9.", E, true, false),
        ("Stream #0:0 -> #0:0 (rawvideo (native) -> h264 (h264_nvenc))", U, false, false),
        ("[h264_nvenc @ 0000] Loaded Nvenc version 13.0", U, false, false),
        ("rtmp://live.example/app: Connection refused", D, true, false),
        (
            "[vost#0:0/h264_nvenc @ 0000] Error submitting a packet to the muxer: Error number -10054 occurred",
            D,
            true,
            false,
        ),
        (
            "[vost#0:0/h264_nvenc @ 0000021] [enc:h264_nvenc @ 0000022] Error while opening encoder: Invalid argument",
            E,
            true,
            true,
        ),
        (
            "[h264_nvenc @ 0000021] Error while opening encoder - maybe incorrect parameters. Invalid argument",
            E,
            true,
            true,
        ),
        ("[h264_amf @ 0000] Failed to open the encoder: Invalid argument", E, true, true),
        ("rtmp://live.example/app: Invalid argument", D, true, true),
        ("out.mp4: Invalid argument", D, true, true),
        (
            "[vost#0:0/h264_nvenc @ 0000] Error submitting a packet to the muxer: Invalid argument",
            D,
            true,
            true,
        ),
        ("[out#0/mp4 @ 0000] Error writing trailer: No space left on device", D, true, false),
        ("av_interleaved_write_frame(): No space left on device", D, false, false),
        (
            "[vost#0:0/h264_nvenc @ 0000] Error submitting a packet to the muxer: No space left on device",
            D,
            true,
            false,
        ),
        ("D:/rec/a.mp4: Permission denied", D, true, true),
        ("[out#0/mp4 @ 0000] Error opening output D:/rec/a.mp4: Access is denied.", D, true, false),
        ("/mnt/rec/a.mp4: Read-only file system", D, false, false),
        ("/home/a/rec.mp4: Disk quota exceeded", D, false, false),
        ("rtmp://x/live/k: Protocol not found", D, true, true),
        ("Unable to parse URL", U, true, true),
        ("rtmp://x/live: Server returned 403 Forbidden (access denied)", D, true, true),
        ("Server returned 401 Unauthorized", D, false, true),
        ("rtmp://x/live: Permission denied", D, true, true),
        ("Invalid argument", D, true, true),
        ("No such file or directory", D, false, true),
        ("Unknown encoder 'libx999'", U, true, true),
        ("rtmp://x/live/k: Connection refused", D, true, false),
        ("Connection reset by peer", D, false, false),
        ("Connection timed out", D, false, false),
        ("Server returned 503 Service Unavailable", D, false, false),
        ("Server returned 429 Too Many Requests", D, false, false),
        ("something nobody has seen before", U, false, false),
        ("", U, false, false),
        // A refusal said with a network word in it is still the network's.
        ("Server returned 4xx: Connection reset", D, false, false),
        ("rtmp://host1.example.com/app/key1: Server returned 403 Forbidden", D, false, true),
        ("Connection refused", D, true, false),
        // The network failing blames the destination, as a connection that is
        // refused or reset does: taken for the card, a receiver that went away
        // started a software encode and rested the card for minutes.
        ("av_interleaved_write_frame(): Broken pipe", D, false, false),
        ("No route to host: network is unreachable", D, false, false),
        ("Error number -138 occurred", D, true, false),
        ("tls: End of file", D, false, false),
        ("[flv @ 0] Failed to update header with correct duration.", U, true, false),
        ("[h264_nvenc @ 0] Encoder not found", U, true, true),
        // SRT: a wrong passphrase cannot heal, a server refusing a stream id
        // still held by the publisher before can.
        ("[srt @ 0] Connection to srt://h:1?latency=2 failed: I/O error", D, true, false),
        (
            "10:34:20.973000/!W:SRT.cn: @390: processConnectResponse: rejecting per reception of a rejection HS response: ERROR:BADSECRET",
            D,
            true,
            true,
        ),
        (
            "10:34:33.025000/!W:SRT.cn: @328: processConnectResponse: rejecting per reception of a rejection HS response: ERROR:UNSECURE",
            D,
            true,
            true,
        ),
        (
            "10:36:28.034000/!W:SRT.cn: @284: processConnectResponse: rejecting per reception of a rejection HS response: ERROR:PEER",
            D,
            true,
            false,
        ),
        (
            "[srt @ 0] failed to set option SRTO_PASSPHRASE on socket: Operation not supported: Bad parameters",
            D,
            true,
            true,
        ),
    ];

    #[test]
    fn each_line_is_read_as_the_table_says() {
        for &(line, fault, cause, lasting) in TABLE {
            assert_eq!(classify(line), Said { fault, cause, lasting }, "{line}");
        }
    }

    #[test]
    fn an_encoder_that_will_not_open_is_explained_by_the_line_before() {
        let generic = "[vost#0:0/h264_nvenc @ 0x1] [enc:h264_nvenc @ 0x2] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.";
        let real = "[h264_nvenc @ 0x2] Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0";
        assert_eq!(real_reason(generic, real), real);
        assert_eq!(real_reason(generic, ""), generic, "nothing better to show");
        let plain = "[out#0/mp4 @ 0x3] Error opening output C:/rec/x.mp4: Permission denied";
        assert_eq!(real_reason(plain, "anything"), plain);
    }

    #[test]
    fn a_card_encoder_that_will_not_open_shows_the_drivers_reason() {
        let driver = "[h264_nvenc @ 0x2] Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0";
        let generic = "[vost#0:0/h264_nvenc @ 0x1] [enc:h264_nvenc @ 0x2] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.";
        assert_eq!(classify(driver).fault, Fault::Unsaid, "the driver's line is not recognised on its own");
        assert_eq!(cause_line(&[driver, generic], true), driver);
    }

    #[test]
    fn the_cause_beats_the_closing_line() {
        let lines = ["Connection to tcp://x failed: Connection refused", "Conversion failed!"];
        assert_eq!(cause_line(&lines, false), lines[0]);
        assert_eq!(
            cause_line(&["just talking", "still talking"], false),
            "still talking",
            "the last, if none names it"
        );
    }

    /// The first line blaming the card beats a cause said before it, but only
    /// for an output running a card's encoder.
    #[test]
    fn a_card_encoders_fault_beats_an_earlier_cause_for_a_card_encoder_only() {
        let earlier = "[flv @ 0] Unknown option 'x'";
        let card = "[h264_nvenc @ 0] No capable devices found";
        assert_eq!(cause_line(&[earlier, card], true), card);
        assert_eq!(cause_line(&[earlier, card], false), earlier);
        let mut cause = Cause::default();
        assert!(cause.read(card.into(), true), "the first to blame the card");
        assert!(!cause.read(card.into(), true), "said once");
    }
}
