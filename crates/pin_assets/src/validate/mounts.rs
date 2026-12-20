//! One mechanical attachment per owner, independent of the number of
//! rendering primitives and contact surfaces that make up the part.
use super::{MechKind, TableManifest};
use crate::GltfScene;
use std::collections::{BTreeMap, BTreeSet};

/// A guided translational spring in the playfield frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinearAxis {
    /// Direction of positive displacement.
    pub axis: [f32; 3],
    /// Linear stiffness, N/m.
    pub stiffness_n_m: f32,
    /// Viscous damping, N·s/m.
    pub damping_ns_m: f32,
    /// Distance from equilibrium to either stop, mm.
    pub travel_mm: f32,
}

/// A torsional spring about a playfield-frame axis through the installed pivot.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AngularAxis {
    /// Positive rotation uses the right-hand rule.
    pub axis: [f32; 3],
    /// Moment of inertia about the joint, kg·m².
    pub inertia_kg_m2: f32,
    /// Restoring torque per radian, N·m/rad.
    pub stiffness_nm_rad: f32,
    /// Viscous drag, N·m·s/rad.
    pub damping_nms_rad: f32,
    /// Angle from rest to either stop, degrees.
    pub travel_deg: f32,
}

/// A bounded group of at most three axes, stored inline in GLB metadata.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Axes<T> {
    values: [T; 3],
    len: u8,
}

impl<T> Axes<T> {
    /// The declared axes, in authoring order.
    pub fn as_slice(&self) -> &[T] {
        &self.values[..self.len as usize]
    }
}

impl<T: serde::Serialize> serde::Serialize for Axes<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(s)
    }
}

impl<'de, T: serde::Deserialize<'de> + Default> serde::Deserialize<'de> for Axes<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ReadAxes<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de> + Default> serde::de::Visitor<'de> for ReadAxes<T> {
            type Value = Axes<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("at most three suspension axes")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut result = Axes::default();
                while let Some(axis) = seq.next_element()? {
                    if result.len == 3 {
                        return Err(serde::de::Error::invalid_length(4, &self));
                    }
                    result.values[result.len as usize] = axis;
                    result.len += 1;
                }
                Ok(result)
            }
        }
        d.deserialize_seq(ReadAxes(std::marker::PhantomData))
    }
}
/// Physical attachment in table coordinates. An omitted attachment is fixed.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mount {
    /// Fixed to the table.
    Surface {},
    /// A passive, guided linear spring with symmetric stops.
    Spring {
        /// Direction in table coordinates. Normalized during validation.
        axis: [f32; 3],
        /// Mass shared by all pieces, kilograms.
        mass_kg: f32,
        /// Linear stiffness, newtons per metre.
        stiffness_n_m: f32,
        /// Viscous damping, newton seconds per metre.
        damping_ns_m: f32,
        /// Maximum travel on each side of rest in millimetres.
        travel_mm: f32,
    },
    /// Independent guides and torsional springs attached to one rigid part.
    Suspension {
        /// Installed pivot in playfield millimetres.
        pivot_mm: [f32; 3],
        /// Total moving mass in kilograms.
        mass_kg: f32,
        /// Orthogonal guides. Omit for a pure hinge.
        #[serde(default)]
        linear: Axes<LinearAxis>,
        /// Orthogonal fixed axes, applied in order. Omit for a sliding part.
        #[serde(default)]
        angular: Axes<AngularAxis>,
        /// Third principal moment for a two-axis mounting, kg·m².
        /// Omit for a thin plate in the plane of the two axes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transverse_inertia_kg_m2: Option<f32>,
    },
}

/// A validated dynamic body shared by rendering and collision.
#[derive(Clone, Debug, PartialEq)]
pub struct SpringMount {
    /// Canonical model or layout owner.
    pub owner: String,
    /// True for an explicit multi-axis suspension definition.
    pub is_suspension: bool,
    /// Installed pivot, mm.
    pub pivot_mm: [f32; 3],
    /// All translation axes, including the legacy single spring.
    pub linear: Vec<LinearAxis>,
    /// Rotation axes in application order.
    pub angular: Vec<AngularAxis>,
    /// Explicit moment about the locked direction of a two-axis mount.
    pub transverse_inertia_kg_m2: Option<f32>,
    /// First linear axis in the table frame, zero for a pure hinge.
    pub axis: [f32; 3],
    /// Moving mass, kilograms.
    pub mass_kg: f32,
    /// Linear stiffness, N/m.
    pub stiffness_n_m: f32,
    /// Viscous damping, N·s/m.
    pub damping_ns_m: f32,
    /// Positive travel limit on either side, mm.
    pub travel_mm: f32,
    /// All pieces in scene order, including cosmetic details.
    pub mesh_indices: Vec<usize>,
}

impl SpringMount {
    /// Conservative sweep of one installed playfield point in millimetres.
    ///
    /// Rotation about a fixed axis maps each coordinate to c + a cos(t) + b sin(t).
    /// The extrema on [-travel, travel] are at an endpoint or a stationary point.
    /// Propagating the eight corners of each enclosing box through the next
    /// rotation is conservative because each individual rotation is affine.
    /// Independent translations then expand the result along the guide axes.
    pub fn travel_bounds_mm(&self, point: [f32; 3]) -> ([f32; 3], [f32; 3]) {
        use glam::DVec3;
        use pin_core::fmath::{max_f64, min_f64};
        let center = DVec3::from_array(self.pivot_mm.map(f64::from));
        let relative = DVec3::from_array(point.map(f64::from)) - center;
        let mut low = relative.to_array();
        let mut high = low;
        for (i, a) in self.angular.iter().enumerate() {
            let direction = DVec3::from_array(a.axis.map(f64::from));
            let axis = direction / libm::sqrt(direction.length_squared());
            let angle = f64::from(a.travel_deg).to_radians();
            let (sin, cos) = (libm::sin(angle), libm::cos(angle));
            let (lo, hi) = (low, high);
            for bits in 0..if i == 0 { 1 } else { 8 } {
                let v = DVec3::from_array(std::array::from_fn(|j| {
                    if bits & (1 << j) == 0 { lo[j] } else { hi[j] }
                }));
                let fixed = axis * axis.dot(v);
                let radial = v - fixed;
                let tangent = axis.cross(v);
                for k in 0..3 {
                    let (x, y) = (radial[k], tangent[k]);
                    let r = libm::sqrt(x * x + y * y);
                    let min = if -x >= cos * r {
                        -r
                    } else {
                        x * cos - y.abs() * sin
                    };
                    let max = if x >= cos * r {
                        r
                    } else {
                        x * cos + y.abs() * sin
                    };
                    low[k] = min_f64(low[k], fixed[k] + min);
                    high[k] = max_f64(high[k], fixed[k] + max);
                }
            }
        }
        let mut extent = DVec3::ZERO;
        for a in &self.linear {
            extent += DVec3::from_array(a.axis.map(f64::from)).abs() * f64::from(a.travel_mm);
        }
        let lo = (DVec3::from_array(low) + center - extent).to_array();
        let hi = (DVec3::from_array(high) + center + extent).to_array();
        (
            lo.map(|x| {
                let v = x as f32;
                if f64::from(v) > x { v.next_down() } else { v }
            }),
            hi.map(|x| {
                let v = x as f32;
                if f64::from(v) < x { v.next_up() } else { v }
            }),
        )
    }
}

fn normalize(owner: &str, axis: [f32; 3]) -> Result<[f32; 3], String> {
    let length = libm::sqrt(axis.iter().map(|&v| f64::from(v) * f64::from(v)).sum());
    if !length.is_finite() || length == 0.0 {
        return Err(format!("{owner}: spring axis must be finite and nonzero"));
    }
    Ok(axis.map(|v| (f64::from(v) / length) as f32))
}

fn limit(owner: &str, field: &str, v: f32, lo: f32, hi: f32) -> Result<(), String> {
    if !(lo..=hi).contains(&v) {
        return Err(format!("{owner}: {field} must be in {lo}..={hi}"));
    }
    Ok(())
}

fn stable(owner: &str, stiffness: f32, damping: f32, inertia: f32) -> Result<(), String> {
    if stiffness / inertia > 250000. || damping / inertia > 500. {
        return Err(format!(
            "{owner}: stiffness or damping relative to mass/inertia exceeds the 1 ms solver limit"
        ));
    }
    Ok(())
}

fn orthogonal(owner: &str, axes: impl Iterator<Item = [f32; 3]> + Clone) -> Result<(), String> {
    for (i, a) in axes.clone().enumerate() {
        for b in axes.clone().take(i) {
            if (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).abs() > 1e-5 {
                return Err(format!(
                    "{owner}: axes within each suspension group must be mutually orthogonal"
                ));
            }
        }
    }
    Ok(())
}

impl Mount {
    /// JSON value for the GLB node's mount extra after validation.
    pub fn gltf_json(&self) -> String {
        serde_json::to_string(self).expect("mount contains only numbers, strings and arrays")
    }

    fn spring(self, owner: &str) -> Result<Option<SpringMount>, String> {
        let transverse_inertia_kg_m2 = match self {
            Self::Suspension {
                transverse_inertia_kg_m2,
                ..
            } => transverse_inertia_kg_m2,
            _ => None,
        };
        let (pivot_mm, mass_kg, mut linear, mut angular) = match self {
            Self::Surface {} => return Ok(None),
            Self::Spring {
                axis,
                mass_kg,
                stiffness_n_m,
                damping_ns_m,
                travel_mm,
            } => (
                [0.; 3],
                mass_kg,
                vec![LinearAxis {
                    axis,
                    stiffness_n_m,
                    damping_ns_m,
                    travel_mm,
                }],
                vec![],
            ),
            Self::Suspension {
                pivot_mm,
                mass_kg,
                linear,
                angular,
                ..
            } => (
                pivot_mm,
                mass_kg,
                linear.as_slice().to_vec(),
                angular.as_slice().to_vec(),
            ),
        };
        if linear.is_empty() && angular.is_empty() {
            return Err(format!("{owner}: suspension needs at least one axis"));
        }
        for x in pivot_mm {
            limit(owner, "pivot_mm", x, -10000., 10000.)?;
        }
        limit(owner, "mass_kg", mass_kg, 0.005, 20.)?;
        for l in &mut linear {
            l.axis = normalize(owner, l.axis)?;
            limit(owner, "stiffness_n_m", l.stiffness_n_m, 0.1, 100000.)?;
            limit(owner, "damping_ns_m", l.damping_ns_m, 0., 500.)?;
            limit(owner, "travel_mm", l.travel_mm, 0.1, 250.)?;
            stable(owner, l.stiffness_n_m, l.damping_ns_m, mass_kg)?;
        }
        for a in &mut angular {
            a.axis = normalize(owner, a.axis)?;
            limit(owner, "inertia_kg_m2", a.inertia_kg_m2, 1e-7, 10.)?;
            limit(owner, "stiffness_nm_rad", a.stiffness_nm_rad, 1e-5, 10000.)?;
            limit(owner, "damping_nms_rad", a.damping_nms_rad, 0., 1000.)?;
            limit(owner, "travel_deg", a.travel_deg, 0.1, 180.)?;
            stable(
                owner,
                a.stiffness_nm_rad,
                a.damping_nms_rad,
                a.inertia_kg_m2,
            )?;
        }
        orthogonal(owner, linear.iter().map(|l| l.axis))?;
        orthogonal(owner, angular.iter().map(|a| a.axis))?;
        if let Some(moment) = transverse_inertia_kg_m2 {
            if angular.len() != 2 {
                return Err(format!(
                    "{owner}: transverse inertia requires two angular axes"
                ));
            }
            limit(owner, "transverse_inertia_kg_m2", moment, 1e-7, 10.)?;
        }
        if let Some(third) =
            transverse_inertia_kg_m2.or_else(|| angular.get(2).map(|a| a.inertia_kg_m2))
        {
            let mut moments = [angular[0].inertia_kg_m2, angular[1].inertia_kg_m2, third];
            moments.sort_unstable_by(f32::total_cmp);
            if moments[2] > (moments[0] + moments[1]) * (1. + 1e-6) {
                return Err(format!(
                    "{owner}: largest principal moment exceeds the sum of the other two"
                ));
            }
        }
        let LinearAxis {
            axis,
            stiffness_n_m,
            damping_ns_m,
            travel_mm,
        } = linear.first().copied().unwrap_or_default();
        Ok(Some(SpringMount {
            owner: owner.into(),
            axis,
            mass_kg,
            stiffness_n_m,
            damping_ns_m,
            travel_mm,
            pivot_mm,
            linear,
            angular,
            transverse_inertia_kg_m2,
            is_suspension: matches!(self, Self::Suspension { .. }),
            mesh_indices: Vec::new(),
        }))
    }
}

/// Lightweight node view shared by the generator and runtime validator.
pub struct MountNode<'a> {
    /// Scene primitive name.
    pub name: &'a str,
    /// Layer index.
    pub layer: u8,
    /// Collision triangle count, or None on visual-only nodes.
    pub triangles: Option<usize>,
    /// Explicit mount tags or None for legacy surface geometry.
    pub mount: Option<(&'a str, Mount)>,
}

/// Extract the canonical owner of an eligible model, static solid or detail.
pub fn mount_owner(name: &str) -> Option<&str> {
    let name = name.strip_prefix("visual:").unwrap_or(name);
    let owner = name.split('#').next()?;
    for prefix in ["model:", "part:"] {
        if let Some(id) = owner.strip_prefix(prefix) {
            return (!id.is_empty() && owner.len() <= 256 && !id.chars().any(char::is_control))
                .then_some(owner);
        }
    }
    for prefix in ["walls[", "posts[", "decks["] {
        if let Some(index) = owner.strip_prefix(prefix).and_then(|s| s.strip_suffix(']')) {
            return (!index.is_empty()
                && index.len() <= 10
                && index.bytes().all(|b| b.is_ascii_digit()))
            .then_some(owner);
        }
    }
    None
}

/// Validate mount consistency and collision work bounds. The returned order
/// follows first occurrence, independent of material sorting or map order.
pub fn validate_mount_nodes<'a>(
    nodes: impl Iterator<Item = MountNode<'a>>,
) -> Result<Vec<SpringMount>, String> {
    let mut groups = BTreeMap::new();
    let mut springs = Vec::new();
    let (mut colliders, mut triangles) = (0usize, 0usize);
    for (i, node) in nodes.enumerate() {
        let Some(owner) = mount_owner(node.name) else {
            if node.mount.is_some() {
                return Err(format!("{}: unsupported mount owner", node.name));
            }
            continue;
        };
        let definition = node.mount.map(|(_, m)| m);
        if let Some((supplied, _)) = node.mount
            && (supplied != owner
                || node.layer > 7
                || (node.name.starts_with("visual:") && node.triangles.is_some()))
        {
            return Err(format!(
                "{}: invalid mount owner, layer or visual collider",
                node.name
            ));
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = groups.entry(owner) {
            let index = if let Some(m) = definition
                && let Some(s) = m.spring(owner)?
            {
                if springs.len() >= 32 {
                    return Err("more than 32 spring mounts".into());
                }
                springs.push(s);
                Some(springs.len() - 1)
            } else {
                None
            };
            entry.insert((definition, node.layer, index, false));
        }
        let (first, layer, index, solid) = groups.get_mut(owner).expect("owner inserted");
        if definition != *first || (definition.is_some() && node.layer != *layer) {
            return Err(format!("{owner}: conflicting mount definitions or layers"));
        }
        if let Some(index) = *index {
            springs[index].mesh_indices.push(i);
            if let Some(n) = node.triangles {
                colliders += 1;
                triangles = triangles.saturating_add(n);
                if n == 0 || colliders > 128 || triangles > 32768 {
                    return Err(format!(
                        "{owner}: spring requires nonempty geometry within 128 colliders and 32768 triangles total"
                    ));
                }
                *solid = true;
            }
        }
    }
    for s in &springs {
        if !groups[s.owner.as_str()].3 {
            return Err(format!("{}: spring requires a collider", s.owner));
        }
    }
    Ok(springs)
}

/// Validate all explicit attachments and resolve the springs in scene order.
pub fn spring_mounts(scene: &GltfScene) -> Result<Vec<SpringMount>, String> {
    for m in &scene.meshes {
        if m.extras.mount.is_some() != m.extras.mount_owner.is_some() {
            return Err(format!(
                "{}: mount and mount_owner must appear together",
                m.name
            ));
        }
    }
    validate_mount_nodes(scene.meshes.iter().map(|m| MountNode {
        name: &m.name,
        layer: m.extras.collision_layer.unwrap_or(0),
        triangles: m.extras.collider.then_some(m.indices.len() / 3),
        mount: m.extras.mount_owner.as_deref().zip(m.extras.mount),
    }))
}

/// Collider names reserved by gates and diverters, including alternate states.
pub fn driven_colliders(table: &TableManifest) -> BTreeSet<String> {
    let mut driven = BTreeSet::new();
    for m in &table.mechs {
        if matches!(m.kind, MechKind::Gate | MechKind::Diverter) {
            driven.insert(m.id.clone());
            driven.insert(format!("{}.on", m.id));
            if m.kind == MechKind::Diverter {
                driven.insert(format!("{}.off", m.id));
            }
        }
    }
    driven
}

/// Reject attempts to attach another drive to a gate or diverter collider.
pub fn validate_mount_drives(scene: &GltfScene, table: &TableManifest) -> Result<(), String> {
    let driven = driven_colliders(table);
    for m in &scene.meshes {
        if m.extras.mount.is_some() && m.extras.collider && driven.contains(&m.name) {
            return Err(format!(
                "{}: mount conflicts with a gate or diverter",
                m.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const SPRING: Mount = Mount::Spring {
        axis: [0., -2., 0.],
        mass_kg: 0.5,
        stiffness_n_m: 200.,
        damping_ns_m: 1.,
        travel_mm: 10.,
    };
    fn node(owner: &str) -> MountNode<'_> {
        MountNode {
            name: owner,
            layer: 0,
            triangles: Some(16),
            mount: Some((owner, SPRING)),
        }
    }

    #[test]
    fn attachment_bounds_and_stable_grouping() {
        let mut detail = node("posts[7]");
        detail.name = "visual:posts[7]#ring";
        detail.triangles = None;
        let mounts = validate_mount_nodes(
            [node("posts[7]"), node("decks[3]"), detail, node("part:jet")].into_iter(),
        )
        .unwrap();
        assert_eq!(mounts[0].mesh_indices, [0, 2]);
        assert_eq!(mounts[0].axis, [0., -1., 0.]);
        assert_eq!(mounts[1].owner, "decks[3]");
        assert_eq!(mounts[2].owner, "part:jet");
        let mut bad = node("posts[7]");
        bad.layer = 1;
        assert!(validate_mount_nodes([node("posts[7]"), bad].into_iter()).is_err());
        assert!(validate_mount_nodes(std::iter::once(node("mech:gate.blade"))).is_err());
        assert!(
            validate_mount_nodes(std::iter::once(MountNode {
                mount: Some(("posts[1]", SPRING)),
                ..node("posts[2]")
            }))
            .is_err()
        );
        assert!(
            validate_mount_nodes(std::iter::once(MountNode {
                triangles: None,
                ..node("part:cosmetic")
            }))
            .is_err()
        );
        assert!(
            validate_mount_nodes(std::iter::once(MountNode {
                triangles: Some(32769),
                ..node("part:big")
            }))
            .is_err()
        );
        assert!(validate_mount_nodes((0..129).map(|_| node("model:many"))).is_err());
        let names = (0..33).map(|i| format!("posts[{i}]")).collect::<Vec<_>>();
        assert!(validate_mount_nodes(names.iter().map(|name| node(name))).is_err());
        assert_eq!(
            validate_mount_nodes(names[..32].iter().map(|name| node(name)))
                .unwrap()
                .len(),
            32
        );
    }
    #[test]
    fn validate_principal_moments_and_round_trip_two_axis_inertia() {
        let axis = |axis, inertia_kg_m2| AngularAxis {
            axis,
            inertia_kg_m2,
            stiffness_nm_rad: 0.04,
            damping_nms_rad: 0.001,
            travel_deg: 20.,
        };
        let mount = |len, third| Mount::Suspension {
            pivot_mm: [0.; 3],
            mass_kg: 0.5,
            linear: Axes::default(),
            angular: Axes {
                values: [
                    axis([1., 0., 0.], 0.002),
                    axis([0., 1., 0.], 0.003),
                    if len == 3 {
                        axis([0., 0., 1.], 0.01)
                    } else {
                        AngularAxis::default()
                    },
                ],
                len,
            },
            transverse_inertia_kg_m2: third,
        };
        let m = mount(2, Some(0.004));
        let decoded: Mount = serde_json::from_str(&m.gltf_json()).unwrap();
        assert_eq!(decoded, m);
        assert_eq!(
            decoded
                .spring("model:arm")
                .unwrap()
                .unwrap()
                .transverse_inertia_kg_m2,
            Some(0.004)
        );
        assert!(mount(2, None).spring("arm").is_ok());
        for invalid in [
            mount(2, Some(0.01)),
            mount(2, Some(0.0001)),
            mount(1, Some(0.001)),
            mount(3, None),
        ] {
            assert!(invalid.spring("arm").is_err());
        }
    }

    #[test]
    fn sweep_covers_interior_extrema_and_composed_world_rotations() {
        let roll = AngularAxis {
            axis: [1., 0., 0.],
            inertia_kg_m2: 0.001,
            stiffness_nm_rad: 0.4,
            damping_nms_rad: 0.02,
            travel_deg: 150.,
        };
        let yaw = AngularAxis {
            axis: [0., 0., 1.],
            travel_deg: 120.,
            ..roll
        };
        let angular = Axes {
            values: [roll, yaw, AngularAxis::default()],
            len: 2,
        };
        let guide = LinearAxis {
            axis: [0., 1., 0.],
            stiffness_n_m: 100.,
            damping_ns_m: 5.,
            travel_mm: 5.,
        };
        let motion = Mount::Suspension {
            transverse_inertia_kg_m2: None,
            pivot_mm: [10., 20., 30.],
            mass_kg: 0.3,
            linear: Axes {
                values: [guide; 3],
                len: 1,
            },
            angular,
        };
        let mount = motion.spring("part:arm").unwrap().unwrap();
        let (lo, hi) = mount.travel_bounds_mm([10., 30., 30.]);
        // Maximum Z occurs at +90 degrees, between the two roll stops.
        assert_eq!((lo[2], hi[2]), (20., 40.));
        for roll in (-150..=150).step_by(3) {
            let (sr, cr) = libm::sincos(f64::from(roll).to_radians());
            for yaw in (-120..=120).step_by(3) {
                let (sy, cy) = libm::sincos(f64::from(yaw).to_radians());
                for dy in [-5., 5.] {
                    let point = [
                        10. - 10. * cr * sy,
                        20. + 10. * cr * cy + dy,
                        30. + 10. * sr,
                    ];
                    for k in 0..3 {
                        assert!(
                            point[k] >= f64::from(lo[k]) - 1e-12
                                && point[k] <= f64::from(hi[k]) + 1e-12
                        );
                    }
                }
            }
        }
    }
}
