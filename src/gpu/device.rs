//! Opening the graphics card, once for every engine in the process.

use super::*;

/// The graphics card, opened once and shared by every engine in the process.
pub(super) struct Device {
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) name: String,
    pub(super) max_side: usize,
    pub(super) params_layout: wgpu::BindGroupLayout,
    pub(super) images_layout: wgpu::BindGroupLayout,
    pub(super) pipes: HashMap<Pass, wgpu::RenderPipeline>,
    /// Why the card was given up, from its own reports or ours.
    pub(super) broken: Arc<Mutex<Option<String>>>,
    /// Bytes of idle pictures and buffers kept for later: a few 4K frames
    /// on a card of its own, fewer on one sharing the computer's memory.
    pub(super) spare_bytes: usize,
}

/// The real card, shared by every engine in the process.
pub(super) static HARDWARE: Opening<Arc<Device>> = Opening::new();
/// Any card, emulated ones included: enough to check pictures in tests.
#[cfg(test)]
pub(super) static ANY: std::sync::LazyLock<Result<Arc<Device>, String>> =
    std::sync::LazyLock::new(|| Device::open(true).map(Arc::new));

impl Device {
    pub(super) fn failure(&self) -> Option<String> {
        self.broken.lock().unwrap().clone()
    }

    /// From now on every painter on this card leaves it, and nothing waits
    /// for it any more.
    pub(super) fn give_up(&self, why: impl FnOnce() -> String) {
        self.broken.lock().unwrap().get_or_insert_with(why);
    }

    pub(super) fn opened_real() -> Result<Arc<Device>, String> {
        Device::open(false).map(Arc::new)
    }

    /// With `software`, an emulated card will do: enough to check pictures,
    /// far too slow for a show.
    pub(super) fn open(software: bool) -> Result<Device, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        };
        let adapter =
            pollster::block_on(instance.request_adapter(&options)).map_err(|_| t!("gpu.none").to_string())?;
        let info = adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu && !software {
            return Err(t!("gpu.software_only", name = info.name));
        }
        let limits = adapter.limits();
        let max_side = limits.max_texture_dimension_2d as usize;
        let desc = wgpu::DeviceDescriptor {
            label: Some("LiveCraft"),
            required_limits: limits,
            ..Default::default()
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&desc)).map_err(|e| t!("gpu.unusable", error = e))?;
        let broken = Arc::new(Mutex::new(None));
        let said = broken.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            said.lock().unwrap().get_or_insert_with(|| t!("gpu.error", error = e));
        }));
        let said = broken.clone();
        device.set_device_lost_callback(move |_, why| {
            said.lock().unwrap().get_or_insert_with(|| t!("gpu.lost", reason = why));
        });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositing"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../gpu.wgsl").into()),
        });
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                },
                count: None,
            }],
        });
        let image = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let table = wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let images_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[image(0), image(1), image(2), table],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&params_layout), Some(&images_layout)],
            immediate_size: 0,
        });
        let pipe = |pass: Pass| {
            let blend = pass.over().then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(pass.entry()),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(pass.entry()),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipes = Pass::ALL.into_iter().map(|p| (p, pipe(p))).collect();
        if let Some(why) = broken.lock().unwrap().clone() {
            return Err(why);
        }
        let name = format!("{} ({:?})", info.name, info.backend);
        let spare_bytes =
            if info.device_type == wgpu::DeviceType::DiscreteGpu { 256 << 20 } else { 128 << 20 };
        Ok(Device { device, queue, name, max_side, params_layout, images_layout, pipes, broken, spare_bytes })
    }
}

/// Something slow to open, opened on a thread of its own. Once it failed, or
/// was found given up, the next request opens it anew: unticking and ticking
/// the setting again tries the card again.
pub(super) struct Opening<T> {
    pub(super) slot: Mutex<Option<Arc<OnceLock<Result<T, String>>>>>,
}

impl<T: Clone + Send + Sync + 'static> Opening<T> {
    pub(super) const fn new() -> Self {
        Opening { slot: Mutex::new(None) }
    }

    /// `None` while it opens. `gone` tells why an opened one cannot be used
    /// any more, if it cannot.
    pub(super) fn get(
        &self,
        open: fn() -> Result<T, String>,
        gone: impl Fn(&T) -> Option<String>,
    ) -> Option<Result<T, String>> {
        let mut slot = self.slot.lock().unwrap();
        if let Some(Ok(t)) = slot.as_ref().and_then(|o| o.get())
            && gone(t).is_some()
        {
            *slot = None;
        }
        let opening = slot.get_or_insert_with(|| {
            let cell = Arc::new(OnceLock::new());
            let fill = cell.clone();
            std::thread::spawn(move || {
                let _ = fill.set(open());
            });
            cell
        });
        let opened = opening.get()?.clone();
        if opened.is_err() {
            // Said once; asked again, it is tried anew.
            *slot = None;
        }
        Some(opened)
    }
}
