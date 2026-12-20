# egui-wgpu 0.37.0 compatibility patch (#265)

Source is the published egui-wgpu 0.37.0 crate, upstream revision
`7c0b40402271e8d40cda69f87cf3c2617c2e4382` in
[emilk/egui](https://github.com/emilk/egui/tree/0.37.0/crates/egui-wgpu).
The MIT and Apache 2.0 license texts are from the release tag. The manifest
is Cargo's normalized version, with local license paths and the wgpu dependency
updated from 30.0 to 31.0. The root workspace disables default features so the
renderer selects the backend, including separate browser builds.

The published 0.37.0 and 0.38.0 bindings require wgpu 30. Their GPU objects
cannot be passed to the engine's wgpu 31 devices. Remove the local patch when
the workspace egui release supports wgpu 31.

Source adaptations are mechanical. Texture descriptors set
`texture_binding_view_dimension: None` for the default dimension and the renderer
uses `TextureFormat::has_srgb_suffix` for the renamed sRGB query.
