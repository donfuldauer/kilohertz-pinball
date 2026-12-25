//! The two measured tables: bundle, manifests and plan geometry.
use pin_app::orchestrator::{ValidatedTable, load_checked, validate_table};
use pin_core::schema::layout::{Deck, LayoutManifest};
use pin_core::schema::table::{
    FlipperDef, FlipperShapeDef, MechDef, MechKind, SplineKind, TableManifest,
};
use pin_sim::load::DEFAULT_WALL_HEIGHT_MM;
use pin_sim::{SimConfig, Simulation};
use std::path::Path;

use super::{apex_support, sky_deck_support};

/// Radius of all three measured profiles, mm.
pub const R_MM: f32 = 13.5;

pub struct Table {
    pub id: &'static str,
    pub checked: ValidatedTable,
    pub manifest: TableManifest,
    pub layout: LayoutManifest,
    /// Underside of the playfield glass, mm.
    pub glass_mm: f32,
    /// The profile the table plays besides `standard_steel`.
    pub second_profile: &'static str,
}

impl Table {
    pub fn all() -> [Table; 2] {
        [
            Table::open(
                "apex_circuit",
                apex_support::apex_bundle(),
                "ceramic_powerball",
            ),
            Table::open(
                "sky_deck",
                sky_deck_support::sky_deck_bundle(),
                "uv_globall",
            ),
        ]
    }

    fn open(id: &'static str, bundle: &Path, second_profile: &'static str) -> Table {
        let read = |f: &str| std::fs::read_to_string(bundle.join(f)).unwrap();
        let glass: toml::Table = read("glass.toml").parse().unwrap();
        let table = Table {
            id,
            checked: validate_table(bundle).unwrap(),
            manifest: TableManifest::from_toml_str(&read("table.toml")).unwrap(),
            layout: LayoutManifest::from_toml_str(&read("layout.toml")).unwrap(),
            glass_mm: glass["height"].as_float().unwrap() as f32,
            second_profile,
        };
        assert!(
            table
                .manifest
                .balls
                .profiles
                .iter()
                .any(|p| p == second_profile)
        );
        table
    }

    pub fn load(&self, seed: u64) -> Simulation {
        let cfg = SimConfig {
            seed,
            ..Default::default()
        };
        load_checked(&self.checked, cfg).unwrap()
    }

    /// The guide whose wall a ball centre passed through on its way from `a`
    /// to `b` (m). Walls stand on the polyline of the control points, which
    /// the curve leaves by far less than a ball radius.
    pub fn guide_crossed(&self, a: [f32; 3], b: [f32; 3], layer: u8) -> Option<&str> {
        let [a, b] = [a, b].map(|p| p.map(|x| x * 1e3));
        let z = (a[2] + b[2]) / 2.;
        self.manifest
            .splines
            .iter()
            .filter(|s| s.kind == SplineKind::Guide && s.layer == layer)
            .find(|s| {
                s.points.windows(2).any(|w| {
                    let low = w[0][2].min(w[1][2]);
                    let high = w[0][2].max(w[1][2]) + DEFAULT_WALL_HEIGHT_MM;
                    let plan = |p: [f32; 3]| [p[0], p[1]];
                    (low..=high).contains(&z)
                        && segments_cross(plan(a), plan(b), plan(w[0]), plan(w[1]))
                })
            })
            .map(|s| s.id.as_str())
    }

    /// Decks a ball rolls on: raised above the main floor and wide enough to
    /// carry a ball centre inside a 1 mm margin. A cover over a ramp (Apex
    /// `decks[1]` and `decks[2]`, 60 mm up) is not one of them.
    pub fn floors(&self) -> impl Iterator<Item = &Deck> {
        self.layout
            .decks
            .iter()
            .filter(|d| d.z > 10. && d.slope_y == 0. && !(self.id == "apex_circuit" && d.z == 60.))
    }
}

/// Whether the plan segments `a b` and `c d` cross.
pub fn segments_cross(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let side = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        let [p, q, r] = [p, q, r].map(|v| v.map(f64::from));
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    side(a, b, c) * side(a, b, d) < 0. && side(c, d, a) * side(c, d, b) < 0.
}

/// Even-odd test in plan, mm.
pub fn inside(outline: &[[f32; 2]], [x, y]: [f32; 2]) -> bool {
    let mut odd = false;
    let mut j = outline.len() - 1;
    for i in 0..outline.len() {
        let ([xi, yi], [xj, yj]) = (outline[i], outline[j]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            odd = !odd;
        }
        j = i;
    }
    odd
}

/// Pivot to tip of the bat's outer surface, mm.
pub fn bat_reach_mm(f: &FlipperDef) -> f32 {
    match f.shape {
        FlipperShapeDef::StraightCapsule {
            length,
            base_radius,
            tip_radius,
        } => (length + tip_radius).max(base_radius),
        FlipperShapeDef::CurvedBanana {
            length,
            tube_radius,
            ..
        } => length + tube_radius,
    }
}

/// Plan radius around a mech's position that holds its moving parts at any
/// point of their travel, mm. Generous: a ball outside it cannot touch the
/// mech, and a ball inside it is left out of the passive-energy metric.
pub fn mech_reach_mm(m: &MechDef) -> f32 {
    let half = m.length.unwrap_or(match m.kind {
        MechKind::Sling => 100.,
        _ => 40.,
    }) / 2.;
    match m.kind {
        MechKind::Bumper => m.radius.unwrap_or(30.) + m.kick_reach.unwrap_or(8.) + 2.,
        MechKind::Sling | MechKind::Kickback | MechKind::Plunger => {
            half.hypot(m.stroke.unwrap_or(50.) + m.thickness.unwrap_or(12.))
        }
        MechKind::Vuk => m.radius.unwrap_or(12.) + 25.,
        MechKind::NewtonBall => m.length.unwrap_or(50.) + R_MM,
        MechKind::Spinner => half.hypot(m.radius.unwrap_or(28.)),
        _ => half + 15.,
    }
}

pub fn self_check() {
    let square = [[0., 0.], [10., 0.], [10., 10.], [0., 10.]];
    assert!(inside(&square, [5., 5.]) && !inside(&square, [15., 5.]));
    let wall = ([0., 0.], [0., 10.]);
    assert!(segments_cross([-1., 5.], [1., 5.], wall.0, wall.1));
    assert!(!segments_cross([-1., 11.], [1., 11.], wall.0, wall.1));
    assert!(!segments_cross([-2., 5.], [-1., 5.], wall.0, wall.1));
}
