//! KP-223 (#520) requirement 8: the PAUSED banner and the countdown in the
//! menu overlay, analytic geometry first (R12 (a)): the tessellated frame
//! of a paused game covers exactly the banner rectangle, a countdown makes
//! it taller, nothing is drawn for a running game with a closed menu, and
//! an open menu is drawn on top of the banner.
//!
//! GPU-free (the egui layout and tessellation only); the pixels of the real
//! windowed app are checked by `scripts/windowed/kp223_pause.sh`.

use pin_app::orchestrator::pause::{PauseReason, PauseState};
use pin_app::ui::overlay::{
    PAUSE_BANNER_COUNTDOWN_HEIGHT, PAUSE_BANNER_FILL, PAUSE_BANNER_HEIGHT, PauseBanner,
    pause_banner_rect_px,
};
use pin_app::ui::{AppConfig, MenuFrames, MenuInput, MenuState};
use pin_render::ui::egui;
use std::sync::Arc;

/// The bounding box of every vertex of the frame's meshes, in pixels.
fn bbox(prims: &[egui::ClippedPrimitive], ppp: f32) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in prims {
        if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
            for v in &m.vertices {
                b[0] = b[0].min(v.pos.x * ppp);
                b[1] = b[1].min(v.pos.y * ppp);
                b[2] = b[2].max(v.pos.x * ppp);
                b[3] = b[3].max(v.pos.y * ppp);
            }
        }
    }
    b
}

fn close(b: [f32; 4], r: [u32; 4]) -> bool {
    // egui feathers edges by up to one pixel outwards.
    b.iter()
        .zip(r)
        .all(|(v, want)| (v - want as f32).abs() <= 1.5)
}

/// Whether a mesh of `p` has a vertex of the banner fill colour.
fn has_fill(p: &egui::ClippedPrimitive) -> bool {
    match &p.primitive {
        egui::epaint::Primitive::Mesh(m) => m.vertices.iter().any(|v| v.color == PAUSE_BANNER_FILL),
        egui::epaint::Primitive::Callback(_) => false,
    }
}

#[test]
fn banner_geometry() {
    // 1280x720 at 1 ppp: 480x110 centred (the windowed script's region).
    assert_eq!(
        pause_banner_rect_px([1280, 720], 1.0, false),
        [400, 305, 880, 415]
    );
    assert_eq!(
        pause_banner_rect_px([1280, 720], 1.0, true),
        [400, 265, 880, 455]
    );
    // Narrow targets take 60 % of the width; 2 ppp doubles the size.
    assert_eq!(
        pause_banner_rect_px([500, 400], 1.0, false),
        [100, 145, 400, 255]
    );
    assert_eq!(
        pause_banner_rect_px([2560, 1440], 2.0, false),
        [800, 610, 1760, 830]
    );
    // Never taller than the target; a bad ppp counts as 1; the pixel
    // rectangle rounds outwards (200 x 0.6 is just above 120 in f32).
    assert_eq!(
        pause_banner_rect_px([200, 50], f32::NAN, true),
        [39, 0, 160, 50]
    );
    const { assert!(PAUSE_BANNER_COUNTDOWN_HEIGHT > PAUSE_BANNER_HEIGHT) };
}

#[test]
fn running_game_with_a_closed_menu_draws_nothing() {
    let mut f = MenuFrames::new();
    f.set_state(MenuState::new(AppConfig::default()));
    assert!(f.frame([1280, 720]).is_none());
    let pause = Arc::new(PauseState::new());
    f.set_pause(Some(Arc::clone(&pause)));
    assert_eq!(f.pause_banner(), None);
    assert!(!f.shows_anything());
    assert!(f.frame([1280, 720]).is_none());
    pause.set_reason(PauseReason::Focus, true);
    assert!(f.frame([0, 720]).is_none(), "empty target");
    assert_eq!(f.frames(), 0);
}

/// The paused banner covers exactly its rectangle (no other geometry), and
/// with a countdown the taller one; also without any menu state.
#[test]
fn paused_frame_is_the_banner() {
    let pause = Arc::new(PauseState::new());
    let mut f = MenuFrames::new();
    f.set_pause(Some(Arc::clone(&pause)));
    pause.set_reason(PauseReason::Manual, true);
    assert_eq!(f.pause_banner(), Some(PauseBanner::Paused));
    assert!(f.shows_anything() && !f.is_open());
    let size = [1280u32, 720];
    // Two frames: the first one also uploads the font atlas.
    for _ in 0..2 {
        let frame = f.frame(size).expect("a paused game draws the banner");
        assert!(!frame.is_empty());
        let b = bbox(&frame.primitives, frame.pixels_per_point);
        assert!(close(b, pause_banner_rect_px(size, 1.0, false)), "{b:?}");
        assert!(frame.primitives.iter().any(has_fill));
    }
    // The countdown: a taller banner with its line.
    pause.set_resume_countdown_s(2);
    pause.set_reason(PauseReason::Manual, false);
    pause.advance_countdown(0);
    assert_eq!(f.pause_banner(), Some(PauseBanner::Countdown(2)));
    assert_eq!(
        PauseBanner::Countdown(2).countdown_text().as_deref(),
        Some("Resuming in 2")
    );
    assert_eq!(PauseBanner::Paused.countdown_text(), None);
    let frame = f.frame(size).unwrap();
    let b = bbox(&frame.primitives, frame.pixels_per_point);
    assert!(close(b, pause_banner_rect_px(size, 1.0, true)), "{b:?}");
    // The countdown ends: nothing to draw.
    pause.advance_countdown(3_000_000_000);
    assert!(f.frame(size).is_none());
    assert_eq!(f.frames(), 3);
}

/// The menu's `ui_scale` scales the banner too; an open menu is drawn over
/// it (the banner's fill comes first in paint order, the menu panel, which
/// reaches outside the banner, after it).
#[test]
fn open_menu_is_drawn_over_the_banner() {
    let pause = Arc::new(PauseState::new());
    pause.set_reason(PauseReason::Menu, true);
    let cfg = AppConfig {
        ui_scale: 2.0,
        ..AppConfig::default()
    };
    let mut closed = MenuFrames::new();
    closed.set_state(MenuState::new(cfg.clone()));
    closed.set_pause(Some(Arc::clone(&pause)));
    let size = [1920u32, 1080];
    let frame = closed.frame(size).unwrap();
    assert_eq!(frame.pixels_per_point, 2.0);
    let b = bbox(&frame.primitives, 2.0);
    assert!(close(b, pause_banner_rect_px(size, 2.0, false)), "{b:?}");

    let mut open = MenuState::new(cfg);
    open.apply(MenuInput::Toggle);
    let mut f = MenuFrames::new();
    f.set_state(open);
    f.set_pause(Some(Arc::clone(&pause)));
    let frame = f.frame(size).unwrap();
    let banner = pause_banner_rect_px(size, 2.0, false);
    // Paint order: every primitive in order, and inside a mesh its
    // triangles in index order.
    let mut order = Vec::new();
    for p in &frame.primitives {
        if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
            for &i in &m.indices {
                order.push(m.vertices[i as usize]);
            }
        }
    }
    let first_fill = order
        .iter()
        .position(|v| v.color == PAUSE_BANNER_FILL)
        .expect("banner drawn");
    let first_menu = order
        .iter()
        .position(|v| {
            let x = v.pos.x * 2.0;
            x < banner[0] as f32 - 2.0 || x > banner[2] as f32 + 2.0
        })
        .expect("menu drawn");
    assert!(first_fill < first_menu, "{first_fill} {first_menu}");
    // Detaching the pause state leaves only the menu.
    f.set_pause(None);
    assert_eq!(f.pause_banner(), None);
    assert!(f.frame(size).is_some());
}
