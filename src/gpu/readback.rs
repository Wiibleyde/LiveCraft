//! Pictures coming back from the card.

use super::*;

pub(super) struct Staging {
    pub(super) buffer: wgpu::Buffer,
    /// From the copy until the picture is out of it. A picture lost on the
    /// way leaves it busy for good, as it may still be mapped later.
    pub(super) busy: Cell<bool>,
}

/// A picture on its way back from the card.
pub struct Readback {
    pub(super) staging: Rc<Staging>,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) stride: usize,
    pub(super) index: wgpu::SubmissionIndex,
    /// `WAITING`, `MAPPED` or `FAILED`, set by the card's callback.
    pub(super) mapped: Arc<AtomicU8>,
    /// With `start_readback_nv12`: the luma and the chroma plane, sent in the
    /// same batch.
    pub(super) planes: Vec<Readback>,
}

pub(super) const WAITING: u8 = 0;
pub(super) const MAPPED: u8 = 1;
pub(super) const FAILED: u8 = 2;

impl Work {
    /// Copies a picture into a buffer the processor can read, and sends it.
    pub(super) fn start_readback(&self, tex: &Tex) -> Readback {
        self.start_readbacks(&[tex]).remove(0)
    }

    /// The program as NV12 planes of `size` on the card, to be read back with
    /// it: a target a quarter as wide holds each row of luma, and each row of
    /// chroma, which is half as many. A size below the program's is made by
    /// the mean of the area each pixel covers, in the same pass.
    pub(super) fn nv12_planes(&self, src: &Tex, size: (usize, usize)) -> [Rc<Tex>; 2] {
        let (w, h) = (size.0 / 4, size.1);
        let luma = self.texture(w, h, FORMAT);
        let chroma = self.texture(w, h / 2, FORMAT);
        // Source pixels for each pixel made, across and down.
        let (rx, ry) = (src.w as f32 / size.0 as f32, src.h as f32 / size.1 as f32);
        let ratio = Params { map: [0.0, 0.0, rx, ry], ..Params::default() };
        self.draw(&luma, Pass::Luma, [0, 0, w, h], &ratio, [Some(src), None, None], None);
        self.draw(&chroma, Pass::Chroma, [0, 0, w, h / 2], &ratio, [Some(src), None, None], None);
        [luma, chroma]
    }

    /// Several pictures in one batch, each with its own buffer; the first is
    /// returned with the rest as its `planes`.
    pub(super) fn start_readbacks(&self, texes: &[&Tex]) -> Vec<Readback> {
        let staged: Vec<_> = texes.iter().map(|t| self.stage(t)).collect();
        let index = self.flush();
        staged
            .into_iter()
            .map(|(staging, w, h, stride)| {
                let mapped = Arc::new(AtomicU8::new(WAITING));
                let done = mapped.clone();
                staging.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
                    done.store(if r.is_ok() { MAPPED } else { FAILED }, Ordering::Release)
                });
                Readback { staging, w, h, stride, index: index.clone(), mapped, planes: Vec::new() }
            })
            .collect()
    }

    /// A buffer for a picture, with the copy into it gathered for the next batch.
    pub(super) fn stage(&self, tex: &Tex) -> (Rc<Staging>, usize, usize, usize) {
        let (w, h) = (tex.w, tex.h);
        let stride = (w * 4).div_ceil(256) * 256;
        let size = (stride * h) as u64;
        let staging = {
            let mut list = self.staging.borrow_mut();
            let found = list.iter().find(|s| !s.busy.get() && s.buffer.size() == size).cloned();
            found.unwrap_or_else(|| {
                // Buffers of a former size are of no more use.
                list.retain(|s| s.busy.get() || s.buffer.size() == size);
                let s = Rc::new(Staging {
                    buffer: self.dev.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("readback"),
                        size,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    busy: Cell::new(false),
                });
                list.push(s.clone());
                s
            })
        };
        staging.busy.set(true);
        tex.used.set(self.batch.get());
        self.encode(|e| {
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(h as u32),
            };
            e.copy_texture_to_buffer(
                tex.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &staging.buffer, layout },
                tex.extent(),
            );
        });
        (staging, w, h, stride)
    }

    /// Waits for a picture coming back and copies it into `out`. A card
    /// already given up is not waited for again, as each wait may last
    /// `PATIENCE`. On failure `out` is black, never what its buffer held
    /// before, and the card is given up.
    pub(super) fn finish_readback(&self, back: Readback, out: &mut Frame) {
        if (out.w, out.h) != (back.w, back.h) {
            *out = Frame::for_overwrite(back.w, back.h);
        }
        let copied = self.dev.failure().is_none() && self.copy_rows(&back, back.w * 4, &mut out.data);
        if !copied {
            self.dev.give_up(|| t!("gpu.picture_lost").into());
            out.data.fill(0);
        }
    }

    /// `finish_readback` for a picture sent with NV12 planes, which fill `nv`,
    /// one picture for each size asked, in the order asked. Any missing is
    /// the card lost.
    pub(super) fn finish_readback_nv12(&self, mut back: Readback, out: &mut Frame, nv: &mut [Nv12]) {
        let planes = std::mem::take(&mut back.planes);
        let mut copied = self.dev.failure().is_none() && planes.len() == nv.len() * 2;
        if copied {
            for (n, pair) in nv.iter_mut().zip(planes.chunks(2)) {
                let (luma, chroma) = n.data.split_at_mut(n.w * n.h);
                copied = copied
                    && pair[0].w * 4 == n.w
                    && self.copy_rows(&pair[0], n.w, luma)
                    && self.copy_rows(&pair[1], n.w, chroma);
            }
        }
        self.finish_readback(back, out);
        if !copied {
            self.dev.give_up(|| t!("gpu.picture_lost").into());
            nv.iter_mut().for_each(|n| n.data.fill(0));
        }
    }

    /// Waits for `back`, copies its first `row` bytes of each row into `dst`
    /// and frees its buffer for the next picture.
    pub(super) fn copy_rows(&self, back: &Readback, row: usize, dst: &mut [u8]) -> bool {
        if !self.arrived(back) {
            return false;
        }
        let copied = back.staging.buffer.get_mapped_range(..).map(|view| {
            dst.par_chunks_mut(row)
                .zip(view.par_chunks(back.stride))
                .with_min_len(ROWS)
                .for_each(|(d, s)| d.copy_from_slice(&s[..row]));
        });
        back.staging.buffer.unmap();
        if copied.is_ok() {
            back.staging.busy.set(false);
        }
        copied.is_ok()
    }

    /// Waits until the picture is ready to be read, or the card fails.
    pub(super) fn arrived(&self, back: &Readback) -> bool {
        let wait =
            wgpu::PollType::Wait { submission_index: Some(back.index.clone()), timeout: Some(PATIENCE) };
        if let Err(e) = self.dev.device.poll(wait) {
            self.dev.give_up(|| t!("gpu.not_responding", error = e));
            return false;
        }
        // Another thread polling the same card may have taken this picture's
        // callback along with its own, and runs it as soon as it lets go of
        // the card: the picture is there, its word is a moment away.
        let until = Instant::now() + PATIENCE;
        while back.mapped.load(Ordering::Acquire) == WAITING && Instant::now() < until {
            std::thread::yield_now();
        }
        back.mapped.load(Ordering::Acquire) == MAPPED
    }
}
