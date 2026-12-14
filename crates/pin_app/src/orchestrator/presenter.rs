//! The presenter thread of a backglass / score surface (PR #21 round 4,
//! D19: "a separate presenter if only FIFO is available").
//!
//! The render thread draws the surface's table frame into an offscreen
//! texture ([`offscreen_frame_texture`], of the surface format without its
//! sRGB suffix, so display layers blend in display-encoded space: issue #10)
//! and
//! posts it through the latest-frame [`Handoff`]. The presenter thread owns
//! the `wgpu::Surface`; it reconfigures on a size change, acquires the
//! swap-chain image (the only call that may block on vertical blank),
//! copies the frame into it ([`FrameCopy`]: `copy_texture_to_texture` when
//! the surface allows `COPY_DST`, otherwise a fullscreen-triangle blit) and
//! presents.
//!
//! # The `gpu_lock` (D19, #312)
//!
//! One `gpu_lock` per device serialises every call that uses the device's
//! queue or waits for the whole device, on the render thread and on every
//! presenter thread: `queue.submit`, `queue.present`, and
//! `Surface::configure` (on Vulkan, reconfiguring a configured surface runs
//! `vkDeviceWaitIdle`, which needs every queue of the device externally
//! synchronised). A presenter thread holds it across its submit *and* its
//! present ([`submit_then_present`]), so a configure on another thread can
//! never wait for idle while that thread is inside `vkQueuePresentKHR`.
//! Dropping a configured surface also waits for idle, so the render thread
//! retires a table presenter through `AppSurfaces::into_sources` (which
//! joins every presenter thread before any surface drops) rather than by
//! dropping it (`threads.rs`). The render thread's own present of a direct
//! surface now runs under `gpu_lock`, and `AppSurfaces` retires its
//! presenters before its surfaces drop (`present.rs`, #430; DECISIONS
//! "#312 KP-141 — gpu_lock note superseded by #430").
//!
//! Lock rule: `gpu_lock` is a leaf. While holding it, take no other
//! application lock (hand-off, hand-back slot, stats) and never block on a
//! channel receive, a thread join, a sleep or a swap-chain acquire
//! (`get_current_texture`, which may wait for vertical blank). The only
//! wait under it is the bounded device wait between configure retries
//! ([`CONFIGURE_WAIT_TIMEOUT`]). wgpu's internal locks are taken inside it,
//! never the other way round, so it cannot deadlock.

use super::handoff::{Handoff, Outcome};
use pin_render::gpu::wgpu;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks the device's `gpu_lock` (it guards no data, so a poisoned lock is
/// still usable). See the module doc for what it covers and the lock rule.
pub(crate) fn lock_gpu(m: &Mutex<()>) -> MutexGuard<'_, ()> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `submit` then `present` with `gpu_lock` held across both (#312):
/// no configure or surface wait on another thread can run between or
/// during them. `present` must not block on vertical blank (a
/// `queue.present`; the acquire stays outside the lock).
pub(crate) fn submit_then_present<R>(
    gpu_lock: &Mutex<()>,
    submit: impl FnOnce(),
    present: impl FnOnce() -> R,
) -> R {
    let _g = lock_gpu(gpu_lock);
    submit();
    present()
}

/// Polls a future that wgpu resolves synchronously on native backends
/// (error scopes), yielding between polls; `None` if it never resolves.
fn resolve<F: core::future::Future>(f: F) -> Option<F::Output> {
    let mut f = core::pin::pin!(f);
    let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
    for _ in 0..10_000 {
        if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return Some(v);
        }
        std::thread::yield_now();
    }
    None
}

/// Configure attempts per [`configure_surface`] call.
const CONFIGURE_ATTEMPTS: u32 = 4;

/// Longest device wait between configure attempts.
const CONFIGURE_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Configures `surface` under `gpu_lock`, capturing validation errors with
/// an error scope instead of letting wgpu's default handler panic.
/// `Surface::configure` reports an error when the queue is still busy after
/// its idle wait (possible with another thread submitting on the device),
/// so a failure is retried a few times after a bounded device wait.
/// `false` when every attempt failed.
pub(crate) fn configure_surface(
    device: &wgpu::Device,
    surface: &wgpu::Surface<'_>,
    config: &wgpu::SurfaceConfiguration,
    gpu_lock: &Mutex<()>,
) -> bool {
    configure_with_retries(gpu_lock, CONFIGURE_ATTEMPTS, |attempt| {
        if attempt > 0 {
            let _ = pin_render::gpu::wait_for_device(device, CONFIGURE_WAIT_TIMEOUT);
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        surface.configure(device, config);
        matches!(resolve(scope.pop()), Some(None))
    })
}

/// The lock and retry structure of [`configure_surface`] (the test seam):
/// holds `gpu_lock` across every attempt (each a configure, after the
/// first preceded by a bounded device wait) and stops at the first that
/// succeeds; `false` when all `attempts` failed.
fn configure_with_retries(
    gpu_lock: &Mutex<()>,
    attempts: u32,
    mut attempt: impl FnMut(u32) -> bool,
) -> bool {
    let _g = lock_gpu(gpu_lock);
    (0..attempts).any(&mut attempt)
}

/// How the presenter thread copies a frame into the swap-chain image.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CopyPath {
    /// `copy_texture_to_texture` (the surface allows `COPY_DST`; formats
    /// and extents are equal).
    CopyDst,
    /// A fullscreen-triangle render pass sampling the frame (the surface
    /// lacks `COPY_DST`).
    Blit,
}

impl CopyPath {
    /// The path for a surface whose capabilities allow `usages`.
    pub fn for_usages(usages: wgpu::TextureUsages) -> CopyPath {
        if usages.contains(wgpu::TextureUsages::COPY_DST) {
            CopyPath::CopyDst
        } else {
            CopyPath::Blit
        }
    }

    /// The usages to configure the surface (or a stand-in target) with.
    pub fn target_usages(self) -> wgpu::TextureUsages {
        match self {
            CopyPath::CopyDst => {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST
            }
            CopyPath::Blit => wgpu::TextureUsages::RENDER_ATTACHMENT,
        }
    }
}

/// An offscreen frame texture of the hand-off pool: `format`, `size`
/// pixels, usable as render target, copy source and sampled texture.
pub fn offscreen_frame_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("presenter frame"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

const BLIT_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the target; uv (0, 0) is the top-left texel.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4<f32> {
    return textureSample(src, samp, v.uv);
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

// A non-sRGB source into an `*Srgb` target: the source holds encoded
// values, which the target's write encodes again, so decode them first
// (the stored bytes then equal the source bytes up to rounding).
@fragment
fn fs_decode(v: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src, samp, v.uv);
    return vec4<f32>(srgb_to_linear(c.r), srgb_to_linear(c.g), srgb_to_linear(c.b), c.a);
}
"#;

/// Whether the blit from a `src`-format texture into a `dst`-format target
/// decodes the sampled colour (`fs_decode`): a non-sRGB source holds
/// display-encoded bytes, and an `*Srgb` target would encode them a second
/// time. Same-encoding pairs blit unchanged (`fs`).
pub(crate) fn blit_decodes(src: wgpu::TextureFormat, dst: wgpu::TextureFormat) -> bool {
    dst.has_srgb_suffix() && !src.has_srgb_suffix()
}

/// Whether `src`/`dst` form a supported pair on either path: equal
/// formats, or a non-sRGB source into its `*Srgb` twin. An `*Srgb` source
/// into a non-sRGB target is not supported on either path. A raw copy
/// (`CopyDst`) would preserve the stored bytes (an sRGB byte of 128 stays
/// 128), while a blit samples through the sRGB view, which decodes on
/// sampling, so the plain target would store about 55. The two paths would
/// disagree; rejecting the pair on both keeps `FrameCopy`'s result
/// independent of the path.
fn same_or_srgb_twin(src: wgpu::TextureFormat, dst: wgpu::TextureFormat) -> bool {
    src == dst
        || (dst.has_srgb_suffix() && !src.has_srgb_suffix() && src == dst.remove_srgb_suffix())
}

/// Whether the blit pipeline can use `src` (sampled as a filterable float
/// texture) and `dst` (a float-output colour render target) on a device
/// with `features` enabled (callers pass `device.features()`): neither is
/// compressed, the source's sample type is filterable float, the
/// destination's a float type, and the destination's guaranteed usages
/// include `RENDER_ATTACHMENT`. Taking `features` keeps this GPU-free.
fn blit_formats_usable(
    src: wgpu::TextureFormat,
    dst: wgpu::TextureFormat,
    features: wgpu::Features,
) -> bool {
    let float = |f: wgpu::TextureFormat| {
        matches!(
            f.sample_type(None, Some(features)),
            Some(wgpu::TextureSampleType::Float { .. })
        )
    };
    !src.is_compressed()
        && !dst.is_compressed()
        && src.sample_type(None, Some(features))
            == Some(wgpu::TextureSampleType::Float { filterable: true })
        && float(dst)
        && dst
            .guaranteed_format_features(features)
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
}

/// Whether [`FrameCopy::with_source`] supports a `src` frame into a `dst`
/// target along `path` on a device with `features` (pure, GPU-free).
///
/// - [`CopyPath::CopyDst`]: equal formats, or a non-sRGB source into its
///   `*Srgb` twin (`copy_texture_to_texture` copies raw bytes, so any such
///   pair is valid, including compressed and integer formats).
/// - [`CopyPath::Blit`]: the same pair rule, and both formats must suit
///   the float-sampling, float-output blit pipeline on `features`: the source samples as
///   a filterable float texture, the destination is a renderable float
///   colour format, and neither is compressed. So `Bc1RgbaUnorm` into
///   `Bc1RgbaUnormSrgb` or `Rgba8Uint` into itself is rejected here though
///   valid for `CopyDst`.
///
/// An `*Srgb` source into a non-sRGB target is unsupported on both paths.
pub(crate) fn copy_pair_supported(
    src: wgpu::TextureFormat,
    dst: wgpu::TextureFormat,
    path: CopyPath,
    features: wgpu::Features,
) -> bool {
    same_or_srgb_twin(src, dst)
        && match path {
            CopyPath::CopyDst => true,
            CopyPath::Blit => blit_formats_usable(src, dst, features),
        }
}

struct Blit {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

/// Copies a frame texture into a swap-chain image (or any target texture
/// of the same format) along a [`CopyPath`].
pub struct FrameCopy {
    path: CopyPath,
    blit: Option<Blit>,
}

impl FrameCopy {
    /// A copier of `format` frames into targets of `format` along `path`
    /// (the blit pipeline is built only for [`CopyPath::Blit`]).
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, path: CopyPath) -> FrameCopy {
        FrameCopy::with_source(device, format, format, path)
    }

    /// A copier of `src`-format frames into targets of `dst` format along
    /// `path`. Supported pairs: equal formats, and
    /// a non-sRGB source into its `*Srgb` twin (`copy_texture_to_texture`
    /// copies the bytes; the blit decodes in the shader, so the target
    /// stores the source's bytes with no second sRGB encode). Additionally,
    /// [`CopyPath::Blit`] requires the source to sample as a filterable
    /// float texture and the destination to be a renderable float colour
    /// format, neither compressed (so e.g. `Bc1RgbaUnorm` into
    /// `Bc1RgbaUnormSrgb` and `Rgba8Uint` into itself are `CopyDst`-only).
    ///
    /// # Panics
    /// On any other pair for `path`, notably an `*Srgb` source into a
    /// non-sRGB target (the two paths would disagree): a wiring error.
    pub fn with_source(
        device: &wgpu::Device,
        src: wgpu::TextureFormat,
        dst: wgpu::TextureFormat,
        path: CopyPath,
    ) -> FrameCopy {
        assert!(
            copy_pair_supported(src, dst, path, device.features()),
            "FrameCopy: unsupported {path:?} copy of {src:?} frames into {dst:?} targets"
        );
        let format = dst;
        let fs_entry = if blit_decodes(src, dst) {
            "fs_decode"
        } else {
            "fs"
        };
        let blit = (path == CopyPath::Blit).then(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("presenter blit"),
                source: wgpu::ShaderSource::Wgsl(BLIT_SHADER.into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("presenter blit"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("presenter blit"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("presenter blit"),
                layout: Some(&pipeline_layout),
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
                    entry_point: Some(fs_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            // Nearest: equal sizes copy texel for texel.
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("presenter blit"),
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            });
            Blit {
                pipeline,
                layout,
                sampler,
            }
        });
        FrameCopy { path, blit }
    }

    /// The copy path.
    pub fn path(&self) -> CopyPath {
        self.path
    }

    /// Records the copy of `src` into `dst` (the overlapping extent for
    /// [`CopyPath::CopyDst`]; the whole of `dst` for [`CopyPath::Blit`]).
    ///
    /// # Extent precondition
    /// The format-pair check in the constructors covers formats only, not
    /// extents. A [`CopyPath::CopyDst`] copy must cover the full texture
    /// extent (wgpu rejects a partial copy) when the format is depth/stencil
    /// or when the texture is multisampled (`sample_count > 1`) of any
    /// format, so `src` and `dst` must have equal sizes in those cases. Only
    /// single-sample colour textures may copy the overlapping extent.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::Texture,
        dst: &wgpu::Texture,
    ) {
        match &self.blit {
            None => {
                let extent = wgpu::Extent3d {
                    width: src.width().min(dst.width()),
                    height: src.height().min(dst.height()),
                    depth_or_array_layers: 1,
                };
                encoder.copy_texture_to_texture(src.as_image_copy(), dst.as_image_copy(), extent);
            }
            Some(b) => {
                let src_view = src.create_view(&wgpu::TextureViewDescriptor::default());
                let dst_view = dst.create_view(&wgpu::TextureViewDescriptor::default());
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("presenter blit"),
                    layout: &b.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&src_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&b.sampler),
                        },
                    ],
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("presenter blit"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &dst_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&b.pipeline);
                pass.set_bind_group(0, &bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }
}

/// What the presenter thread owns besides the hand-off.
pub(crate) struct PresenterTarget {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    /// Owned by the thread; returned by [`run_presenter`] when its hand-off
    /// closes (#232), dropped while unwinding when it panics. Either way it
    /// leaves the thread body before the window guard (`spawn_guarded`).
    pub(crate) surface: wgpu::Surface<'static>,
    /// Already applied once on the render thread before the hand-over.
    pub(crate) config: wgpu::SurfaceConfiguration,
    /// The format of the posted frames (the surface format without its
    /// sRGB suffix, see [`FrameCopy::with_source`]).
    pub(crate) src_format: wgpu::TextureFormat,
    pub(crate) path: CopyPath,
    pub(crate) gpu_lock: std::sync::Arc<Mutex<()>>,
}

/// Whether a frame of `frame_size` still matches the published window size
/// (`current`) and may be presented.
pub(crate) fn frame_still_current(frame_size: (u32, u32), current: (u32, u32)) -> bool {
    frame_size == current
}

/// The presenter thread body: until the hand-off closes, takes the latest
/// frame, reconfigures on a size change (or after a failed configure),
/// acquires, copies, submits and presents, then returns the slot.
///
/// Returns the surface when the hand-off closes (#232), so a device-loss
/// rebuild can configure it on the new device
/// ([`AppSurfaces::into_sources`](super::AppSurfaces::into_sources)). Only
/// the surface comes back: the device, queue and copy pipeline belong to
/// the device being replaced (DECISIONS "#232 KP-110 — presenter hands back
/// its surface only"). A panic drops the surface while unwinding, inside the
/// thread body, so it still goes before the window guard.
pub(crate) fn run_presenter(
    h: &Handoff<wgpu::Texture>,
    target: PresenterTarget,
) -> wgpu::Surface<'static> {
    let PresenterTarget {
        device,
        queue,
        surface,
        mut config,
        src_format,
        path,
        gpu_lock,
    } = target;
    let copy = FrameCopy::with_source(&device, src_format, config.format, path);
    let mut configured = true;
    while let Some(frame) = h.wait_take() {
        let Some(src) = frame.payload().cloned() else {
            h.release(frame, Outcome::Skipped);
            continue;
        };
        let size = frame.size();
        if (config.width, config.height) != size {
            config.width = size.0.max(1);
            config.height = size.1.max(1);
            configured = false;
        }
        if !configured {
            configured = configure_surface(&device, &surface, &config, &gpu_lock);
            if !configured {
                h.record_configure_failure();
                h.release(frame, Outcome::Skipped);
                continue;
            }
        }
        if !frame_still_current(size, h.size()) {
            // Resized while this frame was in flight: never present it.
            h.release(frame, Outcome::Discarded);
            continue;
        }
        let (image, suboptimal) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => (t, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => (t, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                configured = false;
                h.release(frame, Outcome::Skipped);
                continue;
            }
            _ => {
                // Occluded, timeout, other: drop the frame, keep running.
                h.release(frame, Outcome::Skipped);
                continue;
            }
        };
        if !frame_still_current(size, h.size()) {
            // Resized while `get_current_texture` blocked: drop the acquired
            // image without presenting it; the next frame reconfigures.
            drop(image);
            h.release(frame, Outcome::Discarded);
            continue;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("presenter copy"),
        });
        copy.encode(&device, &mut encoder, &src, &image.texture);
        let cb = encoder.finish();
        submit_then_present(
            &gpu_lock,
            || {
                queue.submit([cb]);
            },
            || queue.present(image),
        );
        if suboptimal {
            configured = false;
        }
        h.release(frame, Outcome::Presented);
    }
    surface
}

/// Where a presenter thread leaves its surface when its body returns
/// (#232); see [`HandBack::put`] and [`HandBack::take`]. The thread body
/// holds one clone, the render thread's slot the other; whichever drops the
/// last clone drops a value never taken (a detached thread that ends late
/// therefore drops its surface on its own thread, before its window guard).
pub(crate) struct HandBack<T>(std::sync::Arc<Mutex<Option<T>>>);

impl<T> Clone for HandBack<T> {
    fn clone(&self) -> Self {
        HandBack(std::sync::Arc::clone(&self.0))
    }
}

impl<T> HandBack<T> {
    /// An empty slot.
    pub(crate) fn new() -> HandBack<T> {
        HandBack(std::sync::Arc::new(Mutex::new(None)))
    }

    fn slot(&self) -> MutexGuard<'_, Option<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Leaves `value` for the owner (the thread body's last act).
    pub(crate) fn put(&self, value: T) {
        *self.slot() = Some(value);
    }

    /// The value handed back, if any (after the thread was joined).
    pub(crate) fn take(&self) -> Option<T> {
        self.slot().take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureUsages as U;

    /// SPEC §4 Subphase 1.4 deliverable 1, D19 (#312): a presenter
    /// thread's submit and present both run with `gpu_lock` held, in that
    /// order, and the lock is free again afterwards.
    #[test]
    fn submit_and_present_both_run_under_the_gpu_lock() {
        let lock = Mutex::new(());
        let mut order = Vec::new();
        let presented = submit_then_present(
            &lock,
            || {
                assert!(lock.try_lock().is_err(), "submit ran without gpu_lock");
                order.push("submit");
            },
            || {
                assert!(lock.try_lock().is_err(), "present ran without gpu_lock");
                7
            },
        );
        order.push("present");
        assert_eq!(presented, 7);
        assert_eq!(order, ["submit", "present"]);
        assert!(lock.try_lock().is_ok(), "gpu_lock still held");
    }

    /// SPEC §4 Subphase 1.4 deliverable 1, D19 (#312): every configure
    /// attempt (and the device wait between attempts) runs with `gpu_lock`
    /// held; retries stop at the first success and give up after the
    /// attempt budget.
    #[test]
    fn configure_attempts_run_under_the_gpu_lock() {
        let lock = Mutex::new(());
        let mut seen = Vec::new();
        let ok = configure_with_retries(&lock, CONFIGURE_ATTEMPTS, |a| {
            assert!(lock.try_lock().is_err(), "attempt {a} ran without gpu_lock");
            seen.push(a);
            a == 2
        });
        assert!(ok);
        assert_eq!(seen, [0, 1, 2]);
        let mut n = 0;
        assert!(!configure_with_retries(&lock, CONFIGURE_ATTEMPTS, |_| {
            n += 1;
            false
        }));
        assert_eq!(n, CONFIGURE_ATTEMPTS);
        assert!(lock.try_lock().is_ok(), "gpu_lock still held");
    }

    /// D19 (#312): while another thread holds `gpu_lock` (a configure that
    /// waits for the device), a presenter's submit and present cannot run;
    /// they run once it is released. Synchronised with channels only (R6).
    #[test]
    fn a_held_gpu_lock_blocks_the_presenter_until_released() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        let lock = Arc::new(Mutex::new(()));
        let ran = Arc::new(AtomicBool::new(false));
        let guard = lock_gpu(&lock);
        let (started_tx, started_rx) = mpsc::channel();
        let worker = {
            let (lock, ran) = (Arc::clone(&lock), Arc::clone(&ran));
            std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                submit_then_present(&lock, || ran.store(true, Ordering::SeqCst), || ());
            })
        };
        started_rx.recv().unwrap();
        // Whatever the worker has reached, it cannot be past the lock.
        assert!(
            !ran.load(Ordering::SeqCst),
            "submit ran while gpu_lock held"
        );
        drop(guard);
        worker.join().unwrap();
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn a_frame_is_current_only_at_the_published_size() {
        assert!(frame_still_current((640, 480), (640, 480)));
        assert!(!frame_still_current((640, 480), (800, 480)));
        assert!(!frame_still_current((640, 480), (640, 600)));
    }

    #[test]
    fn copy_dst_capable_surfaces_copy_others_blit() {
        assert_eq!(
            CopyPath::for_usages(U::RENDER_ATTACHMENT | U::COPY_DST),
            CopyPath::CopyDst
        );
        assert_eq!(
            CopyPath::for_usages(U::RENDER_ATTACHMENT | U::COPY_DST | U::COPY_SRC),
            CopyPath::CopyDst
        );
        assert_eq!(CopyPath::for_usages(U::RENDER_ATTACHMENT), CopyPath::Blit);
        assert_eq!(
            CopyPath::for_usages(U::RENDER_ATTACHMENT | U::TEXTURE_BINDING),
            CopyPath::Blit
        );
        assert!(CopyPath::CopyDst.target_usages().contains(U::COPY_DST));
        assert_eq!(CopyPath::Blit.target_usages(), U::RENDER_ATTACHMENT);
    }

    /// Issue #10: a non-sRGB offscreen frame blitted into an `*Srgb`
    /// swap-chain image is decoded in the shader (else it would be encoded
    /// twice); every other pair is sampled and written unchanged.
    #[test]
    fn only_a_plain_source_into_an_srgb_target_decodes() {
        use wgpu::TextureFormat as F;
        assert!(blit_decodes(F::Bgra8Unorm, F::Bgra8UnormSrgb));
        assert!(blit_decodes(F::Rgba8Unorm, F::Rgba8UnormSrgb));
        for f in [
            F::Bgra8Unorm,
            F::Rgba8Unorm,
            F::Bgra8UnormSrgb,
            F::Rgba8UnormSrgb,
        ] {
            assert!(!blit_decodes(f, f), "{f:?}");
        }
        assert!(!blit_decodes(F::Bgra8UnormSrgb, F::Bgra8Unorm));
    }

    /// `with_source` supports equal pairs and plain -> its sRGB twin only;
    /// the blit path additionally needs float-sampleable, renderable,
    /// uncompressed formats.
    #[test]
    fn copy_pairs_exclude_srgb_into_plain() {
        use wgpu::TextureFormat as F;
        const E: wgpu::Features = wgpu::Features::empty();
        for path in [CopyPath::CopyDst, CopyPath::Blit] {
            assert!(copy_pair_supported(
                F::Bgra8Unorm,
                F::Bgra8UnormSrgb,
                path,
                E
            ));
            assert!(copy_pair_supported(
                F::Rgba8Unorm,
                F::Rgba8UnormSrgb,
                path,
                E
            ));
            assert!(copy_pair_supported(F::Bgra8Unorm, F::Bgra8Unorm, path, E));
            assert!(copy_pair_supported(F::Rgba8Unorm, F::Rgba8Unorm, path, E));
            assert!(copy_pair_supported(
                F::Bgra8UnormSrgb,
                F::Bgra8UnormSrgb,
                path,
                E
            ));
            assert!(!copy_pair_supported(
                F::Bgra8UnormSrgb,
                F::Bgra8Unorm,
                path,
                E
            ));
            assert!(!copy_pair_supported(
                F::Rgba8UnormSrgb,
                F::Rgba8Unorm,
                path,
                E
            ));
            assert!(!copy_pair_supported(
                F::Rgba8Unorm,
                F::Bgra8UnormSrgb,
                path,
                E
            ));
        }
        // Raw copies of formats the blit pipeline cannot sample or render.
        assert!(copy_pair_supported(
            F::Bc1RgbaUnorm,
            F::Bc1RgbaUnormSrgb,
            CopyPath::CopyDst,
            E
        ));
        assert!(copy_pair_supported(
            F::Rgba8Uint,
            F::Rgba8Uint,
            CopyPath::CopyDst,
            E
        ));
        assert!(!copy_pair_supported(
            F::Bc1RgbaUnorm,
            F::Bc1RgbaUnormSrgb,
            CopyPath::Blit,
            E
        ));
        assert!(!copy_pair_supported(
            F::Rgba8Uint,
            F::Rgba8Uint,
            CopyPath::Blit,
            E
        ));
    }

    /// The blit check follows the device's features: `R32Float` is
    /// filterable only with `FLOAT32_FILTERABLE`, `Rg11b10Ufloat` is
    /// renderable only with `RG11B10UFLOAT_RENDERABLE`.
    #[test]
    fn blit_check_follows_device_features() {
        use wgpu::TextureFormat as F;
        let blit = CopyPath::Blit;
        let none = wgpu::Features::empty();
        let f32f = wgpu::Features::FLOAT32_FILTERABLE;
        let rg11 = wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        assert!(!copy_pair_supported(F::R32Float, F::R32Float, blit, none));
        assert!(copy_pair_supported(F::R32Float, F::R32Float, blit, f32f));
        assert!(copy_pair_supported(
            F::Rg11b10Ufloat,
            F::Rg11b10Ufloat,
            blit,
            rg11
        ));
        assert!(!copy_pair_supported(
            F::Rg11b10Ufloat,
            F::Rg11b10Ufloat,
            blit,
            none
        ));
    }

    /// The blit shader (both entry points) parses and validates (naga, as
    /// wgpu does at pipeline creation; GPU-free).
    #[test]
    fn blit_shader_validates() {
        use wgpu::naga;
        let module = naga::front::wgsl::parse_str(BLIT_SHADER).expect("blit shader parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("blit shader validates");
        for entry in ["vs", "fs", "fs_decode"] {
            assert!(
                module.entry_points.iter().any(|e| e.name == entry),
                "missing entry point {entry}"
            );
        }
    }

    /// The decode in `fs_decode` is the sRGB transfer function's inverse:
    /// encoding its result back (as an `*Srgb` target does) returns every
    /// 8-bit input unchanged.
    #[test]
    fn decode_then_encode_round_trips_every_byte() {
        let decode = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let encode = |l: f32| {
            if l <= 0.003_130_8 {
                l * 12.92
            } else {
                1.055 * l.powf(1.0 / 2.4) - 0.055
            }
        };
        for b in 0u8..=255 {
            let back = (encode(decode(f32::from(b) / 255.0)) * 255.0).round();
            assert_eq!(back, f32::from(b), "byte {b}");
        }
    }
}
