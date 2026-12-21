# KP-027 luma snapshots (b)

Regression snapshots of the #108 KP-027 spec image tests
(`spec_kp027_slots_gpu.rs`, `spec_kp027_balls_gpu.rs`): 4×4 box averages of
the Rec. 709 luma of the 8-bit frames, binary PGM (`P5`), one byte per pixel.

| file | test | frame |
|---|---|---|
| `table_<table>_all_slots_moved.pgm` | `identity_and_unpublished_slots_draw_at_rest` | Sky Deck, Apex Circuit, Feature Lab top-down (240×400) with every slot moved by its test slot |
| `ball_standard_steel_turned.pgm` | `ball_orientation_is_drawn` | a standard ball turned 90° about table `x`, top-down (200×200) |
| `held_<table>.pgm` | `held_ball_is_hidden` | the location of a ball held 0.5 s in a VUK / scoop (200×200) |
| `backglass_feature_lab_with_backbox.pgm` | `backbox_scene_is_composited_on_the_backglass` | Feature Lab's backglass route over the frame (320×320) |
| `preset_<table>_<medium\|high>.pgm` | `medium_preset_matches_the_reference`, `high_preset_matches_the_reference` (`preset_reference_gpu.rs`) | Sky Deck and Deep Current at the Medium and High presets with shadows on, a close view of a ball on a lit insert, a hopping ball and a bat mid-stroke (640×360, stored 4×4-reduced as 160×90) |

They are the second evidence, never the only one: each test runs its
analytic region checks on the same frames first and compares (or stores) no
snapshot while one of them fails.

Tolerance: mean absolute difference ≤ 3/255 on lavapipe (llvmpipe), where
the files were stored; ≤ 8/255 on other backends.

## Regenerating

Only after a deliberate change to what these frames show (and with the
analytic checks passing), on lavapipe:

```sh
xvfb-run -a env WGPU_BACKEND=vulkan PIN_REQUIRE_GPU=1 KP027_BLESS=1 \
  cargo test -p pin_app --features gpu-tests \
  --test spec_kp027_slots_gpu --test spec_kp027_balls_gpu \
  --test preset_reference_gpu
```

Blessing refuses to run on any other adapter. Look at the written frames
(`<target dir>/images/kp027_spec/`, or `$KP027_IMAGE_DIR`) before committing
the new files, and say in the PR why they changed.
