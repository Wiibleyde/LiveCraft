//! Per-input processing on the card: geometry, colour, key and effects.

use super::*;

impl Painter {
    pub(super) fn table(&mut self, bytes: Vec<u8>) -> Rc<Tex> {
        if let Some(t) = self.tables.get(&bytes) {
            return t.clone();
        }
        let t = Rc::new(new_tex(&self.work.dev.device, 256, 1, FORMAT, 0));
        let layout =
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256 * 4), rows_per_image: Some(1) };
        self.work.dev.queue.write_texture(t.texture.as_image_copy(), &bytes, layout, t.extent());
        self.tables.insert(bytes, t.clone());
        t
    }

    pub(super) fn lut(&mut self, lut: &Arc<fx::Lut>) -> wgpu::Buffer {
        let key = PtrKey::of(lut);
        if let Some(b) = self.luts.get(&key) {
            return b.clone();
        }
        let packed = lut.packed();
        let buffer = self.work.dev.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("lut"),
            contents: bytemuck::cast_slice(&packed),
            usage: wgpu::BufferUsages::STORAGE,
        });
        self.luts.insert(key, buffer.clone());
        buffer
    }

    pub(super) fn mask(&mut self, mask: &Arc<Vec<u8>>, w: usize, h: usize) -> Rc<Tex> {
        let key = PtrKey::of(mask);
        if let Some(t) = self.masks.get(&key) {
            return t.clone();
        }
        let t = Rc::new(new_tex(&self.work.dev.device, w, h, wgpu::TextureFormat::R8Unorm, 0));
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w as u32),
            rows_per_image: Some(h as u32),
        };
        self.work.dev.queue.write_texture(t.texture.as_image_copy(), mask, layout, t.extent());
        self.masks.insert(key, t.clone());
        t
    }

    /// An effect over the whole picture, or only inside its crop.
    pub(super) fn effect(
        &self,
        cur: &Rc<Tex>,
        crop: [f32; 4],
        pass: Pass,
        params: &Params,
        extra: Option<&Tex>,
        table: Option<&wgpu::Buffer>,
    ) -> Rc<Tex> {
        let (w, h) = (cur.w, cur.h);
        let out = self.work.texture(w, h, FORMAT);
        let area = if crop == [0.0; 4] {
            [0, 0, w, h]
        } else {
            self.work.copy(cur, &out);
            let (x0, x1, y0, y1) = fx::crop_bounds(w, h, crop);
            [x0, y0, x1, y1]
        };
        self.work.draw(&out, pass, area, params, [Some(cur), None, extra], table);
        out
    }

    /// Colour correction and key in one pass.
    pub(super) fn colour_and_key(&mut self, cur: &Rc<Tex>, input: &Input, fill: Option<&Pic>) -> Rc<Tex> {
        let (w, h) = (cur.w, cur.h);
        let mut params = Params::default();
        let mut table = None;
        let c = &input.colour;
        if !c.is_identity() {
            let t = [fx::colour_table(c, 0), fx::colour_table(c, 1), fx::colour_table(c, 2)];
            table = Some(self.table((0..256).flat_map(|i| [t[0][i], t[1][i], t[2][i], 255]).collect()));
            params.flags[0] = 1;
            if c.saturation != 1.0 || c.hue != 0.0 {
                let m = fx::colour_matrix(c.saturation, c.hue);
                params.m0 = [m[0][0], m[0][1], m[0][2], 1.0];
                params.m1 = [m[1][0], m[1][1], m[1][2], 0.0];
                params.m2 = [m[2][0], m[2][1], m[2][2], 0.0];
            }
            params.key[3] = c.alpha.clamp(0.0, 1.0);
        }
        let key = &input.key;
        let k = fx::KeyParams::of(key);
        params.key[..3].copy_from_slice(&[k.lo, k.span, k.spill]);
        params.key_colour = [k.colour[0], k.colour[1], k.colour[2], 0.0];
        params.flags[2] = k.spill_channel as u32;
        let mut fill_tex = None;
        params.flags[1] = match key.mode {
            KeyMode::Off => 0,
            KeyMode::Colour => 1,
            KeyMode::Chroma => 2,
            KeyMode::Luma => 3,
            KeyMode::Fill => {
                fill_tex = fill.filter(|f| (f.0.w, f.0.h) == (w, h)).map(|f| self.work.tex(f));
                params.flags[3] = fill_tex.is_some() as u32;
                4
            }
        };
        let out = self.work.texture(w, h, FORMAT);
        let images = [Some(&**cur), fill_tex.as_deref(), table.as_deref()];
        self.work.draw(&out, Pass::Process, [0, 0, w, h], &params, images, None);
        out
    }

    /// See `Frame::transform`.
    pub(super) fn place(&self, cur: &Rc<Tex>, input: &Input) -> Rc<Tex> {
        let (w, h) = (cur.w, cur.h);
        let out = self.work.texture(w, h, FORMAT);
        self.work.clear(&out);
        match fx::placement(w, h, &input.position, input.mirror) {
            Placed::Box { crop, x, y, w, h } => self.work.blit(&out, cur, crop, [x, y, w, h], 255, 0.0, None),
            Placed::Turned(t) => self.work.turn(&out, cur, &t, 255),
        }
        out
    }

    /// An effect made on the card; `None` leaves the picture as it is.
    pub(super) fn apply_effect(&mut self, cur: &Rc<Tex>, e: &Effect) -> Option<Rc<Tex>> {
        match e.kind {
            EffectKind::Lut => {
                let lut = fx::load_lut(&e.path)?;
                let table = self.lut(&lut);
                let params = Params {
                    flags: [(e.strength.clamp(0.0, 1.0) * 256.0) as u32, 0, 0, 0],
                    ..Params::default()
                };
                Some(self.effect(cur, e.crop, Pass::Lut, &params, None, Some(&table)))
            }
            EffectKind::AlphaMask if e.shape.is_on() => {
                let (mask, border) = fx::shape_masks(e, cur.w, cur.h);
                let mut params = Params { shape: mask.shape, edge: mask.edge, ..Params::default() };
                if let Some(border) = border {
                    let [r, g, b] = e.border.color.map(f32::from);
                    params.colour = [r, g, b, 1.0];
                    (params.turn, params.centre) = (border.shape, border.edge);
                }
                Some(self.effect(cur, e.crop, Pass::Shape, &params, None, None))
            }
            EffectKind::AlphaMask => {
                let (w, h) = (cur.w, cur.h);
                let mask = fx::load_mask(&e.path, w, h)?;
                let mask = self.mask(&mask, w, h);
                Some(self.effect(cur, e.crop, Pass::Mask, &Params::default(), Some(&mask), None))
            }
            // Made by the processor: see `process`.
            EffectKind::Blur | EffectKind::Sharpen => None,
        }
    }
}
