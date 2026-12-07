use super::*;

/// How long ffmpeg may analyse a live network stream before it gives it.
/// Left to its 5 s, it held back the first picture that long and then gave
/// all the sound it had read at once. The stream's own description still
/// has to be read, so the probe is shortened, not skipped: with too few
/// bytes ffmpeg does not find the sound's rate at all. A stream that has
/// sent no key picture yet is still waited for.
pub(super) fn live_probe() -> [&'static str; 2] {
    ["-analyzeduration", "500000"]
}

/// What an input's ffmpeg pipes: RGBA is 4 bytes a pixel and costs ffmpeg a
/// conversion on the processor, NV12 is 1.5 bytes and no conversion at all
/// (the mixer makes the RGBA where it draws, see `InputPicture`). The choice
/// is made here, for every input that has a decoder:
///
/// - NV12 only while the mixer composes on the graphics card (`on_card`):
///   the processor's compositor works on RGBA, so with no card, or a lost
///   one, inputs pipe RGBA as before. A source running when the card is
///   lost (or switched off) restarts once as RGBA: a live capture at its
///   next picture, a file at the same position. The few pictures piped
///   as NV12 meanwhile are converted on the processor (`InputRt::latest`),
///   so the picture is right throughout.
/// - NV12 when the picture has no alpha. A source that does not fill the
///   picture (a 4:3 camera in a 16:9 project) leaves bars, which are
///   transparent as in the RGBA chain: the picture carries where it lies
///   (`Nv12::fit`, worked out from the size in ffmpeg's log).
/// - RGBA for everything else: a file with an alpha channel (or one not
///   known yet), image sequences, DVDs, replays.
///
/// Pictures without whole chroma blocks (an odd size) stay RGBA.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pipe {
    Rgba,
    Nv12,
}

/// Whether the mixer composes on the card, for inputs started before it
/// has said otherwise: the processor is assumed until the mixer says it is
/// the card (its first tick), so a PC with no card never pipes NV12. A live
/// capture started on the assumption restarts then (see `run_capture`).
pub(super) static ON_CARD: AtomicBool = AtomicBool::new(false);

/// The mixer's word on whether it composes on the card, for the inputs
/// started from now on and (see `InputRt::on_card`) those running.
pub(crate) fn composing_on_card(on: bool, rts: impl IntoIterator<Item = Arc<InputRt>>) {
    ON_CARD.store(on, Ordering::Relaxed);
    tell_inputs(on, rts);
}

/// `composing_on_card` for the inputs alone, leaving what later ones start with.
pub(crate) fn tell_inputs(on: bool, rts: impl IntoIterator<Item = Arc<InputRt>>) {
    for rt in rts {
        rt.on_card.store(on, Ordering::Relaxed);
    }
}

impl Pipe {
    /// A camera, stream or screen: no alpha.
    pub fn live(on_card: bool, w: usize, h: usize) -> Pipe {
        if on_card && w.is_multiple_of(2) && h.is_multiple_of(2) && w >= 2 && h >= 2 {
            Pipe::Nv12
        } else {
            Pipe::Rgba
        }
    }

    /// A file, once ffprobe has said what it holds: a picture with no alpha.
    pub fn file(on_card: bool, look: Option<&decode::Look>, w: usize, h: usize) -> Pipe {
        match look {
            Some(l) if l.opaque => Pipe::live(on_card, w, h),
            _ => Pipe::Rgba,
        }
    }

    pub fn pix_fmt(self) -> &'static str {
        match self {
            Pipe::Rgba => "rgba",
            Pipe::Nv12 => "nv12",
        }
    }

    pub fn bytes(self, w: usize, h: usize) -> usize {
        match self {
            Pipe::Rgba => w * h * 4,
            Pipe::Nv12 => w * h + w * h / 2,
        }
    }
}

/// The buffer a pipe is read into, then handed to the input.
pub(crate) enum Slot {
    Rgba(Frame),
    Nv12(Nv12),
}

impl Slot {
    pub fn new(pipe: Pipe, w: usize, h: usize) -> Slot {
        match pipe {
            Pipe::Rgba => Slot::Rgba(Frame::new(w, h)),
            Pipe::Nv12 => Slot::Nv12(Nv12::for_overwrite(w, h)),
        }
    }

    /// Where the next picture is read to.
    pub fn bytes(&mut self) -> &mut [u8] {
        match self {
            Slot::Rgba(f) => &mut f.data,
            Slot::Nv12(n) => &mut n.data,
        }
    }

    /// Shows the picture, and returns what is free to be read into next.
    pub fn publish(self, rt: &InputRt, w: usize, h: usize) -> Slot {
        let kind = self.pipe();
        match rt.publish_slot(self) {
            Some(s) if s.pipe() == kind => s,
            _ => Slot::new(kind, w, h),
        }
    }

    fn pipe(&self) -> Pipe {
        match self {
            Slot::Rgba(_) => Pipe::Rgba,
            Slot::Nv12(_) => Pipe::Nv12,
        }
    }

    /// The picture as the input shares it.
    pub(super) fn shown(self) -> InputPicture {
        match self {
            Slot::Rgba(f) => InputPicture::Rgba(Arc::new(f)),
            Slot::Nv12(n) => InputPicture::Nv12(Arc::new(n)),
        }
    }

    /// A picture's buffer back, when nobody else holds it any more.
    pub(super) fn reclaim(p: InputPicture) -> Option<Slot> {
        match p {
            InputPicture::Rgba(a) => Arc::try_unwrap(a).ok().map(Slot::Rgba),
            InputPicture::Nv12(a) => Arc::try_unwrap(a).ok().map(Slot::Nv12),
        }
    }
}

pub(crate) fn fit_filter(w: usize, h: usize, fps: u32, pipe: Pipe) -> String {
    format!("fps={fps},{}", fit_scale(w, h, pipe))
}

/// What an input's ffmpeg does to a picture: deinterlaces it when the
/// input's setting and its source (`origin`) call for it, then fits it as
/// `fit_filter` does (or, `timed`, as a network input played by stream time
/// does, from time zero). The deinterlacer comes first, as it needs the
/// source's own fields: scaling or changing the rate would blur them.
pub(crate) fn input_filter(
    w: usize,
    h: usize,
    fps: u32,
    pipe: Pipe,
    setting: Deinterlace,
    origin: Option<Origin>,
    timed: bool,
) -> String {
    let fit = if timed {
        format!("fps={fps}:start_time=0,{}", fit_scale(w, h, pipe))
    } else {
        fit_filter(w, h, fps, pipe)
    };
    match origin.and_then(|o| deinterlace::filter(setting, o, fps)) {
        Some(d) => format!("{d},{fit}"),
        None => fit,
    }
}

/// Fits a picture into `w`×`h` without touching its timing. NV12 stays in
/// the matrix of the source (read from the log, see `Matrix`), brought to
/// limited range: ffmpeg then only repacks it, where a conversion to another
/// matrix costs it more than the RGBA chain did.
pub(crate) fn fit_scale(w: usize, h: usize, pipe: Pipe) -> String {
    match pipe {
        Pipe::Rgba => format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease:flags=fast_bilinear,\
             format=rgba,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0"
        ),
        Pipe::Nv12 => format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:\
             flags=fast_bilinear:out_range=tv,format=nv12,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"
        ),
    }
}
