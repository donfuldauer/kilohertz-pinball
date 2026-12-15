//! REQ-TBL-005. Observe real contacts through the production solver.
#[path = "mech_util.rs"]
mod util;
use glam::Vec3;
use pin_core::schema::motors::{Disc, IndexedTarget, MotorManifest};
use pin_core::{CoilId, SwitchId};
use util::*;

const DRIVE: CoilId = CoilId(0);
const STEP: CoilId = CoilId(1);
fn machine(rpm: f32) -> Table {
    let mut table = Table::new(&[], world(&[]), 0.);
    let spec = MotorManifest {
        schema_version: 1,
        discs: vec![Disc {
            id: "disc".into(),
            coil: "spin".into(),
            position: [0.; 3],
            radius: 45.,
            layer: 0,
            rpm,
            spin_up_ms: 100,
        }],
        indexed_targets: vec![IndexedTarget {
            id: "bank".into(),
            coil: "step".into(),
            position: [200., 0., 0.],
            layer: 0,
            width: 55.,
            height: 45.,
            angle_deg: -90.,
            step_ms: 300,
            switches: ["11", "12", "13", "14"].map(String::from),
        }],
    };
    table
        .mechs
        .install_motors(
            &spec,
            |name| Some(if name == "spin" { DRIVE } else { STEP }),
            |name| name.parse().ok().map(SwitchId),
        )
        .unwrap();
    table
}

fn ticks(table: &mut Table, n: usize) {
    for _ in 0..n {
        table.tick();
    }
}

#[test]
fn physical_contact_transfers_tangential_motion_only_on_the_plate() {
    let travel = |rpm, power, layer, altitude| {
        let mut table = machine(rpm);
        table.mechs.hold_coil(DRIVE, power);
        ticks(&mut table, 100);
        let h = table.ball(0.03, 0., Vec3::ZERO);
        let b = table.solver.ball_mut(h).unwrap();
        b.layer = layer;
        b.position.z += altitude;
        ticks(&mut table, 50);
        table.get(h).velocity.y
    };
    let positive = travel(120., true, 0, 0.0003);
    let negative = travel(-120., true, 0, 0.0003);
    assert!(positive > 0.01 && negative < -0.01, "{positive} {negative}");
    assert_eq!(positive, travel(120., true, 0, 0.0003));
    assert_eq!(travel(120., false, 0, 0.0003), 0.);
    assert_eq!(travel(120., true, 1, 0.0003), 0.);
    assert_eq!(travel(120., true, 0, 0.04), 0.);
}

#[test]
fn disc_ramps_and_coasts_to_a_stop() {
    let mut table = machine(-120.);
    let angle = |t: &Table| t.mechs.motor_poses().next().unwrap().1;
    table.mechs.fire_coil(DRIVE, 100);
    ticks(&mut table, 50);
    let first = angle(&table);
    ticks(&mut table, 50);
    assert!(!table.mechs.coil_on(DRIVE));
    let top = angle(&table);
    assert!(first < 0. && top < first * 3.);
    ticks(&mut table, 102);
    let stopped = angle(&table);
    assert!(stopped < top && (stopped + core::f32::consts::TAU * 0.2).abs() < 0.0001);
    ticks(&mut table, 20);
    assert_eq!(stopped, angle(&table));
}

fn shoot(table: &mut Table, side: f32) -> [bool; 4] {
    let h = table.ball(0.2, side * 0.065, Vec3::Y * (-side * 2.));
    let mut hits = [false; 4];
    for _ in 0..20 {
        table.tick();
        for (i, hit) in hits.iter_mut().enumerate() {
            *hit |= table.closed(11 + i as u16);
        }
    }
    assert!(table.get(h).velocity.y * side > 0.);
    table.solver.remove_ball(h).unwrap();
    hits
}

#[test]
fn bank_senses_only_the_front_panel_at_a_detent_and_wraps() {
    let mut table = machine(120.);
    for i in 0..=4 {
        let (_, yaw) = table.mechs.motor_poses().nth(1).unwrap();
        assert!((yaw - (i as f32 % 4. - 1.) * core::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(shoot(&mut table, 1.), [false; 4]);
        assert_eq!(shoot(&mut table, -1.), core::array::from_fn(|j| j == i % 4));
        table.mechs.fire_coil(STEP, 10);
        ticks(&mut table, 120);
        assert_eq!(shoot(&mut table, -1.), [false; 4]);
        // A new edge in motion and holding past the stop cannot queue steps.
        table.mechs.hold_coil(STEP, true);
        ticks(&mut table, 160);
        let pose = table.mechs.motor_poses().nth(1);
        ticks(&mut table, 80);
        assert_eq!(pose, table.mechs.motor_poses().nth(1));
        table.mechs.hold_coil(STEP, false);
    }
}

/// SPEC §4, KP-206. Tilt temporarily shares a face switch. Both rebinding
/// to another switch and disabling the bob must retain tower ownership.
#[test]
fn kp206_rebinding_tilt_preserves_indexed_target_switch() {
    for next in [None, Some(SwitchId(240))] {
        let mut table = machine(120.);
        table.mechs.set_tilt_switch(Some(SwitchId(11)));
        table.mechs.set_tilt_switch(next);
        assert_eq!(shoot(&mut table, 1.), [false; 4]);
        assert_eq!(shoot(&mut table, -1.), [true, false, false, false]);
        table.tick();
        assert!(!table.closed(11));
    }
}
