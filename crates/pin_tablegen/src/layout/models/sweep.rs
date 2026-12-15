//! Conservative full-travel fit check. Endpoints alone miss the extrema
//! of rotating parts. Use the same continuous envelope as the CAD export.
use super::Builder;
use pin_assets::{ValidationError, validate::SpringMount};
use pin_core::fmath::{max_f32, min_f32};

#[derive(Clone, Copy)]
struct Bounds {
    lo: [f32; 3],
    hi: [f32; 3],
}

impl Bounds {
    fn empty() -> Self {
        Self {
            lo: [f32::INFINITY; 3],
            hi: [f32::NEG_INFINITY; 3],
        }
    }

    fn include(&mut self, lo: [f32; 3], hi: [f32; 3]) {
        for k in 0..3 {
            self.lo[k] = min_f32(self.lo[k], lo[k]);
            self.hi[k] = max_f32(self.hi[k], hi[k]);
        }
    }

    fn overlaps(self, other: Self) -> bool {
        // Permit a seated base touching a horizontal surface. A thin wall
        // strictly inside the box still counts even if its own width is zero.
        (0..3).all(|k| self.lo[k] + EPS < other.hi[k] && self.hi[k] > other.lo[k] + EPS)
    }
}

// One micrometre in millimetres, to ignore contact-plane rounding.
const EPS: f32 = 0.001;

fn mm(p: [f32; 3]) -> [f32; 3] {
    p.map(|v| v * 1000.)
}

pub(super) fn warnings(b: &Builder<'_>, mounts: &[SpringMount]) -> Vec<ValidationError> {
    if mounts.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    let mut moving = vec![false; b.nodes.len()];
    let mut envelopes = Vec::new();
    for mount in mounts {
        let mut envelope = Bounds::empty();
        for &i in &mount.mesh_indices {
            moving[i] = true;
            for &p in &b.nodes[i].mesh.positions {
                let (lo, hi) = mount.travel_bounds_mm(mm(p));
                envelope.include(lo, hi);
            }
        }
        envelopes.push(envelope);
    }
    let mut fixed = Vec::new();
    for (node, dynamic) in b.nodes.iter().zip(moving) {
        if dynamic || node.name == "floor" {
            continue;
        }
        let mut bounds = Bounds::empty();
        for &p in &node.mesh.positions {
            let p = mm(p);
            bounds.include(p, p);
        }
        fixed.push((node, bounds));
    }
    let field = &b.layout.playfield;
    // Bound the more detailed triangle checks. Over-budget candidates
    // retain their conservative mesh bounds instead of being skipped.
    let mut remaining = 4_000_000usize;
    for (i, (&envelope, mount)) in envelopes.iter().zip(mounts).enumerate() {
        let mut warn = |message: String| {
            out.push(ValidationError::new(
                "models.toml",
                &mount.owner,
                format!("swept clearance: {message}"),
            ))
        };
        if envelope.lo[0] < -EPS
            || envelope.lo[1] < -EPS
            || envelope.hi[0] > field.width + EPS
            || envelope.hi[1] > field.length + EPS
        {
            warn("motion may extend outside the playfield".into());
        }
        if envelope.lo[2] < -EPS && envelope.hi[2] > EPS {
            warn("motion may cross the playfield plane".into());
        }
        for (j, other) in envelopes.iter().enumerate().skip(i + 1) {
            if envelope.overlaps(*other) {
                warn(format!(
                    "motion envelopes may overlap with {}",
                    mounts[j].owner
                ));
            }
        }
        // Report a bounded sample and the total number of candidates.
        let mut conflicts = 0;
        for &(node, bounds) in &fixed {
            if !envelope.overlaps(bounds) {
                continue;
            }
            let mesh = &node.mesh;
            if mesh.indices.chunks_exact(3).any(|tri| {
                if remaining == 0 {
                    return true;
                }
                remaining -= 1;
                let mut t = Bounds::empty();
                for &index in tri {
                    let p = mm(mesh.positions[index as usize]);
                    t.include(p, p);
                }
                envelope.overlaps(t)
            }) {
                conflicts += 1;
                if conflicts <= 8 {
                    warn(format!(
                        "motion envelope may intersect {} at rest",
                        node.name
                    ));
                }
            }
        }
        if conflicts > 8 {
            warn(format!(
                "{} additional possible intersections",
                conflicts - 8
            ));
        }
    }
    out
}
