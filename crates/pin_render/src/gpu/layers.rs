/// How display layers (DMD, LCD, backglass: [`crate::displays`]) are
/// composited onto a target texture of a given format (issue #10).
///
/// The displays blend in display-encoded (sRGB-valued) space, as 2D art
/// tools do. On a non-sRGB target that is what fixed-function blending does
/// already. On an `*Srgb` target the blend unit decodes the destination to
/// linear, blends and re-encodes, so a half-transparent layer would blend in
/// linear space; the layers are therefore drawn through the target's
/// non-sRGB twin format (`Rgba8UnormSrgb` → `Rgba8Unorm`, `Bgra8UnormSrgb`
/// → `Bgra8Unorm`), which stores the same bytes without conversion.
///
/// Build the display renderers for [`layer_format`](Self::layer_format) and
/// draw them through a [`LayerCompositor`] built from this target.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LayerTarget {
    /// Layers are drawn through the target's own view and the renderers are
    /// built for this format. Every non-sRGB target; also an `*Srgb` target
    /// that allows neither a twin view nor copies (then the display shaders
    /// decode their output and blending happens in linear space: the
    /// degraded last resort).
    Direct(wgpu::TextureFormat),
    /// An `*Srgb` target whose texture lists its non-sRGB twin in
    /// `view_formats` (surfaces need
    /// [`wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS`]): layers are drawn
    /// through a twin-format view of the same texture. No extra pass.
    TwinView {
        /// The target (surface) format.
        target: wgpu::TextureFormat,
        /// Its non-sRGB twin, the layer format.
        twin: wgpu::TextureFormat,
    },
    /// An `*Srgb` target without twin views but with `COPY_SRC | COPY_DST`:
    /// the target is copied into a twin-format scratch texture (a raw byte
    /// copy: the formats differ only in sRGB-ness), the layers are drawn
    /// there and the result is copied back.
    Intermediate {
        /// The target (surface) format.
        target: wgpu::TextureFormat,
        /// Its non-sRGB twin, the layer and scratch format.
        twin: wgpu::TextureFormat,
    },
}

impl LayerTarget {
    /// The layer target for a target texture of `format` on a device with
    /// `downlevel` flags whose target texture allows `usages`.
    ///
    /// A non-sRGB format gives [`Direct`](Self::Direct). An `*Srgb` format
    /// gives [`TwinView`](Self::TwinView) when `downlevel` has
    /// [`SURFACE_VIEW_FORMATS`](wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS)
    /// (DX12, Metal, Vulkan with `VK_KHR_swapchain_mutable_format`), else
    /// [`Intermediate`](Self::Intermediate) when `usages` has `COPY_SRC` and
    /// `COPY_DST`, else `Direct` (degraded: linear-space blending).
    pub fn for_target(
        format: wgpu::TextureFormat,
        downlevel: wgpu::DownlevelFlags,
        usages: wgpu::TextureUsages,
    ) -> LayerTarget {
        let twin = format.remove_srgb_suffix();
        if !format.has_srgb_suffix() || twin == format {
            return LayerTarget::Direct(format);
        }
        if downlevel.contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS) {
            LayerTarget::TwinView {
                target: format,
                twin,
            }
        } else if usages.contains(wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST) {
            LayerTarget::Intermediate {
                target: format,
                twin,
            }
        } else {
            LayerTarget::Direct(format)
        }
    }

    /// The format of the target texture.
    pub fn target_format(&self) -> wgpu::TextureFormat {
        match *self {
            LayerTarget::Direct(f) => f,
            LayerTarget::TwinView { target, .. } | LayerTarget::Intermediate { target, .. } => {
                target
            }
        }
    }

    /// The format to build the display renderers for (the twin, except for
    /// [`Direct`](Self::Direct)).
    pub fn layer_format(&self) -> wgpu::TextureFormat {
        match *self {
            LayerTarget::Direct(f) => f,
            LayerTarget::TwinView { twin, .. } | LayerTarget::Intermediate { twin, .. } => twin,
        }
    }

    /// The `view_formats` the target texture (or surface configuration)
    /// must list: the twin for [`TwinView`](Self::TwinView), else none.
    pub fn view_formats(&self) -> Vec<wgpu::TextureFormat> {
        match *self {
            LayerTarget::TwinView { twin, .. } => vec![twin],
            LayerTarget::Direct(_) | LayerTarget::Intermediate { .. } => Vec::new(),
        }
    }

    /// Usages the target texture needs on top of `RENDER_ATTACHMENT`:
    /// `COPY_SRC | COPY_DST` for [`Intermediate`](Self::Intermediate), else
    /// none.
    pub fn extra_usages(&self) -> wgpu::TextureUsages {
        match self {
            LayerTarget::Intermediate { .. } => {
                wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST
            }
            LayerTarget::Direct(_) | LayerTarget::TwinView { .. } => wgpu::TextureUsages::empty(),
        }
    }
}

/// Composites display layers onto frames of a [`LayerTarget`].
///
/// Per frame: [`begin`](Self::begin) gives the view to draw the layers
/// into (`None`: the caller's own view of the frame), the layers are
/// recorded, then [`end`](Self::end). On a [`LayerTarget::Direct`] target
/// both calls record and allocate nothing, so the non-sRGB path is
/// unchanged. The [`LayerTarget::Intermediate`] scratch texture is created
/// on first use and again only when the frame size changes.
#[derive(Debug)]
pub struct LayerCompositor {
    target: LayerTarget,
    scratch: Option<wgpu::Texture>,
}

impl LayerCompositor {
    /// A compositor for frames of `target`.
    pub fn new(target: LayerTarget) -> LayerCompositor {
        LayerCompositor {
            target,
            scratch: None,
        }
    }

    /// The layer target.
    pub fn target(&self) -> LayerTarget {
        self.target
    }

    /// Prepares `frame` (a texture of the target format, created with the
    /// target's [`view_formats`](LayerTarget::view_formats) and
    /// [`extra_usages`](LayerTarget::extra_usages)) for the layers and
    /// returns the view to draw them into, of format
    /// [`layer_format`](LayerTarget::layer_format); `None` means "draw
    /// through your own view of `frame`" ([`LayerTarget::Direct`], or a
    /// frame whose format is not this target's). Content already recorded
    /// into `frame` is kept under the layers.
    pub fn begin(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::Texture,
    ) -> Option<wgpu::TextureView> {
        if frame.format() != self.target.target_format() {
            return None;
        }
        match self.target {
            LayerTarget::Direct(_) => None,
            LayerTarget::TwinView { twin, .. } => {
                Some(frame.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("display layers (twin view)"),
                    format: Some(twin),
                    ..Default::default()
                }))
            }
            LayerTarget::Intermediate { twin, .. } => {
                let size = frame.size();
                let stale = self.scratch.as_ref().is_none_or(|t| t.size() != size);
                if stale {
                    self.scratch = Some(device.create_texture(&wgpu::TextureDescriptor {
                        texture_binding_view_dimension: None,
                        label: Some("display layers (scratch)"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: twin,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    }));
                }
                let scratch = self.scratch.as_ref()?;
                encoder.copy_texture_to_texture(
                    frame.as_image_copy(),
                    scratch.as_image_copy(),
                    size,
                );
                Some(scratch.create_view(&wgpu::TextureViewDescriptor::default()))
            }
        }
    }

    /// Finishes the layers of `frame` (the texture given to
    /// [`begin`](Self::begin)): copies the scratch texture back for
    /// [`LayerTarget::Intermediate`]; nothing otherwise.
    pub fn end(&self, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Texture) {
        if frame.format() != self.target.target_format() {
            return;
        }
        if let (LayerTarget::Intermediate { .. }, Some(scratch)) = (self.target, &self.scratch)
            && scratch.size() == frame.size()
        {
            encoder.copy_texture_to_texture(
                scratch.as_image_copy(),
                frame.as_image_copy(),
                frame.size(),
            );
        }
    }
}
