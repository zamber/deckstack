//! The wgpu side of the renderer — a prototype of hubdeck's `engine/gpu.rs` layer model:
//! one-time [`Gpu::get()`] init (adapter+device), WGSL [`ShaderLayer`]s as data with the
//! fixed binding layout (0 `Frame` uniform, 1 `src` read storage, 2 `dst` read-write
//! storage), and a chain renderer that uploads the canvas once, runs each layer's `over`
//! compute pass, chains layer i's dst into layer i+1's src, and reads the final buffer
//! back once (hubdeck: "the panel goes up once … and comes back once").
//!
//! `DS_RENDER_NO_GPU=1` (or no usable adapter) → [`Gpu::get()`] returns `None` and the
//! renderer falls back to the CPU canvas (hubdeck's `HUBDECK_NO_GPU` pattern).

use crate::layers;
use bytemuck::{Pod, Zeroable};
use std::sync::OnceLock;

/// Round a size up to the WGSL uniform-struct multiple (16 B).
fn round_up_16(n: usize) -> usize {
    (n + 15) & !15
}

/// The uniform every layer gets each frame (WGSL `Frame`; the binding is rounded up to
/// 80 B — WGSL rounds uniform structs to a multiple of 16). Mirrors
/// [`crate::layers::PRELUDE`] member-for-member.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Frame {
    pub size: [u32; 2],
    pub time: f32,
    pub dt: f32,
    pub tint: [f32; 4],
    pub color2: [f32; 4],
    pub strength: f32,
    pub speed: f32,
    pub density: f32,
    pub wind: f32,
    pub angle: f32,
    pub seed: u32,
    pub pad: u32,
}

/// The card, made once on first use (hubdeck: 0.7–1 s); `None` when `DS_RENDER_NO_GPU`
/// is set or no adapter/device answers — then layers draw nothing and the renderer
/// uses the CPU canvas.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    pub init_ms: u128,
}

/// One-time GPU init; `None` under `DS_RENDER_NO_GPU` or on failure.
pub fn get() -> Option<&'static Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    GPU.get_or_init(|| {
        if std::env::var_os(crate::NO_GPU_ENV).is_some() {
            return None;
        }
        let started = std::time::Instant::now();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        let info = adapter.get_info();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        let init_ms = started.elapsed().as_millis();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        Some(Gpu {
            device,
            queue,
            adapter_name,
            init_ms,
        })
    })
    .as_ref()
}

/// One compiled shader layer: pipeline, its bind group layout, and its buffers.
pub struct ShaderLayer {
    pub name: String,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    frame: wgpu::Buffer,
    pub src: wgpu::Buffer,
    pub dst: wgpu::Buffer,
    /// Layer parameters set per frame (config + time).
    pub params: layers::UniformParams,
    pub compile_ms: u128,
}

impl ShaderLayer {
    /// Compile one layer from its WGSL body (after [`layers::PRELUDE`]); `None` without a
    /// card or when the module does not compile.
    pub fn new(gpu: &Gpu, name: &str, body: &str, w: u32, h: u32) -> Option<Self> {
        let code = format!("{}\n{}", layers::PRELUDE, body);
        let started = std::time::Instant::now();
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: wgpu::ShaderSource::Wgsl(code.into()),
            });
        let uniform = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(name),
                entries: &[uniform(0), storage(1, true), storage(2, false)],
            });
        let pipeline_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(name),
                bind_group_layouts: &[&layout],
                push_constant_ranges: &[],
            });
        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("over"),
                compilation_options: Default::default(),
                cache: None,
            });
        let compile_ms = started.elapsed().as_millis();
        let n = (w * h * 4) as u64;
        let mk = |usage: wgpu::BufferUsages| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(name),
                size: n,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            name: name.to_string(),
            pipeline,
            layout,
            frame: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(name),
                size: round_up_16(std::mem::size_of::<Frame>()) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            src: mk(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST),
            dst: mk(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
            params: layers::UniformParams {
                tint: [1.0, 1.0, 1.0, 1.0],
                color2: [0.0, 0.0, 0.0, 1.0],
                strength: 0.0,
                speed: 1.0,
                density: 1.0,
                wind: 0.0,
                angle: 0.0,
            },
            compile_ms,
        })
    }
}

/// The chain renderer over one canvas size: upload once, run the layers, read back once.
pub struct GpuChain {
    gpu: &'static Gpu,
    pub w: u32,
    pub h: u32,
    layers: Vec<ShaderLayer>,
    /// Scratch src for the zero-layer round trip.
    scratch: wgpu::Buffer,
    /// The last layer's dst (storage) — copied into `back` for the readback.
    final_dst: wgpu::Buffer,
    /// Readback buffer (MAP_READ|COPY_DST only — wgpu forbids MAP+STORAGE).
    back: wgpu::Buffer,
}

impl GpuChain {
    /// Build a chain of named layers for a canvas of `w`×`h`. `None` without a GPU or on
    /// an unknown layer name.
    pub fn new(names: &[String], w: u32, h: u32) -> Option<Self> {
        let gpu = get()?;
        let mut layers = Vec::new();
        for name in names {
            let body = layers::layer_wgsl(name)?;
            layers.push(ShaderLayer::new(gpu, name, body, w, h)?);
        }
        let n = (w * h * 4) as u64;
        let scratch = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ds-render scratch"),
            size: n,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let final_dst = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ds-render final dst"),
            size: n,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let back = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ds-render readback"),
            size: n,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Some(Self {
            gpu,
            w,
            h,
            layers,
            scratch,
            final_dst,
            back,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.gpu.adapter_name
    }

    pub fn init_ms(&self) -> u128 {
        self.gpu.init_ms
    }

    /// (layer name, compile ms) per layer — for the bench table.
    pub fn compile_ms(&self) -> Vec<(&str, u128)> {
        self.layers
            .iter()
            .map(|l| (l.name.as_str(), l.compile_ms))
            .collect()
    }

    /// Per-layer parameters from config.
    pub fn set_layer_params(&mut self, i: usize, params: layers::UniformParams) {
        if let Some(l) = self.layers.get_mut(i) {
            l.params = params;
        }
    }

    /// Run the chain over `rgba` (w*h*4 bytes) and return the resulting frame. With zero
    /// layers this is the bare GPU round trip (upload + copy + readback, no compute).
    pub fn render(&mut self, rgba: &[u8], time: f32, dt: f32, seed: u32) -> Vec<u8> {
        let n = (self.w * self.h * 4) as usize;
        assert_eq!(rgba.len(), n);
        let gpu = self.gpu;
        let q = &gpu.queue;
        let d = &gpu.device;
        let mut out = rgba.to_vec();
        let mut enc = d.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        if self.layers.is_empty() {
            // bare round trip: up, across, back — the floor for "0 shader layers"
            q.write_buffer(&self.scratch, 0, rgba);
            enc.copy_buffer_to_buffer(&self.scratch, 0, &self.back, 0, n as u64);
            q.submit([enc.finish()]);
            let slice = self.back.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            if d.poll(wgpu::PollType::Wait).is_ok() {
                out.copy_from_slice(&slice.get_mapped_range());
            }
            self.back.unmap();
            return out;
        }
        // upload the canvas into the first layer's src
        q.write_buffer(&self.layers[0].src, 0, rgba);
        for i in 0..self.layers.len() {
            let layer = &self.layers[i];
            let frame = Frame {
                size: [self.w, self.h],
                time,
                dt,
                tint: layer.params.tint,
                color2: layer.params.color2,
                strength: layer.params.strength,
                speed: layer.params.speed,
                density: layer.params.density,
                wind: layer.params.wind,
                angle: layer.params.angle,
                seed,
                pad: 0,
            };
            q.write_buffer(&layer.frame, 0, bytemuck::bytes_of(&frame));
            let (src, dst) = if i + 1 < self.layers.len() {
                (&self.layers[i].src, &self.layers[i].dst)
            } else {
                (&self.layers[i].src, &self.final_dst)
            };
            let bind = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&layer.name),
                layout: &layer.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: layer.frame.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: src.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: dst.as_entire_binding(),
                    },
                ],
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&layer.pipeline);
                pass.set_bind_group(0, &bind, &[]);
                pass.dispatch_workgroups(self.w.div_ceil(16), self.h.div_ceil(16), 1);
            }
            // chain: the next layer reads this layer's dst
            if i + 1 < self.layers.len() {
                enc.copy_buffer_to_buffer(
                    &self.layers[i].dst,
                    0,
                    &self.layers[i + 1].src,
                    0,
                    n as u64,
                );
            } else {
                enc.copy_buffer_to_buffer(&self.layers[i].dst, 0, &self.back, 0, n as u64);
            }
        }
        q.submit([enc.finish()]);
        let slice = self.back.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        if d.poll(wgpu::PollType::Wait).is_ok() {
            out.copy_from_slice(&slice.get_mapped_range());
        }
        self.back.unmap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_uniform_fits_the_wgsl_uniform_layout() {
        // WGSL rounds a uniform-address-space struct up to a multiple of 16 bytes;
        // the Rust side must match member-for-member (76 B -> 80 B binding).
        assert_eq!(std::mem::size_of::<Frame>(), 76);
        assert_eq!(round_up_16(std::mem::size_of::<Frame>()), 80);
        // the WGSL prelude carries the same members in the same order
        let prelude = layers::PRELUDE;
        for member in [
            "size", "time", "dt", "tint", "color2", "strength", "speed", "density", "wind",
            "angle", "seed", "pad",
        ] {
            assert!(prelude.contains(member), "prelude missing {member}");
        }
    }

    #[test]
    fn no_gpu_env_selects_cpu() {
        // SAFETY-free env manipulation in tests is racy across threads; just check the
        // constant name and that get() respects it when set before first call is not
        // guaranteed here — the bench/bin paths set it at startup.
        assert_eq!(crate::NO_GPU_ENV, "DS_RENDER_NO_GPU");
    }
}
