# KP-033 preset luma snapshots (D30 b)

Regression snapshots of `spec_kp033_view.rs`
(`req_view_001_req_cam_001_preset_luma_snapshots`, #114 KP-033): presets 1
(Standard), 3 (Full Machine) and 10 (Left Three-Quarter) of the grey box,
rendered at 960×540 with `TableRenderOptions::default()` and reduced to 96×54
luma (Rec. 709 weights on the 8-bit sRGB values, 10×10 box average, rounded).
Binary PGM (`P5`), one byte per pixel.

They are the second evidence of D30, never the only one: the test runs the
analytic preset checks on the same frames first and compares no snapshot
while one of them fails.

Tolerance: mean absolute difference ≤ 3/255 on lavapipe (llvmpipe), where the
files were stored; ≤ 8/255 on other backends (WARP, Metal).

## Regenerating

Only after a deliberate change to what the machine looks like (and with the
analytic checks passing), on lavapipe:

```sh
WGPU_BACKEND=vulkan PIN_REQUIRE_GPU=1 KP033_BLESS=1 \
  cargo test -p pin_app --features gpu-tests --test spec_kp033_view \
  -- req_view_001_req_cam_001_preset_luma_snapshots
```

Blessing refuses to run on any other adapter. Look at the written frames
(`<target dir>/images/kp033_spec/01_standard.png`, `03_full_machine.png`,
`10_left_three_quarter.png`, or `$KP033_IMAGE_DIR`) before committing the new
files, and say in the PR why they changed.
