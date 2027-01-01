//! Commands gathered for the card: pictures on it, uploads, and passes.

use super::*;

/// A picture on the card.
pub(super) struct Tex {
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) format: wgpu::TextureFormat,
    /// The batch of commands that last touched it.
    pub(super) used: Cell<u64>,
}

impl Tex {
    pub(super) fn bytes(&self) -> usize {
        self.w * self.h * bytes_per_texel(self.format)
    }

    pub(super) fn extent(&self) -> wgpu::Extent3d {
        wgpu::Extent3d { width: self.w as u32, height: self.h as u32, depth_or_array_layers: 1 }
    }
}

pub(super) fn bytes_per_texel(format: wgpu::TextureFormat) -> usize {
    match format {
        FORMAT => 4,
        wgpu::TextureFormat::Rg8Unorm => 2,
        _ => 1,
    }
}

/// Commands being gathered for the card, and the pictures made for them.
pub(super) struct Work {
    pub(super) dev: Arc<Device>,
    pub(super) encoder: RefCell<Option<wgpu::CommandEncoder>>,
    pub(super) params: RefCell<Vec<u8>>,
    pub(super) params_buf: wgpu::Buffer,
    pub(super) params_group: wgpu::BindGroup,
    /// Counts submissions. A picture written by an upload must not have been
    /// used in the batch still being gathered, since uploads run first.
    pub(super) batch: Cell<u64>,
    pub(super) textures: RefCell<Vec<Rc<Tex>>>,
    pub(super) staging: RefCell<Vec<Rc<Staging>>>,
    /// Buffers source frames travel through, with the batch that last used each.
    pub(super) uploads: RefCell<Vec<(wgpu::Buffer, Cell<u64>)>>,
    pub(super) blank: Tex,
    pub(super) no_table: wgpu::Buffer,
}

impl Work {
    pub(super) fn new(dev: Arc<Device>) -> Work {
        let device = &dev.device;
        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: (SLOT * SLOTS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &dev.params_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &params_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                }),
            }],
        });
        let blank = new_tex(device, 1, 1, FORMAT, 0);
        dev.queue.write_texture(
            blank.texture.as_image_copy(),
            &[0; 4],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            blank.extent(),
        );
        let no_table = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &[0; 16],
            usage: wgpu::BufferUsages::STORAGE,
        });
        Work {
            encoder: RefCell::new(None),
            params: RefCell::new(Vec::new()),
            params_buf,
            params_group,
            batch: Cell::new(1),
            textures: RefCell::new(Vec::new()),
            staging: RefCell::new(Vec::new()),
            uploads: RefCell::new(Vec::new()),
            blank,
            no_table,
            dev,
        }
    }

    /// A picture nobody holds any more, else a new one.
    pub(super) fn texture(&self, w: usize, h: usize, format: wgpu::TextureFormat) -> Rc<Tex> {
        let batch = self.batch.get();
        let mut list = self.textures.borrow_mut();
        let free = |t: &Rc<Tex>| Rc::strong_count(t) == 1 && t.used.get() != batch;
        if let Some(t) = list.iter().find(|t| free(t) && t.w == w && t.h == h && t.format == format) {
            t.used.set(batch);
            return t.clone();
        }
        let t = Rc::new(new_tex(&self.dev.device, w, h, format, batch));
        list.push(t.clone());
        t
    }

    pub(super) fn encode(&self, f: impl FnOnce(&mut wgpu::CommandEncoder)) {
        let mut slot = self.encoder.borrow_mut();
        f(slot.get_or_insert_with(|| self.dev.device.create_command_encoder(&Default::default())));
    }

    pub(super) fn upload(&self, f: &Frame) -> Rc<Tex> {
        let max = self.dev.max_side;
        if f.w == 0 || f.h == 0 {
            let t = self.texture(1, 1, FORMAT);
            self.clear(&t);
            return t;
        }
        debug_assert!(f.w <= max && f.h <= max, "shrunk by `Painter::source`");
        self.upload_plane(&f.data, f.w, f.h, FORMAT)
    }

    /// A picture's bytes, rows packed, as a texture of `format`.
    pub(super) fn upload_plane(
        &self,
        data: &[u8],
        w: usize,
        h: usize,
        format: wgpu::TextureFormat,
    ) -> Rc<Tex> {
        let t = self.texture(w, h, format);
        let row = w * bytes_per_texel(format);
        let stride = row.div_ceil(256) * 256;
        let size = (stride * h) as u64;
        let buffer = self.upload_buffer(size);
        if let Some(mut view) =
            wgpu::BufferSize::new(size).and_then(|n| self.dev.queue.write_buffer_with(&buffer, 0, n))
        {
            // A 4K frame is 33 MB: copied by several threads, it is on its
            // way in a fraction of the time.
            let band = ROWS * stride;
            let mut parts = Vec::new();
            let mut rest = view.slice(..);
            while rest.len() > band {
                let (part, after) = rest.split_at(band);
                parts.push(Band(part));
                rest = after;
            }
            parts.push(Band(rest));
            parts.into_par_iter().enumerate().for_each(|(n, Band(mut part))| {
                for (r, src) in data[n * ROWS * row..].chunks(row).take(ROWS).enumerate() {
                    part.slice(r * stride..r * stride + row).copy_from_slice(src);
                }
            });
        }
        t.used.set(self.batch.get());
        self.encode(|e| {
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(h as u32),
            };
            e.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo { buffer: &buffer, layout },
                t.texture.as_image_copy(),
                t.extent(),
            );
        });
        t
    }

    /// Its content is written when the batch is sent, before any of its
    /// commands: one buffer can only carry one frame per batch.
    pub(super) fn upload_buffer(&self, size: u64) -> wgpu::Buffer {
        let batch = self.batch.get();
        let mut list = self.uploads.borrow_mut();
        if let Some((b, used)) = list.iter().find(|(b, used)| b.size() == size && used.get() != batch) {
            used.set(batch);
            return b.clone();
        }
        let b = self.dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upload"),
            size,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        list.push((b.clone(), Cell::new(batch)));
        b
    }

    pub(super) fn tex(&self, p: &Pic) -> Rc<Tex> {
        p.0.tex
            .get_or_init(|| match (p.0.frame.get(), &p.0.nv12) {
                (Some(f), _) => self.upload(f),
                (None, Some(n)) => self.convert_nv12(n),
                (None, None) => unreachable!("a picture lives somewhere"),
            })
            .clone()
    }

    /// An input's NV12 as RGBA on the card: the two planes go up as they are
    /// and one pass makes the picture, with the same sums as `Nv12::to_rgba`.
    pub(super) fn convert_nv12(&self, n: &Nv12) -> Rc<Tex> {
        let (w, h) = (n.w, n.h);
        let (luma, chroma) = n.data.split_at(w * h);
        let luma = self.upload_plane(luma, w, h, wgpu::TextureFormat::R8Unorm);
        let chroma = self.upload_plane(chroma, w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm);
        let out = self.texture(w, h, FORMAT);
        let k = n.matrix.factors();
        let params = Params {
            rect: n.fit.map(|v| v as f32),
            shift: [k[0], k[1], k[2], k[3]],
            flags: [k[4] as u32, 0, 0, 0],
            ..Params::default()
        };
        self.draw(&out, Pass::FromNv12, [0, 0, w, h], &params, [Some(&luma), Some(&chroma), None], None);
        out
    }

    pub(super) fn clear(&self, target: &Tex) {
        target.used.set(self.batch.get());
        self.encode(|e| {
            let _ = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        });
    }

    pub(super) fn copy(&self, from: &Tex, to: &Tex) {
        let batch = self.batch.get();
        from.used.set(batch);
        to.used.set(batch);
        self.encode(|e| {
            e.copy_texture_to_texture(from.texture.as_image_copy(), to.texture.as_image_copy(), to.extent())
        });
    }

    /// One pass over the pixels `area` (left, top, right, bottom) of `target`.
    pub(super) fn draw(
        &self,
        target: &Tex,
        pass: Pass,
        area: [usize; 4],
        params: &Params,
        images: [Option<&Tex>; 3],
        table: Option<&wgpu::Buffer>,
    ) {
        let [x0, y0, x1, y1] = [area[0], area[1], area[2].min(target.w), area[3].min(target.h)];
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if self.params.borrow().len() + SLOT > SLOT * SLOTS {
            self.flush();
        }
        let offset = {
            let mut list = self.params.borrow_mut();
            let at = list.len();
            list.extend_from_slice(bytemuck::bytes_of(params));
            list.resize(at + SLOT, 0);
            at as u32
        };
        let view = |n: usize| &images[n].unwrap_or(&self.blank).view;
        let group = self.dev.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.dev.images_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view(0)) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view(1)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(view(2)) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: table.unwrap_or(&self.no_table).as_entire_binding(),
                },
            ],
        });
        let batch = self.batch.get();
        target.used.set(batch);
        images.iter().flatten().for_each(|t| t.used.set(batch));
        self.encode(|e| {
            let mut rp = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.dev.pipes[&pass]);
            rp.set_bind_group(0, &self.params_group, &[offset]);
            rp.set_bind_group(1, &group, &[]);
            rp.set_scissor_rect(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
            rp.draw(0..3, 0..1);
        });
    }

    /// Sends everything gathered so far to the card.
    pub(super) fn flush(&self) -> wgpu::SubmissionIndex {
        {
            let mut params = self.params.borrow_mut();
            if !params.is_empty() {
                self.dev.queue.write_buffer(&self.params_buf, 0, &params);
                params.clear();
            }
        }
        let commands = self.encoder.borrow_mut().take().map(|e| e.finish());
        let index = self.dev.queue.submit(commands);
        self.batch.set(self.batch.get() + 1);
        self.trim();
        index
    }

    /// Keeps idle pictures and upload buffers, together, within the card's
    /// budget, letting the longest unused go first. At 4K each is 33 MB.
    pub(super) fn trim(&self) {
        let idle_since = self.batch.get().saturating_sub(IDLE_AFTER);
        let mut pics = self.textures.borrow_mut();
        let mut bufs = self.uploads.borrow_mut();
        let pic_idle = |t: &Rc<Tex>| Rc::strong_count(t) == 1 && t.used.get() < idle_since;
        let buf_idle = |used: &Cell<u64>| used.get() < idle_since;
        let mut spare = pics.iter().filter(|t| pic_idle(t)).map(|t| t.bytes()).sum::<usize>()
            + bufs.iter().filter(|(_, u)| buf_idle(u)).map(|(b, _)| b.size() as usize).sum::<usize>();
        while spare > self.dev.spare_bytes {
            let pic = pics.iter().enumerate().filter(|(_, t)| pic_idle(t)).min_by_key(|(_, t)| t.used.get());
            let pic = pic.map(|(at, t)| (at, t.used.get()));
            let buf =
                bufs.iter().enumerate().filter(|(_, (_, u))| buf_idle(u)).min_by_key(|(_, (_, u))| u.get());
            let buf = buf.map(|(at, (_, u))| (at, u.get()));
            spare -= match (pic, buf) {
                (Some((at, a)), Some((_, b))) if a <= b => pics.remove(at).bytes(),
                (_, Some((at, _))) => bufs.remove(at).0.size() as usize,
                (Some((at, _)), None) => pics.remove(at).bytes(),
                (None, None) => break,
            };
        }
    }

    /// Bytes of idle pictures and upload buffers, as `trim` counts them.
    #[cfg(test)]
    pub(super) fn idle_bytes(&self) -> usize {
        let idle_since = self.batch.get().saturating_sub(IDLE_AFTER);
        let textures = self.textures.borrow();
        let pics = textures.iter().filter(|t| Rc::strong_count(t) == 1 && t.used.get() < idle_since);
        let uploads = self.uploads.borrow();
        let bufs = uploads.iter().filter(|(_, u)| u.get() < idle_since);
        pics.map(|t| t.bytes()).sum::<usize>() + bufs.map(|(b, _)| b.size() as usize).sum::<usize>()
    }

    /// See `Frame::blit_region` and `Frame::blit_shape`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn blit(
        &self,
        target: &Tex,
        src: &Tex,
        crop: [f32; 4],
        [x, y, w, h]: [f32; 4],
        opacity: u8,
        radius: f32,
        mask: Option<&Mask>,
    ) {
        if w < 1.0 || h < 1.0 || opacity == 0 {
            return;
        }
        let (tw, th) = (target.w as f32, target.h as f32);
        let (x0, x1) = (x.max(0.0) as usize, (x + w).min(tw).max(0.0) as usize);
        let (y0, y1) = (y.max(0.0) as usize, (y + h).min(th).max(0.0) as usize);
        let (sw, sh) = (src.w as f32, src.h as f32);
        let params = Params {
            rect: [x, y, w, h],
            map: [
                crop[0] * sw,
                crop[2] * sh,
                (1.0 - crop[0] - crop[1]) * sw / w,
                (1.0 - crop[2] - crop[3]) * sh / h,
            ],
            colour: [0.0, 0.0, 0.0, opacity as f32],
            misc: [radius, 0.0, 0.0, 0.0],
            shape: mask.map_or([0.0; 4], |m| m.shape),
            edge: mask.map_or([0.0; 4], |m| m.edge),
            ..Params::default()
        };
        self.draw(target, Pass::Blit, [x0, y0, x1, y1], &params, [Some(src), None, None], None);
    }

    /// See `Frame::transform` when it turns.
    pub(super) fn turn(&self, target: &Tex, src: &Tex, t: &Turn, opacity: u8) {
        let params = Params {
            turn: [t.sin, t.cos, t.zoom, if t.mirror { 1.0 } else { 0.0 }],
            centre: [t.cx, t.cy, t.pan_x, t.pan_y],
            bounds: t.bounds,
            colour: [0.0, 0.0, 0.0, opacity as f32],
            ..Params::default()
        };
        self.draw(target, Pass::Turn, [0, 0, target.w, target.h], &params, [Some(src), None, None], None);
    }
}

/// A band of an upload buffer. `WriteOnly` is only `Send` for sized contents,
/// not slices, though a slice is the same pointer and length.
pub(super) struct Band<'a>(wgpu::WriteOnly<'a, [u8]>);

// SAFETY: bands are disjoint parts of one write mapping, each written by a
// single thread, all done before the mapping is released; nothing is read.
unsafe impl Send for Band<'_> {}

pub(super) fn new_tex(
    device: &wgpu::Device,
    w: usize,
    h: usize,
    format: wgpu::TextureFormat,
    batch: u64,
) -> Tex {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    Tex { texture, view, w, h, format, used: Cell::new(batch) }
}
