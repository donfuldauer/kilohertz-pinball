//! KP-179 (D32): resolve a modified bundle font and drive a real DMD scene
//! through the same on-init display queue and renderer as a loaded game.
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    DISPLAY_RING_CAPACITY, DisplayCommand, TableRenderOptions, TableRenderer, TableSim,
    TableVisuals, load_checked, validate_table,
};
use pin_assetgen::art::font_sheet;
use pin_assetgen::fonts::FONT_5X7;
use pin_input::haptics::haptics_ring;
use pin_render::displays::{DisplayContent, DisplayFonts, DisplayRoute, ScoreDisplayModel};
use pin_render::gpu::{context_for_tests, wgpu};
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use std::fs;

#[test]
fn kp179_bundle_fonts_and_on_init_values_reach_the_dmd() {
    support::on_big_stack(|| {
        let dir = support::scratch("kp179");
        support::build_greybox_bundle(&dir);
        let font = dir.join("fonts/dmd_5x7.png");
        let rules = dir.join("rules.lua");
        let src = fs::read_to_string(&rules).unwrap();
        let source = src.replacen(
            "pinball.show_scene(scene.attract)",
            "pinball.persist_set(k_games, 1111)\n  pinball.show_scene(scene.attract)",
            1,
        );
        fs::write(&rules, source).unwrap();
        fs::write(
            dir.join("display/scene_attract.toml"),
            r##"
schema_version = 1
duration_ms = 4000
repeat = true
background = "#000000"
[[layers]]
kind = "text"
text = "{persist:games_played}"
x = 0.5
y = 0.5
size = 0.22
color = "#ffffff"
"##,
        )
        .unwrap();

        fs::write(&font, b"broken").unwrap();
        let broken = TableVisuals::of(&validate_table(&dir).unwrap());
        assert_eq!(
            broken
                .warnings
                .iter()
                .filter(|s| s.contains("display font font_dmd_5x7"))
                .count(),
            1
        );
        assert_eq!(
            broken.displays.unwrap().fonts.font_5x7(),
            DisplayFonts::default().font_5x7()
        );

        // The digit 1 is a solid block in this kit, unlike the built-in.
        let mut sheet = font_sheet(FONT_5X7);
        let i = u32::from('1') - 32;
        for y in 0..7 {
            for x in 0..5 {
                let row = 1 + (i / 16) * 8 + y;
                let col = 1 + (i % 16) * 6 + x;
                sheet.data[(row * sheet.width + col) as usize] = 255;
            }
        }
        fs::write(font, sheet.to_png().unwrap()).unwrap();
        let checked = validate_table(&dir).unwrap();
        let visuals = TableVisuals::of(&checked);
        let d = visuals.displays.as_ref().unwrap();
        assert_ne!(d.fonts.font_5x7(), DisplayFonts::default().font_5x7());
        assert_eq!(d.persist_names[0], "games_played");
        let sim = load_checked(&checked, SimConfig::default()).unwrap();
        let mut default = ScoreDisplayModel::new(d.score, d.scenes.clone());
        default.set_persist_names(&d.persist_names);
        default.apply_commands(sim.last_commands(), 0);
        let (send, mut recv) = haptics_ring(DISPLAY_RING_CAPACITY);
        let table = TableSim::new(sim, None).with_displays(send);
        let ctx = context_for_tests("kp179").expect("GPU");
        let mut renderer = TableRenderer::new(
            &ctx,
            wgpu::TextureFormat::Rgba8Unorm,
            (256, 64),
            &visuals,
            TableRenderOptions::default(),
        )
        .unwrap();
        let mut commands = Vec::new();
        recv.drain(|cmd| {
            commands.push(cmd);
            renderer.apply_display_command(cmd, 0);
        });
        let value = commands
            .iter()
            .position(|cmd| matches!(cmd, DisplayCommand::Persist { value: 1111, .. }))
            .unwrap();
        let scene = commands
            .iter()
            .position(|cmd| matches!(cmd, DisplayCommand::SceneAt { tick: 0, .. }))
            .unwrap();
        assert!(value < scene);
        let model = renderer.score_model().unwrap();
        assert_eq!(model.persist().get("games_played"), Some(1111));
        assert_eq!(model.fonts(), &d.fonts);
        let lit = |m: &ScoreDisplayModel| {
            let DisplayContent::Dmd(frame) = m.compose(0) else {
                panic!("expected DMD")
            };
            frame.dots.iter().filter(|p| p[0] > 0).count()
        };
        assert!(
            lit(model) > lit(&default),
            "solid digits should light more dots"
        );
        let route = DisplayRoute {
            role: SurfaceRole::Score,
            window: 0,
            viewport: Rect::new(0, 0, 256, 64),
            dedicated: true,
        };
        let image = renderer
            .render_to_image(&ctx, &[route], table.sim().snapshot())
            .unwrap();
        assert!(
            image.pixel(127, 32)[0] > image.pixel(0, 0)[0]
                || (90..166).any(|x| image.pixel(x, 32)[0] > 100)
        );
    });
}
