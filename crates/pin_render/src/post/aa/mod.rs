//! Anti-aliasing capabilities and the post-process AA pass (KP-234).
//!
//! [`AaCapabilities`] says which [`AaMode`]s a device can run and why not;
//! [`AaCapabilities::resolve`] turns a requested mode into the mode that is
//! applied ([`AaResolution`]): an unsupported MSAA count falls back to the
//! next lower supported count (8× → 4× → 2×), else to `Off`, always with a
//! human-readable reason. The GPU-free parts
//! ([`from_sample_counts`](AaCapabilities::from_sample_counts),
//! [`check`](AaCapabilities::check), [`resolve`](AaCapabilities::resolve))
//! need no device.

use super::AaMode;
use crate::gpu::GpuContext;
use crate::pbr::{DEPTH_FORMAT, HDR_FORMAT};
use std::borrow::Cow;

#[cfg(not(feature = "webgl"))]
mod pass;
#[cfg(not(feature = "webgl"))]
pub(super) use pass::{AaTarget, PostAaPass};

/// The post-process AA shader module (`post_aa` in
/// [`shader_sources`](super::shader_sources)).
#[cfg(not(feature = "webgl"))]
pub(super) const POST_AA_SOURCE: &str = concat!(
    include_str!("../shaders/dither.wgsl"),
    include_str!("post_aa.wgsl")
);

/// Whether this build contains the post-process AA pass (desktop and the
/// WebGPU browser build do; the WebGL2 browser build leaves it out to stay
/// within its download size budget).
pub(crate) const POST_AA_IN_BUILD: bool = cfg!(not(feature = "webgl"));

/// The capabilities of every device in the WebGL2 browser build: MSAA 4×
/// (which WebGL2 guarantees) and no post-process pass. That build does not
/// query the adapter (download size budget).
#[cfg(feature = "webgl")]
pub(crate) static WEBGL_CAPABILITIES: AaCapabilities = AaCapabilities {
    mask: 0b101,
    adapter: Cow::Borrowed("the WebGL2 build"),
    post_aa: false,
};

/// Reason for [`AaMode::PostAa`] in a build without the pass.
const POST_AA_MISSING: &str = "post-process AA is not in this web build (size budget)";

/// The MSAA sample counts [`AaMode`] uses (1 = no multisampling).
const COUNTS: [u32; 4] = [1, 2, 4, 8];

/// Bit of `count` in [`AaCapabilities`]'s mask (`None` for a count no
/// [`AaMode`] uses).
fn count_bit(count: u32) -> Option<u8> {
    COUNTS
        .iter()
        .position(|&c| c == count)
        .map(|i| 1u8 << i as u8)
}

/// What anti-aliasing a device supports, and why a mode is not (see
/// [`check`](Self::check) and [`resolve`](Self::resolve)).
///
/// An MSAA count is supported only when both the PBR pass's HDR colour format
/// ([`HDR_FORMAT`]) and its depth format ([`DEPTH_FORMAT`]) allow it on the
/// device; one sample (no multisampling) is always supported. Anisotropic
/// filtering is not part of this: wgpu accepts every level on every adapter
/// (an adapter without anisotropic filtering samples as with level 1), so it
/// never needs a disabled state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AaCapabilities {
    /// Bit `i` set: `COUNTS[i]` is supported (bit 0 always set).
    mask: u8,
    /// The adapter's name, for reasons.
    adapter: Cow<'static, str>,
    /// Whether the post-process pass is in this build.
    post_aa: bool,
}

impl AaCapabilities {
    /// The capabilities of `ctx`'s device (see [`AaCapabilities`]). The
    /// format features are the adapter's own when the device enabled
    /// `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` (or the adapter is below
    /// WebGPU format support, where wgpu uses them anyway), otherwise the
    /// WebGPU guaranteed ones (1 and 4 samples), exactly as wgpu validates
    /// the PBR targets and pipelines.
    pub fn query(ctx: &GpuContext) -> AaCapabilities {
        Self::for_device(ctx.adapter(), ctx.device(), &ctx.adapter_info().name)
    }

    /// [`query`](Self::query) on an adapter (named `name` in reasons) and a
    /// device created from it.
    pub(crate) fn for_device(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        name: &str,
    ) -> AaCapabilities {
        // WebGL2 (GLES) adapters are below WebGPU format support, so wgpu
        // always validates against the adapter's own format features there;
        // the WebGL2 build skips the guaranteed-features table (size budget).
        #[cfg(feature = "webgl")]
        let flags = |format: wgpu::TextureFormat| {
            let _ = device;
            adapter.get_texture_format_features(format).flags
        };
        #[cfg(not(feature = "webgl"))]
        let flags = {
            let device_features = device.features();
            let adapter_specific = device_features
                .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
                || !adapter
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT);
            move |format: wgpu::TextureFormat| {
                if adapter_specific {
                    adapter.get_texture_format_features(format).flags
                } else {
                    format.guaranteed_format_features(device_features).flags
                }
            }
        };
        let (colour, depth) = (flags(HDR_FORMAT), flags(DEPTH_FORMAT));
        let mut mask = 0;
        for (i, c) in COUNTS.into_iter().enumerate() {
            if colour.sample_count_supported(c) && depth.sample_count_supported(c) {
                mask |= 1 << i;
            }
        }
        AaCapabilities {
            mask: mask | 1,
            adapter: Cow::Owned(name.into()),
            post_aa: POST_AA_IN_BUILD,
        }
    }

    /// Capabilities for a device that supports the MSAA sample counts in
    /// `counts` (GPU-free; for tests and tools). 1 is always included;
    /// counts no [`AaMode`] uses (anything but 1, 2, 4, 8) are ignored. The
    /// adapter is named "this adapter" in reasons. The post-process mode is
    /// supported when this build contains the pass.
    pub fn from_sample_counts(counts: &[u32]) -> AaCapabilities {
        Self::with_adapter(counts, Cow::Borrowed("this adapter"))
    }

    fn with_adapter(counts: &[u32], adapter: Cow<'static, str>) -> AaCapabilities {
        let mask = counts
            .iter()
            .filter_map(|&c| count_bit(c))
            .fold(1, |m, b| m | b);
        AaCapabilities {
            mask,
            adapter,
            post_aa: POST_AA_IN_BUILD,
        }
    }

    /// The supported MSAA sample counts among 1, 2, 4, 8, ascending (always
    /// starts with 1).
    pub fn supported_sample_counts(&self) -> Vec<u32> {
        COUNTS
            .into_iter()
            .filter(|&c| count_bit(c).is_some_and(|b| self.mask & b != 0))
            .collect()
    }

    /// Whether `samples` is a supported MSAA sample count.
    pub fn supports_samples(&self, samples: u32) -> bool {
        count_bit(samples).is_some_and(|b| self.mask & b != 0)
    }

    /// `Ok` when `mode` can run here; otherwise the human-readable reason,
    /// e.g. "MSAA 8x is not supported by `adapter`: supported counts are 1,
    /// 2, 4". `Off` is always supported; `PostAa` unless the build omits the
    /// pass.
    pub fn check(&self, mode: AaMode) -> Result<(), String> {
        match mode {
            AaMode::Off => Ok(()),
            AaMode::PostAa if self.post_aa => Ok(()),
            AaMode::PostAa => Err(POST_AA_MISSING.into()),
            msaa if self.supports_samples(msaa.samples()) => Ok(()),
            msaa => {
                // Supported counts by mask bits 1..=3 (2×, 4×, 8×).
                const LISTS: [&str; 8] = [
                    "1",
                    "1, 2",
                    "1, 4",
                    "1, 2, 4",
                    "1, 8",
                    "1, 2, 8",
                    "1, 4, 8",
                    "1, 2, 4, 8",
                ];
                Err(format!(
                    "{} is not supported by {}: supported counts are {}",
                    msaa.label(),
                    self.adapter,
                    LISTS[usize::from(self.mask >> 1 & 7)]
                ))
            }
        }
    }

    /// The mode to apply for `requested`: `requested` itself (no reason)
    /// when [`check`](Self::check) passes; otherwise, for an MSAA mode, the
    /// next lower supported MSAA mode (8× → 4× → 2×), else `Off`, and for
    /// `PostAa` (only in a build without the pass) `Off`; the reason then
    /// names the requested and the effective mode.
    pub fn resolve(&self, requested: AaMode) -> AaResolution {
        let Err(why) = self.check(requested) else {
            return AaResolution {
                requested,
                mode: requested,
                reason: None,
            };
        };
        let mode = COUNTS
            .into_iter()
            .rev()
            .filter(|&c| c > 1 && c < requested.samples() && self.supports_samples(c))
            .find_map(AaMode::from_samples)
            .unwrap_or(AaMode::Off);
        AaResolution {
            requested,
            mode,
            reason: Some(format!(
                "{} is unavailable ({why}); using {} instead",
                requested.label(),
                mode.label()
            )),
        }
    }
}

/// The outcome of [`AaCapabilities::resolve`]: the requested mode, the mode
/// actually applied and, when they differ, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AaResolution {
    /// The mode that was asked for.
    pub requested: AaMode,
    /// The mode that is applied (equal to `requested` when supported).
    pub mode: AaMode,
    /// `None` when `mode == requested`; otherwise a human-readable reason
    /// naming both modes (for a disabled menu entry or a log line).
    pub reason: Option<String>,
}

impl AaResolution {
    /// A resolution where `mode` is applied as requested.
    pub fn exact(mode: AaMode) -> AaResolution {
        AaResolution {
            requested: mode,
            mode,
            reason: None,
        }
    }

    /// Whether the requested mode is applied unchanged.
    pub fn is_exact(&self) -> bool {
        self.mode == self.requested
    }
}

#[cfg(test)]
mod tests;
