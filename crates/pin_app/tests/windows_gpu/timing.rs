//! The app's per-submit timestamp scheme. Read one batch after the run
//! instead of polling a ring or waiting between frames.
use pin_app::orchestrator::gpu_sample_ns;
use pin_render::gpu::{self, GpuContext, wgpu};

// Two six-face probes plus the playfield. Leave room for 16 submits.
const STRIDE: u64 = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;
const QUERIES: u32 = (STRIDE / 8) as u32;

pub(super) struct Timings {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    counts: Vec<u32>,
    used: u32,
}

impl Timings {
    pub fn new(ctx: &GpuContext, frames: usize) -> Self {
        let device = ctx.device();
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: QUERIES,
        });
        let resolved = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: STRIDE * frames as u64,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Self {
            queries,
            resolved,
            counts: Vec::with_capacity(frames),
            used: 0,
        }
    }

    pub fn submit(&mut self, ctx: &GpuContext, cb: wgpu::CommandBuffer) {
        assert!(self.used + 2 <= QUERIES, "timestamp capacity exceeded");
        let marker = |begin: bool| {
            let mut encoder = ctx.device().create_command_encoder(&Default::default());
            drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &self.queries,
                    beginning_of_pass_write_index: begin.then_some(self.used),
                    end_of_pass_write_index: (!begin).then_some(self.used + 1),
                }),
            }));
            encoder.finish()
        };
        ctx.queue().submit([marker(true), cb, marker(false)]);
        self.used += 2;
    }

    pub fn resolve(&mut self, ctx: &GpuContext) {
        let mut encoder = ctx.device().create_command_encoder(&Default::default());
        let offset = STRIDE * self.counts.len() as u64;
        encoder.resolve_query_set(&self.queries, 0..self.used, &self.resolved, offset);
        ctx.queue().submit([encoder.finish()]);
        self.counts.push(self.used);
        self.used = 0;
    }

    // Metal may expose a timestamp period but return unusable pairs for
    // empty compute passes. Exercise the same markers before any timed run.
    #[cfg(target_os = "macos")]
    pub fn markers_work(ctx: &GpuContext) -> bool {
        let scratch = ctx.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamp preflight"),
            size: 4 * 1024 * 1024,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut timer = Self::new(ctx, 32);
        for _ in 0..32 {
            let mut encoder = ctx.device().create_command_encoder(&Default::default());
            encoder.clear_buffer(&scratch, 0, None);
            timer.submit(ctx, encoder.finish());
            timer.resolve(ctx);
        }
        let valid = timer.try_finish(ctx).is_some();
        assert!(!ctx.device_lost());
        valid
    }

    pub fn finish(self, ctx: &GpuContext) -> Vec<(u64, u64)> {
        self.try_finish(ctx)
            .expect("invalid or missing GPU timestamp pair")
    }

    fn try_finish(self, ctx: &GpuContext) -> Option<Vec<(u64, u64)>> {
        let n = self.resolved.size();
        let dst = staging(ctx, n);
        let mut encoder = ctx.device().create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &dst, 0, n);
        ctx.queue().submit([encoder.finish()]);
        let bytes = read(ctx, &dst);
        let period = ctx.queue().get_timestamp_period();
        self.counts
            .into_iter()
            .zip(bytes.chunks_exact(STRIDE as usize))
            .map(|(count, row)| {
                let stamps: Vec<_> = row[..count as usize * 8]
                    .chunks_exact(16)
                    .map(|pair| {
                        let t = |i| u64::from_le_bytes(pair[i..i + 8].try_into().unwrap());
                        gpu_sample_ns(t(0), t(8), period)
                    })
                    .collect::<Option<_>>()?;
                let total = stamps.iter().sum::<u64>();
                Some((total, total - stamps.last().unwrap()))
            })
            .collect()
    }
}

fn staging(ctx: &GpuContext, size: u64) -> wgpu::Buffer {
    ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn read(ctx: &GpuContext, buffer: &wgpu::Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        tx.send(result).unwrap()
    });
    gpu::wait_for_device(ctx.device(), gpu::READBACK_WAIT_TIMEOUT).unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let bytes = buffer.get_mapped_range(..).unwrap().to_vec();
    buffer.unmap();
    bytes
}

/// Copy the actual BGRA swapchain image before handing it to presentation.
pub(super) fn capture(ctx: &GpuContext, frame: wgpu::SurfaceTexture, path: &std::path::Path) {
    let tex = &frame.texture;
    let (w, h) = (tex.width(), tex.height());
    let pitch = (4 * w).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let dst = staging(ctx, u64::from(pitch) * u64::from(h));
    let mut encoder = ctx.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &dst,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(h),
            },
        },
        tex.size(),
    );
    ctx.queue().submit([encoder.finish()]);
    ctx.queue().present(frame);
    let mut rgb = Vec::new();
    for row in read(ctx, &dst).chunks_exact(pitch as usize) {
        for p in row[..4 * w as usize].chunks_exact(4) {
            rgb.extend([p[2], p[1], p[0]]);
        }
    }
    assert!(
        rgb.iter().max().unwrap() - rgb.iter().min().unwrap() > 64,
        "blank capture"
    );
    image::save_buffer(path, &rgb, w, h, image::ColorType::Rgb8).unwrap();
}
