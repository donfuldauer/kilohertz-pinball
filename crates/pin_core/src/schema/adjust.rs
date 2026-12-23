//! `table.toml` `[[part_adjust]]` (CR-029): Easy and Hard placements of adjustable parts.
//!
//! Operators adjust real machines by moving outlane posts and changing rubbers; a table
//! declares those alternatives here. Normal is always the base placement (`[[parts]]` or
//! `layout.toml`); an entry overrides the position, rotation or rubber size of one part
//! for Easy and/or Hard. The override is a placement change, not a second part
//! definition, so one resolved placement still drives both the visual and the collider.
//!
//! Parse time ([`TableManifest::from_toml_str`]) checks each entry on its own and against
//! the table; [`TableManifest::at_difficulty`] gives the table and layout as authored at a
//! difficulty (the input of the visual/collider and clearance validators, which live in
//! `pin_tablegen`), [`TableManifest::adjusted_parts`] resolves its parts and
//! [`TableManifest::check_adjustments`] runs the wall-height, inside-the-playfield,
//! piercing and cabinet-contains-table checks on every difficulty.

use super::SchemaError;
use super::cabinet::{CabinetGeometry, TableEnvelope};
use super::layout::LayoutManifest;
use super::parts::{
    MAX_ANGLE_DEG, MAX_COORD_MM, PartDef, PartKind, PartLibrary, ResolvedPart, StyleField,
    StyleFields, check_range, invalid, parse_layout_bind, truncate,
};
use super::table::TableManifest;
use crate::script::Difficulty;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Most `[[part_adjust]]` entries in one table.
pub const MAX_PART_ADJUST: usize = 256;

/// The style fields a variant may override: the rubber and post sizes.
const ADJUSTABLE: [StyleField; 4] = [
    StyleField::RingSize,
    StyleField::InnerDiameter,
    StyleField::Section,
    StyleField::Diameter,
];

/// A `table.toml` `[[part_adjust]]` entry: the Easy and Hard placements of one part.
///
/// `part` is a `[[parts]]` id (a stand-alone part or one bound to a `table.toml`
/// element) or a `layout.toml` post `"posts[N]"`. Normal is the base placement and has no
/// key. At least one of `easy` and `hard` is given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartAdjustDef {
    /// The adjusted part: a `[[parts]]` id or `"posts[N]"`.
    pub part: String,
    /// `[part_adjust.easy]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easy: Option<PlacementVariant>,
    /// `[part_adjust.hard]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard: Option<PlacementVariant>,
}

impl PartAdjustDef {
    /// The variant for `d`: `easy`, `hard`, or `None` for Normal (the base placement).
    #[must_use]
    pub fn variant(&self, d: Difficulty) -> Option<&PlacementVariant> {
        match d {
            Difficulty::Easy => self.easy.as_ref(),
            Difficulty::Normal => None,
            Difficulty::Hard => self.hard.as_ref(),
        }
    }
}

/// One difficulty's placement of an adjusted part; each given field replaces the base.
///
/// A `"posts[N]"` target takes only `position` (its `x`, `y`; a layout post sits on the
/// playfield, so `z` is not used) and `overrides.diameter` (the post's radius becomes
/// `diameter / 2`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementVariant {
    /// Position `[x, y, z]`, mm, playfield frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// Rotation `[rx, ry, rz]`, degrees (see [`Placement`](super::parts::Placement)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_deg: Option<[f32; 3]>,
    /// Size overrides: only `ring_size`, `inner_diameter`, `section` and `diameter`, each
    /// one that applies to the part's kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<StyleFields>,
}

/// The lowercase difficulty word used in messages.
fn word(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "easy",
        Difficulty::Normal => "normal",
        Difficulty::Hard => "hard",
    }
}

/// What a `[[part_adjust]]` entry adjusts.
enum Target<'a> {
    /// `layout.toml` `posts[n]`.
    Post(usize),
    /// `[[parts]]` entry `k`.
    Part(usize, &'a PartDef),
}

/// Applies `v` to a `[[parts]]` entry. A variant `ring_size` without its own ring numbers
/// replaces the base ring numbers too, so the new size supplies them.
fn apply_to_part(p: &mut PartDef, v: &PlacementVariant) {
    if let Some(pos) = v.position {
        p.position = Some(pos);
    }
    if let Some(r) = v.rotation_deg {
        p.rotation_deg = r;
    }
    if let Some(o) = &v.overrides {
        let mut f = p.overrides.clone().unwrap_or_default();
        if o.ring_size.is_some() {
            f.inner_diameter = None;
            f.section = None;
        }
        f.overlay(o);
        p.overrides = Some(f);
    }
}

/// Wraps an error of a difficulty-aware method so its text names the difficulty.
fn tag(d: Difficulty, e: SchemaError) -> SchemaError {
    invalid(format!("{} placement: {e}", word(d)))
}

/// The footprint disc radius of a post, star post or rubber ring, mm.
fn disc_radius(r: &ResolvedPart) -> Option<f64> {
    match r.kind {
        PartKind::Post | PartKind::StarPost => r.fields.diameter.map(|d| f64::from(d) * 0.5),
        PartKind::RubberRing => match (r.fields.inner_diameter, r.fields.section) {
            (Some(i), Some(s)) => Some(f64::from(i) * 0.5 + f64::from(s)),
            _ => None,
        },
        _ => None,
    }
}

/// Squared distance from `p` to the segment `a`–`b`.
fn segment_dist2(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        let t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2;
        crate::fmath::max_f64(0.0, crate::fmath::min_f64(t, 1.0))
    } else {
        0.0
    };
    let (cx, cy) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    cx * cx + cy * cy
}

impl TableManifest {
    /// Resolves the target of entry `i` from its `part` text (syntax and `[[parts]]` ids;
    /// the `posts[N]` range is checked against a layout by the callers).
    fn adjust_target(&self, i: usize, a: &PartAdjustDef) -> Result<Target<'_>, SchemaError> {
        if let Some((section, n)) = parse_layout_bind(&a.part) {
            return if section == "posts" {
                Ok(Target::Post(n))
            } else {
                Err(invalid(format!(
                    "`part_adjust[{i}].part`: `{}`: only `posts[N]` layout elements can be \
                     adjusted (or a `[[parts]]` id)",
                    truncate(&a.part)
                )))
            };
        }
        let Some((k, p)) = self.parts.iter().enumerate().find(|(_, p)| p.id == a.part) else {
            return Err(invalid(format!(
                "`part_adjust[{i}].part`: unknown part `{}` (not a `[[parts]]` id or `posts[N]`)",
                truncate(&a.part)
            )));
        };
        if let Some(b) = p.bind.as_deref()
            && parse_layout_bind(b).is_some()
        {
            return Err(invalid(format!(
                "`part_adjust[{i}].part`: part `{}` is bound to the layout element `{}`; \
                 adjust that element instead",
                truncate(&a.part),
                truncate(b)
            )));
        }
        Ok(Target::Part(k, p))
    }

    /// The parse-time checks of `[[part_adjust]]` (run by `validate`). Skipped entirely
    /// when the table has none.
    pub(crate) fn validate_part_adjust(&self) -> Result<(), SchemaError> {
        if self.part_adjust.is_empty() {
            return Ok(());
        }
        if self.part_adjust.len() > MAX_PART_ADJUST {
            return Err(invalid(format!(
                "`part_adjust` has {} entries (at most {MAX_PART_ADJUST})",
                self.part_adjust.len()
            )));
        }
        let mut lib: Option<PartLibrary> = None;
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for (i, a) in self.part_adjust.iter().enumerate() {
            let target = self.adjust_target(i, a)?;
            let key = match target {
                Target::Post(n) => format!("posts[{n}]"),
                Target::Part(_, p) => p.id.clone(),
            };
            if let Some(j) = seen.insert(key.clone(), i) {
                return Err(invalid(format!(
                    "`part_adjust[{i}].part`: `{}` is already adjusted by `part_adjust[{j}]`",
                    truncate(&key)
                )));
            }
            if a.easy.is_none() && a.hard.is_none() {
                return Err(invalid(format!(
                    "`part_adjust[{i}]` (part `{}`): needs `easy` or `hard` (normal is the \
                     base placement)",
                    truncate(&key)
                )));
            }
            for d in [Difficulty::Easy, Difficulty::Hard] {
                let Some(v) = a.variant(d) else {
                    continue;
                };
                let path = format!("part_adjust[{i}].{}", word(d));
                let name = truncate(&key);
                check_variant(&path, &name, &target, v)?;
                if let Target::Part(_, p) = target {
                    if lib.is_none() {
                        lib = Some(self.part_library()?);
                    }
                    if let Some(lib) = &lib {
                        let mut adj = p.clone();
                        apply_to_part(&mut adj, v);
                        let what = format!("`{path}` (part `{name}`)");
                        lib.resolve_part(&adj, adj.position.unwrap_or_default(), &what, false)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The table and layout as authored at `difficulty`: each `[[part_adjust]]` variant for
    /// it applied to its `[[parts]]` entry (position, rotation, size overrides) or to its
    /// `layout.toml` post (position `x`, `y`; `diameter` gives radius `diameter / 2`), with
    /// `part_adjust` emptied. Normal returns the inputs unchanged except for the emptied
    /// `part_adjust`. The result round-trips through
    /// [`to_toml_string`](Self::to_toml_string) and is what the `pin_tablegen`
    /// visual/collider and clearance validators run on, once per difficulty.
    ///
    /// Every entry's target is checked against `layout` on every call: a `posts[N]` with
    /// `N` at or past the layout's post count is an error naming `part_adjust[i].part`.
    pub fn at_difficulty(
        &self,
        layout: &LayoutManifest,
        difficulty: Difficulty,
    ) -> Result<(TableManifest, LayoutManifest), SchemaError> {
        let mut table = self.clone();
        table.part_adjust.clear();
        let mut out = layout.clone();
        for (i, a) in self.part_adjust.iter().enumerate() {
            let target = self.adjust_target(i, a)?;
            if let Target::Post(n) = target
                && n >= layout.posts.len()
            {
                return Err(invalid(format!(
                    "`part_adjust[{i}].part`: `posts[{n}]` but layout.toml has {} posts",
                    layout.posts.len()
                )));
            }
            let Some(v) = a.variant(difficulty) else {
                continue;
            };
            match target {
                Target::Post(n) => {
                    if let Some(post) = out.posts.get_mut(n) {
                        if let Some(p) = v.position {
                            post.position = [p[0], p[1]];
                        }
                        if let Some(d) = v.overrides.as_ref().and_then(|o| o.diameter) {
                            post.radius = d * 0.5;
                        }
                    }
                }
                Target::Part(k, _) => {
                    if let Some(p) = table.parts.get_mut(k) {
                        apply_to_part(p, v);
                    }
                }
            }
        }
        Ok((table, out))
    }

    /// Every part resolved at `difficulty`: [`Self::all_parts`] of
    /// [`Self::at_difficulty`]. Normal returns exactly what `all_parts(layout)` returns;
    /// Easy and Hard return the same parts in the same order, each adjusted part with its
    /// placement and size fields replaced where the variant gives them. Errors of Easy and
    /// Hard name the difficulty.
    pub fn adjusted_parts(
        &self,
        layout: &LayoutManifest,
        difficulty: Difficulty,
    ) -> Result<Vec<ResolvedPart>, SchemaError> {
        let resolve = || {
            let (t, l) = self.at_difficulty(layout, difficulty)?;
            t.all_parts(&l)
        };
        match difficulty {
            Difficulty::Normal => resolve(),
            d => resolve().map_err(|e| tag(d, e)),
        }
    }

    /// Checks every difficulty (Easy, Normal, Hard; Normal is the base placement) as
    /// strictly as the base, in this order per difficulty:
    ///
    /// 1. wall height: every post, wall and lane guide has a positive height;
    /// 2. inside the playfield: every part's centre, and the disc of a post, star post or
    ///    rubber ring (outer diameter), lies within `0..width` × `0..length` of
    ///    `layout.playfield` ("outside the playfield");
    /// 3. no piercing: no such disc crosses a `layout.toml` wall segment (centre closer
    ///    than its radius) or overlaps another disc ("pierces" and the other element's
    ///    name), except a contact the base placement already has (a post on a wall's
    ///    end is the author's design; a variant may keep it but not add one);
    /// 4. cabinet contains table: no part's top (placement `z` plus height) is above
    ///    `glass_height_mm` ("cabinet", "glass"), and `cabinet` contains the playfield,
    ///    glass and tallest part ([`CabinetGeometry::validate`], "cabinet").
    ///
    /// The first failure is reported (Easy before Normal before Hard, parts in
    /// [`Self::all_parts`] order); its text holds the lowercase difficulty and the part
    /// name. The visual/collider (0.5 mm) and clearance validators live in `pin_tablegen`
    /// and run on [`Self::at_difficulty`].
    pub fn check_adjustments(
        &self,
        layout: &LayoutManifest,
        cabinet: &CabinetGeometry,
        glass_height_mm: f32,
    ) -> Result<(), SchemaError> {
        let resolve = |d: Difficulty| {
            self.at_difficulty(layout, d)
                .and_then(|(t, l)| t.all_parts(&l))
                .map_err(|e| tag(d, e))
        };
        // The base placement's contacts are the author's design; a variant may keep them
        // but not add one. A base that does not resolve fails as Normal below.
        let base: BTreeSet<(String, String)> = resolve(Difficulty::Normal)
            .map(|parts| {
                contacts(layout, &parts)
                    .into_iter()
                    .map(|(n, o, _)| (n, o))
                    .collect()
            })
            .unwrap_or_default();
        for d in Difficulty::ALL {
            let parts = resolve(d)?;
            check_placements(word(d), layout, &parts, &base, cabinet, glass_height_mm)?;
        }
        Ok(())
    }
}

/// The per-entry checks of one variant (`path` = `part_adjust[i].easy`, `name` = the
/// adjusted part's name).
fn check_variant(
    path: &str,
    name: &str,
    target: &Target<'_>,
    v: &PlacementVariant,
) -> Result<(), SchemaError> {
    let label = |key: &str| format!("`{path}{key}` (part `{name}`)");
    let set_override = v
        .overrides
        .as_ref()
        .is_some_and(|o| StyleField::ALL.iter().any(|&f| o.is_set(f)));
    if v.position.is_none() && v.rotation_deg.is_none() && !set_override {
        return Err(invalid(format!(
            "{}: sets no field (give `position`, `rotation_deg` or `overrides`)",
            label("")
        )));
    }
    if v.overrides.is_some() && !set_override {
        return Err(invalid(format!("{}: sets no field", label(".overrides"))));
    }
    if let Some(p) = v.position {
        for (k, &c) in p.iter().enumerate() {
            check_range(
                &label(&format!(".position[{k}]")),
                c,
                -MAX_COORD_MM,
                MAX_COORD_MM,
            )?;
        }
    }
    if let Some(r) = v.rotation_deg {
        for (k, &a) in r.iter().enumerate() {
            check_range(
                &label(&format!(".rotation_deg[{k}]")),
                a,
                -MAX_ANGLE_DEG,
                MAX_ANGLE_DEG,
            )?;
        }
    }
    let (kind, allowed): (PartKind, &[StyleField]) = match target {
        Target::Post(_) => {
            if v.rotation_deg.is_some() {
                return Err(invalid(format!(
                    "{}: a `posts[N]` target takes only `position` and `overrides.diameter`",
                    label(".rotation_deg")
                )));
            }
            (PartKind::Post, &[StyleField::Diameter])
        }
        Target::Part(_, p) => {
            if v.position.is_some() && p.position.is_none() {
                return Err(invalid(format!(
                    "{}: part `{name}` takes its position from its bound element",
                    label(".position")
                )));
            }
            (p.kind, &ADJUSTABLE)
        }
    };
    if let Some(o) = &v.overrides {
        for &f in StyleField::ALL {
            if !o.is_set(f) {
                continue;
            }
            if !allowed.contains(&f) {
                let only = if allowed.len() == 1 {
                    "a `posts[N]` target takes only `position` and `overrides.diameter`"
                } else {
                    "only `ring_size`, `inner_diameter`, `section` and `diameter` can be adjusted"
                };
                return Err(invalid(format!(
                    "{}: {only}",
                    label(&format!(".overrides.{}", f.name()))
                )));
            }
            if !kind.allows(f) {
                return Err(invalid(format!(
                    "{}: does not apply to kind `{}`",
                    label(&format!(".overrides.{}", f.name())),
                    kind.name()
                )));
            }
        }
        o.validate(kind, &label(".overrides"))?;
    }
    Ok(())
}

/// Every piercing contact of `parts`, in order: (part, `walls[k]` or the other disc's
/// name, the part's disc radius). A post, star post or rubber-ring disc pierces a
/// `layout.toml` wall when its centre is closer than its radius to a wall segment, and
/// another disc when the centres are closer than the radii's sum.
fn contacts(layout: &LayoutManifest, parts: &[ResolvedPart]) -> Vec<(String, String, f64)> {
    let discs: Vec<(&str, [f64; 2], f64)> = parts
        .iter()
        .filter_map(|r| {
            let rad = disc_radius(r)?;
            let c = [
                f64::from(r.placement.position[0]),
                f64::from(r.placement.position[1]),
            ];
            Some((r.name.as_str(), c, rad))
        })
        .collect();
    let walls: Vec<Vec<([f64; 2], [f64; 2])>> = layout
        .walls
        .iter()
        .map(|wall| {
            let pts: Vec<[f64; 2]> = wall
                .points
                .iter()
                .map(|p| [f64::from(p[0]), f64::from(p[1])])
                .collect();
            let mut segs: Vec<([f64; 2], [f64; 2])> =
                pts.windows(2).map(|s| (s[0], s[1])).collect();
            if wall.closed
                && pts.len() > 2
                && let (Some(&a), Some(&b)) = (pts.last(), pts.first())
            {
                segs.push((a, b));
            }
            segs
        })
        .collect();
    let mut out = Vec::new();
    for (i, &(name, c, rad)) in discs.iter().enumerate() {
        for (k, segs) in walls.iter().enumerate() {
            if segs
                .iter()
                .any(|&(a, b)| segment_dist2(c, a, b) < rad * rad)
            {
                out.push((name.to_owned(), format!("walls[{k}]"), rad));
            }
        }
        for (j, &(other, oc, orad)) in discs.iter().enumerate() {
            let (dx, dy) = (oc[0] - c[0], oc[1] - c[1]);
            let reach = rad + orad;
            if i != j && dx * dx + dy * dy < reach * reach {
                out.push((name.to_owned(), other.to_owned(), rad));
            }
        }
    }
    out
}

/// Checks 1–4 of [`TableManifest::check_adjustments`] on one difficulty's parts; `base`
/// holds the base placement's contacts, which are the author's design (a post on a
/// wall's end) and allowed.
fn check_placements(
    d: &str,
    layout: &LayoutManifest,
    parts: &[ResolvedPart],
    base: &BTreeSet<(String, String)>,
    cabinet: &CabinetGeometry,
    glass_height_mm: f32,
) -> Result<(), SchemaError> {
    let fail = |name: &str, m: String| Err(invalid(format!("{d} placement: part `{name}` {m}")));
    // 1. Wall height.
    for r in parts {
        if matches!(
            r.kind,
            PartKind::Post | PartKind::Wall | PartKind::LaneGuide
        ) && !r.fields.height.is_some_and(|h| h.is_finite() && h > 0.0)
        {
            return fail(
                &r.name,
                format!(
                    "has no wall height (kind `{}` needs a positive `height` or \
                     `playfield.wall_height`)",
                    r.kind.name()
                ),
            );
        }
    }
    // 2. Inside the playfield.
    let w = f64::from(layout.playfield.width);
    let len = f64::from(layout.playfield.length);
    for r in parts {
        let x = f64::from(r.placement.position[0]);
        let y = f64::from(r.placement.position[1]);
        let rad = disc_radius(r).unwrap_or(0.0);
        let inside = x - rad >= 0.0 && x + rad <= w && y - rad >= 0.0 && y + rad <= len;
        if !inside {
            return fail(
                &r.name,
                format!(
                    "at ({x}, {y}) mm (radius {rad} mm) is outside the playfield \
                     (0..{w} x 0..{len} mm)"
                ),
            );
        }
    }
    // 3. No piercing beyond the contacts the base placement already has.
    if let Some((name, other, rad)) = contacts(layout, parts)
        .into_iter()
        .find(|(n, o, _)| !base.contains(&(n.clone(), o.clone())))
    {
        return fail(&name, format!("(radius {rad} mm) pierces `{other}`"));
    }
    // 4. Cabinet contains table.
    let glass = f64::from(glass_height_mm);
    let mut tallest: Option<(&str, f64)> = None;
    for r in parts {
        let top = f64::from(r.placement.position[2]) + f64::from(r.fields.height.unwrap_or(0.0));
        if top.is_nan() || top > glass {
            return fail(
                &r.name,
                format!(
                    "reaches {top} mm, above the glass ({glass} mm): the cabinet cannot \
                     contain it"
                ),
            );
        }
        if tallest.is_none_or(|(_, t)| top > t) {
            tallest = Some((r.name.as_str(), top));
        }
    }
    let (name, top) = tallest.unwrap_or(("playfield", 0.0));
    let envelope = TableEnvelope {
        playfield_width_mm: layout.playfield.width,
        playfield_length_mm: layout.playfield.length,
        glass_height_mm,
        max_part_height_mm: if top > 0.0 { top as f32 } else { 0.0 },
        pitch_deg: None,
    };
    cabinet.validate(&envelope).or_else(|e| {
        fail(
            name,
            format!("(the tallest part): the cabinet does not contain the table: {e}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difficulty_words_and_variant_lookup() {
        assert_eq!(word(Difficulty::Easy), "easy");
        assert_eq!(word(Difficulty::Normal), "normal");
        assert_eq!(word(Difficulty::Hard), "hard");
        let a = PartAdjustDef {
            part: "posts[0]".into(),
            easy: Some(PlacementVariant {
                position: Some([1.0, 2.0, 0.0]),
                ..PlacementVariant::default()
            }),
            hard: None,
        };
        assert!(a.variant(Difficulty::Easy).is_some());
        assert!(a.variant(Difficulty::Normal).is_none());
        assert!(a.variant(Difficulty::Hard).is_none());
    }

    #[test]
    fn segment_distance() {
        assert_eq!(segment_dist2([0.0, 1.0], [-1.0, 0.0], [1.0, 0.0]), 1.0);
        assert_eq!(segment_dist2([3.0, 0.0], [-1.0, 0.0], [1.0, 0.0]), 4.0);
        assert_eq!(segment_dist2([-3.0, 0.0], [-1.0, 0.0], [1.0, 0.0]), 4.0);
        assert_eq!(segment_dist2([0.0, 2.0], [0.0, 0.0], [0.0, 0.0]), 4.0);
    }

    #[test]
    fn ring_size_variant_replaces_base_ring_numbers() {
        let mut p = PartDef {
            id: "r".into(),
            kind: PartKind::RubberRing,
            style: None,
            bind: None,
            position: Some([1.0, 1.0, 0.0]),
            rotation_deg: [0.0; 3],
            material: None,
            overrides: Some(StyleFields {
                inner_diameter: Some(20.0),
                section: Some(4.0),
                ..StyleFields::default()
            }),
        };
        apply_to_part(
            &mut p,
            &PlacementVariant {
                overrides: Some(StyleFields {
                    ring_size: Some("x".into()),
                    ..StyleFields::default()
                }),
                ..PlacementVariant::default()
            },
        );
        let o = p.overrides.unwrap();
        assert_eq!(o.ring_size.as_deref(), Some("x"));
        assert_eq!((o.inner_diameter, o.section), (None, None));
    }
}
