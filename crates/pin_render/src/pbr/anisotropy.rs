//! Anisotropic filtering of the material textures (KP-234).
//!
//! The material samplers (base colour, emissive, normal,
//! metallic-roughness, occlusion; both wrap modes) filter trilinearly; with
//! an anisotropy level above 1 they also take up to that many samples along
//! the footprint's long axis, which keeps textures sharp on surfaces seen at
//! a grazing angle, such as the playfield. The level is one of
//! [`ANISOTROPY_LEVELS`] (1 = off, the default, identical to the sampler
//! before this setting existed). wgpu accepts every level on every adapter
//! (an adapter without anisotropic filtering samples as with level 1), so
//! the setting never has a disabled state. Other samplers (shadows,
//! reflections, post processing, displays) are not affected. In the WebGL2
//! browser build (feature `webgl`) a change applies to material textures
//! created afterwards only: that build keeps no per-material sources to
//! rebuild existing bind groups from (download size budget).

use super::PbrRenderer;

/// The anisotropy levels a material sampler can use, ascending.
pub const ANISOTROPY_LEVELS: [u16; 5] = [1, 2, 4, 8, 16];

/// The largest level in [`ANISOTROPY_LEVELS`] that is at most `level`: 0
/// gives 1, anything above 16 gives 16.
pub fn snap_anisotropy(level: u32) -> u16 {
    ANISOTROPY_LEVELS
        .iter()
        .rev()
        .copied()
        .find(|&l| u32::from(l) <= level)
        .unwrap_or(1)
}

impl PbrRenderer {
    /// Sets the anisotropy level of the material samplers to
    /// [`snap_anisotropy`]`(level)` and returns it. Applies live: the
    /// samplers and every existing material's group 3 are recreated (no
    /// texture is re-uploaded, no render target rebuilt), and material
    /// textures created later use it too (in the WebGL2 build only those:
    /// that build keeps no per-material sources to rebuild existing bind
    /// groups from, for its download size budget). The same level is a
    /// no-op.
    pub fn set_anisotropy(&mut self, level: u32) -> u16 {
        let level = snap_anisotropy(level);
        if level != self.textures.anisotropy {
            self.textures.set_anisotropy(&self.device, level);
            self.rebuild_material_groups();
        }
        level
    }

    /// The anisotropy level of the material samplers (default 1).
    pub fn anisotropy(&self) -> u16 {
        self.textures.anisotropy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Requirement 4 (KP-234): snapping examples (0 → 1, between levels
    /// down, above 16 → 16).
    #[test]
    fn snap_anisotropy_examples() {
        let cases = [
            (0, 1),
            (1, 1),
            (2, 2),
            (3, 2),
            (4, 4),
            (7, 4),
            (8, 8),
            (15, 8),
            (16, 16),
            (17, 16),
            (u32::MAX, 16),
        ];
        for (input, want) in cases {
            assert_eq!(snap_anisotropy(input), want, "snap_anisotropy({input})");
        }
        assert_eq!(ANISOTROPY_LEVELS, [1, 2, 4, 8, 16]);
    }

    proptest! {
        /// Requirement 4 (KP-234): the result is a level, at most the input
        /// (except input 0), the largest such level, and monotone.
        #[test]
        fn snap_anisotropy_properties(a in any::<u32>(), b in any::<u32>()) {
            let s = snap_anisotropy(a);
            prop_assert!(ANISOTROPY_LEVELS.contains(&s));
            if a > 0 {
                prop_assert!(u32::from(s) <= a);
            } else {
                prop_assert_eq!(s, 1);
            }
            prop_assert!(ANISOTROPY_LEVELS
                .iter()
                .all(|&l| u32::from(l) <= u32::from(s) || u32::from(l) > a));
            let (lo, hi) = (a.min(b), a.max(b));
            prop_assert!(snap_anisotropy(lo) <= snap_anisotropy(hi));
        }
    }
}
