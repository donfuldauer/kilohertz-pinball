//! The pinball material set and its parameter table.
//!
//! Every material is one parameter set of a single shading model (see
//! [`MaterialParams`]); the shader never branches on a material name.

/// The pinball materials.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MaterialKind {
    /// `pbr_chrome_steel`: polished steel ball (metal, near-mirror).
    ChromeSteel,
    /// `pbr_ceramic_pearl`: white ceramic ball (glossy dielectric with a
    /// soft clear coat).
    CeramicPearl,
    /// `pbr_uv_emissive`: fluorescent ball that glows with the GI tint.
    UvEmissive,
    /// `pbr_playfield_wood`: printed wood under a lacquer clear coat.
    PlayfieldWood,
    /// `pbr_light_insert`: translucent insert plastic lit from below
    /// (wrapped diffuse plus lamp-driven emission).
    LightInsert,
    /// `pbr_clear_acrylic`: clear plastic, drawn blended after the opaque
    /// pass.
    ClearAcrylic,
    /// `pbr_painted_wood`: wood under matte-to-satin paint (cabinet sides,
    /// painted apron and lockdown wood): a plain rough dielectric with no
    /// lacquer coat, so it has no sharp highlight (#95 KP-015).
    PaintedWood,
    /// `pbr_powder_coat`: a metal part under a powder coat (brackets, rails,
    /// legs): the visible surface is the paint, a satin dielectric, not the
    /// metal (#95 KP-015).
    PowderCoatMetal,
    /// `pbr_brushed_steel`: steel with a brushed or satin finish (guides,
    /// wireforms, lockdown bar): metal with a broader, dimmer highlight than
    /// [`MaterialKind::ChromeSteel`] (#95 KP-015).
    BrushedSteel,
    /// `pbr_glass`: the playfield glass and other clear glass panes: nearly
    /// all light passes, only Fresnel reflections show; drawn blended after
    /// the opaque pass (#95 KP-015).
    Glass,
    /// `pbr_rubber`: rubber rings, bands and flipper rubbers: a rough
    /// dielectric with a weak specular lobe and no clear coat (#95 KP-015).
    Rubber,
    /// `pbr_plastic`: opaque moulded or printed plastic (posts, caps,
    /// playfield plastics): a soft semi-gloss dielectric with a little
    /// diffuse wrap (#95 KP-015).
    Plastic,
    /// `pbr_lens`: a translucent coloured lens over a lamp (lamp lenses,
    /// flasher domes): partly transmissive, lit by its lamp like
    /// [`MaterialKind::LightInsert`]; drawn blended after the opaque pass
    /// (#95 KP-015).
    Lens,
}

impl MaterialKind {
    /// Every material, in declaration order (the six 5.1 kinds, then the
    /// seven kinds of #95 KP-015).
    pub const ALL: [MaterialKind; 13] = [
        MaterialKind::ChromeSteel,
        MaterialKind::CeramicPearl,
        MaterialKind::UvEmissive,
        MaterialKind::PlayfieldWood,
        MaterialKind::LightInsert,
        MaterialKind::ClearAcrylic,
        MaterialKind::PaintedWood,
        MaterialKind::PowderCoatMetal,
        MaterialKind::BrushedSteel,
        MaterialKind::Glass,
        MaterialKind::Rubber,
        MaterialKind::Plastic,
        MaterialKind::Lens,
    ];

    /// The material for a shader name (`pbr_chrome_steel`, … as in ball
    /// profiles and glTF material names); `None` for any other string
    /// (matching is exact).
    pub fn from_shader_name(name: &str) -> Option<MaterialKind> {
        MaterialKind::ALL
            .into_iter()
            .find(|k| k.shader_name() == name)
    }

    /// The shader name.
    pub const fn shader_name(self) -> &'static str {
        match self {
            MaterialKind::ChromeSteel => "pbr_chrome_steel",
            MaterialKind::CeramicPearl => "pbr_ceramic_pearl",
            MaterialKind::UvEmissive => "pbr_uv_emissive",
            MaterialKind::PlayfieldWood => "pbr_playfield_wood",
            MaterialKind::LightInsert => "pbr_light_insert",
            MaterialKind::ClearAcrylic => "pbr_clear_acrylic",
            MaterialKind::PaintedWood => "pbr_painted_wood",
            MaterialKind::PowderCoatMetal => "pbr_powder_coat",
            MaterialKind::BrushedSteel => "pbr_brushed_steel",
            MaterialKind::Glass => "pbr_glass",
            MaterialKind::Rubber => "pbr_rubber",
            MaterialKind::Plastic => "pbr_plastic",
            MaterialKind::Lens => "pbr_lens",
        }
    }

    /// `true` for materials drawn in the blended (transparent) pass:
    /// [`MaterialKind::ClearAcrylic`], [`MaterialKind::Glass`] and
    /// [`MaterialKind::Lens`].
    pub const fn is_transparent(self) -> bool {
        matches!(
            self,
            MaterialKind::ClearAcrylic | MaterialKind::Glass | MaterialKind::Lens
        )
    }

    /// The default parameters of this material.
    ///
    /// The kinds of #95 KP-015 take their colour from the part: their base
    /// colour is neutral (white, or a steel grey for the metal), and the
    /// glTF base-colour factor of the part's library entry multiplies it
    /// ([`MaterialParams::from_gltf_factors`]). Their values and the
    /// physical reason for each:
    ///
    /// * [`PaintedWood`](MaterialKind::PaintedWood): metallic 0, roughness
    ///   0.6 (matte-to-satin paint scatters the highlight), F0 0.04, no clear
    ///   coat (paint, not lacquer), no transmission.
    /// * [`PowderCoatMetal`](MaterialKind::PowderCoatMetal): metallic 0 (the
    ///   powder coat is a dielectric polymer film that hides the metal),
    ///   roughness 0.55 (satin), F0 0.04, no clear coat.
    /// * [`BrushedSteel`](MaterialKind::BrushedSteel): metallic 1, steel
    ///   grey reflectance, roughness 0.4 (the brushing grooves spread the
    ///   highlight; chrome is 0.06), no clear coat. Anisotropy is not
    ///   modelled.
    /// * [`Glass`](MaterialKind::Glass): metallic 0, near-white base,
    ///   roughness 0.02 (polished float glass), F0 0.04 (n ≈ 1.5),
    ///   transmission 0.99 (clear glass absorbs about 1 % over a pane).
    /// * [`Rubber`](MaterialKind::Rubber): metallic 0, roughness 0.9 (a
    ///   matte surface, its gloss dulled by the filler bloom of moulded
    ///   rubber), specular 0.3 (F0 0.012: a weak, broad sheen, so even a dark
    ///   rubber shows no highlight much brighter than its diffuse), no clear
    ///   coat (no lacquer peak), no transmission.
    /// * [`Plastic`](MaterialKind::Plastic): metallic 0, roughness 0.35
    ///   (moulded semi-gloss), F0 0.04, no clear coat, subsurface 0.15
    ///   (thin pigmented plastic lets a little light past the terminator).
    /// * [`Lens`](MaterialKind::Lens): metallic 0, roughness 0.1 (moulded
    ///   lens), transmission 0.7 (a tinted lens passes most light), subsurface
    ///   0.5 (it scatters its lamp's light), lamp emission 4 (as
    ///   [`LightInsert`](MaterialKind::LightInsert): it glows with its lamp).
    pub const fn params(self) -> MaterialParams {
        let p = MaterialParams::DEFAULT;
        match self {
            MaterialKind::ChromeSteel => MaterialParams {
                base_color: [0.95, 0.94, 0.92, 1.0],
                metallic: 1.0,
                roughness: 0.06,
                ..p
            },
            MaterialKind::CeramicPearl => MaterialParams {
                base_color: [0.86, 0.85, 0.82, 1.0],
                roughness: 0.4,
                clearcoat: 0.6,
                clearcoat_roughness: 0.18,
                ..p
            },
            MaterialKind::UvEmissive => MaterialParams {
                base_color: [0.02, 0.02, 0.025, 1.0],
                roughness: 0.45,
                gi_emissive: 1.5,
                ..p
            },
            MaterialKind::PlayfieldWood => MaterialParams {
                base_color: [0.42, 0.25, 0.12, 1.0],
                roughness: 0.75,
                clearcoat: 1.0,
                clearcoat_roughness: 0.06,
                ..p
            },
            MaterialKind::LightInsert => MaterialParams {
                base_color: [0.95, 0.75, 0.45, 1.0],
                roughness: 0.2,
                subsurface: 0.6,
                lamp_emissive: 4.0,
                ..p
            },
            MaterialKind::ClearAcrylic => MaterialParams {
                base_color: [0.97, 0.98, 1.0, 1.0],
                roughness: 0.05,
                transmission: 0.98,
                ..p
            },
            MaterialKind::PaintedWood => MaterialParams {
                roughness: 0.6,
                ..p
            },
            MaterialKind::PowderCoatMetal => MaterialParams {
                roughness: 0.55,
                ..p
            },
            MaterialKind::BrushedSteel => MaterialParams {
                base_color: [0.90, 0.90, 0.91, 1.0],
                metallic: 1.0,
                roughness: 0.4,
                ..p
            },
            MaterialKind::Glass => MaterialParams {
                base_color: [0.99, 0.99, 1.0, 1.0],
                roughness: 0.02,
                transmission: 0.99,
                ..p
            },
            MaterialKind::Rubber => MaterialParams {
                roughness: 0.9,
                specular: 0.3,
                ..p
            },
            MaterialKind::Plastic => MaterialParams {
                roughness: 0.35,
                subsurface: 0.15,
                ..p
            },
            MaterialKind::Lens => MaterialParams {
                roughness: 0.1,
                transmission: 0.7,
                subsurface: 0.5,
                lamp_emissive: 4.0,
                ..p
            },
        }
    }
}

/// Parameters of the shading model (metallic-roughness Cook-Torrance GGX +
/// Lambert, an optional clear-coat lobe, wrapped diffuse for subsurface
/// scattering, blended transmission and two emission terms). The layout is
/// the GPU layout (four `vec4<f32>`).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MaterialParams {
    /// Linear RGB albedo / metal reflectance. Alpha is 1 except on a ball
    /// sinking into a cup (see [`super::DrawItem::set_ball_exposure`]).
    pub base_color: [f32; 4],
    /// Constant emitted radiance (linear RGB, e.g. the glTF emissive
    /// factor).
    pub emissive: [f32; 3],
    /// Metalness `0..=1`.
    pub metallic: f32,
    /// Perceptual roughness `0..=1` (clamped to 0.03 in the shader).
    pub roughness: f32,
    /// Dielectric specular scale: F0 = 0.04 · `specular` (0 turns the
    /// specular lobe of a dielectric off: a pure Lambert material).
    pub specular: f32,
    /// Clear-coat layer strength `0..=1` (F0 0.04).
    pub clearcoat: f32,
    /// Clear-coat perceptual roughness.
    pub clearcoat_roughness: f32,
    /// Fraction of light transmitted through the surface `0..=1` (blended
    /// materials; the diffuse lobe is scaled by `1 − transmission`).
    pub transmission: f32,
    /// Diffuse wrap `0..=1`: light reaches past the terminator as in thin
    /// translucent plastic (0 = Lambert).
    pub subsurface: f32,
    /// Emission per unit of GI tint: adds `gi.rgb · gi.a · gi_emissive`.
    pub gi_emissive: f32,
    /// Emission at full lamp level: adds `base_color · lamp_emissive ·
    /// emission` (`emission` is the per-draw warmed-up lamp level).
    pub lamp_emissive: f32,
}

impl MaterialParams {
    /// A plain white dielectric (roughness 0.5, F0 0.04).
    pub const DEFAULT: MaterialParams = MaterialParams {
        base_color: [1.0, 1.0, 1.0, 1.0],
        emissive: [0.0; 3],
        metallic: 0.0,
        roughness: 0.5,
        specular: 1.0,
        clearcoat: 0.0,
        clearcoat_roughness: 0.1,
        transmission: 0.0,
        subsurface: 0.0,
        gi_emissive: 0.0,
        lamp_emissive: 0.0,
    };

    /// A pure Lambert material of albedo `albedo` (no specular lobe).
    pub const fn lambert(albedo: [f32; 3]) -> MaterialParams {
        MaterialParams {
            base_color: [albedo[0], albedo[1], albedo[2], 1.0],
            specular: 0.0,
            roughness: 1.0,
            ..MaterialParams::DEFAULT
        }
    }

    /// The parameters of `kind` with glTF metallic-roughness factors applied:
    /// `base_color` multiplies the material's albedo, `emissive` is added,
    /// and `metallic` / `roughness` replace the table values when given.
    pub fn from_gltf_factors(
        kind: MaterialKind,
        base_color: [f32; 4],
        metallic: Option<f32>,
        roughness: Option<f32>,
        emissive: [f32; 3],
    ) -> MaterialParams {
        let mut p = kind.params();
        for (c, f) in p.base_color.iter_mut().zip(base_color) {
            *c *= finite_or(f, 1.0).max(0.0);
        }
        for (e, f) in p.emissive.iter_mut().zip(emissive) {
            *e += finite_or(f, 0.0).max(0.0);
        }
        if let Some(m) = metallic {
            p.metallic = finite_or(m, p.metallic).clamp(0.0, 1.0);
        }
        if let Some(r) = roughness {
            p.roughness = finite_or(r, p.roughness).clamp(0.0, 1.0);
        }
        p
    }
}

impl Default for MaterialParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

fn finite_or(x: f32, or: f32) -> f32 {
    if x.is_finite() { x } else { or }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for k in MaterialKind::ALL {
            assert_eq!(MaterialKind::from_shader_name(k.shader_name()), Some(k));
        }
        assert_eq!(MaterialKind::from_shader_name("PBR_CHROME_STEEL"), None);
        assert_eq!(MaterialKind::from_shader_name(""), None);
        assert!(MaterialKind::ClearAcrylic.is_transparent());
        assert!(!MaterialKind::ChromeSteel.is_transparent());
        assert_eq!(core::mem::size_of::<MaterialParams>(), 64);
        assert_eq!(MaterialParams::default(), MaterialParams::DEFAULT);
    }

    #[test]
    fn gltf_factors() {
        let p = MaterialParams::from_gltf_factors(
            MaterialKind::PlayfieldWood,
            [0.5, f32::NAN, 1.0, 1.0],
            Some(2.0),
            Some(f32::NAN),
            [0.1, -1.0, 0.0],
        );
        let w = MaterialKind::PlayfieldWood.params();
        assert_eq!(p.base_color[0], w.base_color[0] * 0.5);
        assert_eq!(p.base_color[1], w.base_color[1]);
        assert_eq!(p.metallic, 1.0);
        assert_eq!(p.roughness, w.roughness);
        assert_eq!(p.emissive, [0.1, 0.0, 0.0]);
        let l = MaterialParams::lambert([0.5; 3]);
        assert_eq!(l.specular, 0.0);
    }

    /// The 13 kinds in `ALL` order (REQ-VIS-004, #95 KP-015).
    const KINDS_KP015: [(MaterialKind, &str); 13] = [
        (MaterialKind::ChromeSteel, "pbr_chrome_steel"),
        (MaterialKind::CeramicPearl, "pbr_ceramic_pearl"),
        (MaterialKind::UvEmissive, "pbr_uv_emissive"),
        (MaterialKind::PlayfieldWood, "pbr_playfield_wood"),
        (MaterialKind::LightInsert, "pbr_light_insert"),
        (MaterialKind::ClearAcrylic, "pbr_clear_acrylic"),
        (MaterialKind::PaintedWood, "pbr_painted_wood"),
        (MaterialKind::PowderCoatMetal, "pbr_powder_coat"),
        (MaterialKind::BrushedSteel, "pbr_brushed_steel"),
        (MaterialKind::Glass, "pbr_glass"),
        (MaterialKind::Rubber, "pbr_rubber"),
        (MaterialKind::Plastic, "pbr_plastic"),
        (MaterialKind::Lens, "pbr_lens"),
    ];

    /// REQ-VIS-004 (#95 KP-015): `ALL` order, exact shader names (round
    /// trip, exact matching) and the blended kinds.
    #[test]
    fn req_vis_004_kp015_all_names_and_transparency() {
        assert_eq!(MaterialKind::ALL.len(), 13);
        for (i, (k, name)) in KINDS_KP015.iter().enumerate() {
            assert_eq!(MaterialKind::ALL[i], *k);
            assert_eq!(k.shader_name(), *name);
            assert_eq!(MaterialKind::from_shader_name(name), Some(*k));
            // Exact match only: no prefix, suffix or case folding.
            assert_eq!(
                MaterialKind::from_shader_name(&name[..name.len() - 1]),
                None
            );
            assert_eq!(MaterialKind::from_shader_name(&format!("{name}_x")), None);
            assert_eq!(MaterialKind::from_shader_name(&name.to_uppercase()), None);
            let blended = matches!(
                k,
                MaterialKind::ClearAcrylic | MaterialKind::Glass | MaterialKind::Lens
            );
            assert_eq!(k.is_transparent(), blended, "{k:?}");
        }
        assert_eq!(MaterialKind::from_shader_name("pbr_"), None);
        assert_eq!(
            MaterialKind::from_shader_name("pbr_powder_coat_metal"),
            None
        );
    }

    /// REQ-VIS-004 (#95 KP-015): the six 5.1 kinds keep their parameters
    /// bit for bit.
    #[test]
    fn req_vis_004_kp015_old_kinds_unchanged() {
        let p = MaterialParams::DEFAULT;
        let expected = [
            MaterialParams {
                base_color: [0.95, 0.94, 0.92, 1.0],
                metallic: 1.0,
                roughness: 0.06,
                ..p
            },
            MaterialParams {
                base_color: [0.86, 0.85, 0.82, 1.0],
                roughness: 0.4,
                clearcoat: 0.6,
                clearcoat_roughness: 0.18,
                ..p
            },
            MaterialParams {
                base_color: [0.02, 0.02, 0.025, 1.0],
                roughness: 0.45,
                gi_emissive: 1.5,
                ..p
            },
            MaterialParams {
                base_color: [0.42, 0.25, 0.12, 1.0],
                roughness: 0.75,
                clearcoat: 1.0,
                clearcoat_roughness: 0.06,
                ..p
            },
            MaterialParams {
                base_color: [0.95, 0.75, 0.45, 1.0],
                roughness: 0.2,
                subsurface: 0.6,
                lamp_emissive: 4.0,
                ..p
            },
            MaterialParams {
                base_color: [0.97, 0.98, 1.0, 1.0],
                roughness: 0.05,
                transmission: 0.98,
                ..p
            },
        ];
        for (k, e) in MaterialKind::ALL[..6].iter().zip(expected) {
            assert_eq!(
                bytemuck::bytes_of(&k.params()),
                bytemuck::bytes_of(&e),
                "{k:?}"
            );
        }
    }

    /// REQ-VIS-004 (#95 KP-015): every constraint of the brief's item 2 on
    /// the seven new kinds.
    #[test]
    fn req_vis_004_kp015_new_kind_constraints() {
        let pw = MaterialKind::PaintedWood.params();
        assert_eq!(pw.metallic, 0.0);
        assert_eq!(pw.clearcoat, 0.0);
        assert!((0.4..=0.8).contains(&pw.roughness));
        assert_eq!(pw.transmission, 0.0);

        let pc = MaterialKind::PowderCoatMetal.params();
        assert!(pc.metallic < 0.5);
        assert_eq!(pc.clearcoat, 0.0);
        assert!((0.4..=0.7).contains(&pc.roughness));
        assert_eq!(pc.transmission, 0.0);

        let bs = MaterialKind::BrushedSteel.params();
        assert_eq!(bs.metallic, 1.0);
        assert_eq!(bs.clearcoat, 0.0);
        assert!(bs.roughness > MaterialKind::ChromeSteel.params().roughness);
        assert!((0.3..=0.5).contains(&bs.roughness));
        assert_eq!(bs.transmission, 0.0);

        let g = MaterialKind::Glass.params();
        assert_eq!(g.metallic, 0.0);
        assert!(g.transmission >= 0.95);
        assert!(g.roughness <= 0.05);
        assert!(g.base_color[..3].iter().all(|c| *c >= 0.95));

        let r = MaterialKind::Rubber.params();
        assert_eq!(r.metallic, 0.0);
        assert_eq!(r.clearcoat, 0.0);
        assert!(r.specular <= 0.5);
        assert!(r.roughness >= 0.8);
        assert_eq!(r.transmission, 0.0);

        let pl = MaterialKind::Plastic.params();
        assert_eq!(pl.metallic, 0.0);
        assert!(pl.clearcoat <= 0.2);
        assert!((0.2..=0.5).contains(&pl.roughness));
        assert_eq!(pl.transmission, 0.0);
        assert!(pl.subsurface <= 0.3);

        let l = MaterialKind::Lens.params();
        assert_eq!(l.metallic, 0.0);
        assert!((0.5..=0.9).contains(&l.transmission));
        assert!(l.lamp_emissive > 0.0);
        assert!(l.roughness <= 0.2);
    }

    /// REQ-VIS-004 (#95 KP-015): every kind's parameters are finite and in
    /// range, and the 64-byte GPU layout round-trips through `Pod`.
    #[test]
    fn req_vis_004_kp015_params_pod_valid() {
        assert_eq!(core::mem::size_of::<MaterialParams>(), 64);
        for k in MaterialKind::ALL {
            let p = k.params();
            let back: MaterialParams = bytemuck::pod_read_unaligned(bytemuck::bytes_of(&p));
            assert_eq!(back, p);
            let floats: &[f32; 16] = bytemuck::cast_ref(&p);
            assert!(floats.iter().all(|f| f.is_finite()), "{k:?}");
            let unit = [
                p.metallic,
                p.roughness,
                p.clearcoat,
                p.clearcoat_roughness,
                p.transmission,
                p.subsurface,
            ];
            assert!(unit.iter().all(|v| (0.0..=1.0).contains(v)), "{k:?}");
            assert!(
                p.base_color.iter().all(|v| (0.0..=1.0).contains(v)),
                "{k:?}"
            );
            assert!(p.emissive.iter().all(|v| *v >= 0.0), "{k:?}");
            assert!((0.0..=1.0).contains(&p.specular), "{k:?}");
            assert!(p.gi_emissive >= 0.0 && p.lamp_emissive >= 0.0, "{k:?}");
        }
    }

    proptest::proptest! {
        /// REQ-VIS-004 (#95 KP-015): `from_gltf_factors` clamps any input
        /// (NaN, ±inf, out of range) for every kind, the new ones included.
        #[test]
        fn req_vis_004_kp015_gltf_factors_clamp(
            k in 0usize..13,
            base in proptest::array::uniform4(proptest::num::f32::ANY),
            m in proptest::option::of(proptest::num::f32::ANY),
            r in proptest::option::of(proptest::num::f32::ANY),
            e in proptest::array::uniform3(proptest::num::f32::ANY),
        ) {
            let kind = MaterialKind::ALL[k];
            let p = MaterialParams::from_gltf_factors(kind, base, m, r, e);
            proptest::prop_assert!((0.0..=1.0).contains(&p.metallic));
            proptest::prop_assert!((0.0..=1.0).contains(&p.roughness));
            proptest::prop_assert!(p.base_color.iter().all(|c| !c.is_nan() && *c >= 0.0));
            proptest::prop_assert!(p.emissive.iter().all(|c| !c.is_nan() && *c >= 0.0));
            let d = kind.params();
            proptest::prop_assert_eq!(p.transmission, d.transmission);
            proptest::prop_assert_eq!(p.clearcoat, d.clearcoat);
            proptest::prop_assert_eq!(p.lamp_emissive, d.lamp_emissive);
        }
    }
}
