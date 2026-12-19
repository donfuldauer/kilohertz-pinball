//! `pin_assetgen`: Code-generated, licence-clean placeholder sounds, fonts and
//! art (Subphase 4.6, D32: no table depends on third-party files).
//!
//! [`generate_kit`] writes the whole kit for one table into a bundle
//! directory and records it in `<out_dir>/assets.toml` ([`MANIFEST_FILE`]):
//! stable id → bundle path, kind, generator version and SHA-256. A table's
//! `table.toml` / `backglass.toml` refer to these paths (and rules to the
//! ids), so real assets later replace placeholders file by file without
//! touching rules or TOML.
//!
//! # Stable ids and files
//!
//! | kind | ids | file |
//! |---|---|---|
//! | [`AssetKind::Sound`] | [`sounds::SFX_IDS`] | `audio/<id>.wav` |
//! | [`AssetKind::Music`] | [`sounds::MUSIC_ID`] (`music_main`) | `audio/music_main.wav` |
//! | [`AssetKind::Motif`] | [`sounds::MOTIF_IDS`] (`callout_*`) | `audio/<id>.wav` |
//! | [`AssetKind::Font`] | `font_dmd_5x7`, `font_dmd_8x16` | `fonts/dmd_5x7.png`, `fonts/dmd_8x16.png` (glyph sheets) |
//! | [`AssetKind::Image`] | `img_backglass_base`, `img_backglass_logo`, `img_backglass_logo_mask` | `backglass/base.png`, `backglass/logo.png`, `backglass/logo_mask.png` (the A.2 layer layout) |
//! | [`AssetKind::Image`] | `img_playfield` | `art/playfield.png` (generic art; [`generate_kit_for_layout`] draws it from the table's layout) |
//! | [`AssetKind::Image`] | `img_insert_<name>` for [`art::INSERT_LABELS`] | `art/inserts/<name>.png` |
//! | [`AssetKind::Image`] | `img_cabinet_side_left`, `img_cabinet_side_right`, `img_cabinet_front`, `img_cabinet_coin_door`, `img_cabinet_blade_left`, `img_cabinet_blade_right` | `art/cabinet/side_left.png`, `side_right.png`, `front.png`, `coin_door.png`, `blade_left.png`, `blade_right.png` |
//! | [`AssetKind::Image`] | `img_backbox_side_left`, `img_backbox_side_right`, `img_backbox_speaker_panel` | `art/backbox/side_left.png`, `side_right.png`, `speaker_panel.png` |
//! | [`AssetKind::Image`] | `img_apron_score`, `img_apron_instructions` | `art/apron/score.png`, `art/apron/instructions.png` |
//!
//! The cabinet, backbox and apron images ([`art::CABINET_ART`], in that
//! manifest order after the insert labels) are [`art::cabinet_art`] of the
//! [`KIT_CABINET_PRESET`] cabinet and the table theme (REQ-CAB-002, D32).
//!
//! Sound effects, motifs and font sheets are the same for every table; the
//! music loop and all images depend on the [`TableMeta`] (title, palette,
//! seed). The kit provides no `[[scenes]]` files: the DMD scene format belongs
//! to Subphase 5.3, which renders text with [`fonts`].
//!
//! # Determinism
//!
//! Generation uses the kit's own PCG ([`rng::Pcg32`]) seeded from
//! [`meta_seed`], integer drawing, `f64` synthesis in a fixed order with
//! `libm` for transcendental functions (no FMA, no time, no thread RNG, no
//! hash-map iteration), 16-bit WAV through `hound` and a fixed-setting PNG
//! encoder ([`art::png`]). The same inputs give byte-identical files on every
//! OS.

pub mod art;
pub mod cli;
pub mod fonts;
pub mod media;
pub mod rng;
mod sha256;
pub mod sounds;

use std::path::Path;

use serde::{Deserialize, Serialize};

pub use sha256::{sha256, sha256_hex};

/// Version of the generators; recorded per manifest entry. Bump when any
/// generator's output changes.
pub const GENERATOR_VERSION: u32 = 1;

/// The cabinet preset whose geometry sizes the kit's cabinet art
/// ([`art::CABINET_ART`]).
pub const KIT_CABINET_PRESET: &str = "classic_standard";

/// Name of the manifest written into the bundle directory.
pub const MANIFEST_FILE: &str = "assets.toml";

/// Version of the `assets.toml` format.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Table metadata the kit is derived from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableMeta {
    /// Table title (any Unicode; drawn upper-cased, non-ASCII as the font's
    /// fallback box).
    pub title: String,
    /// Palette, as in `table.toml` `meta.palette` (empty: a default palette).
    pub palette: Vec<[u8; 3]>,
    /// Extra seed, so tables with the same title and palette can differ.
    pub seed: u64,
}

/// What a kit entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    /// A sound effect (bus `sfx`).
    Sound,
    /// The music loop (bus `music`).
    Music,
    /// A tone motif in place of a spoken callout (bus `callout`).
    Motif,
    /// A bitmap font sheet.
    Font,
    /// A PNG image.
    Image,
}

/// One generated file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KitEntry {
    /// Stable id.
    pub id: String,
    /// Bundle-relative path with `/` separators.
    pub path: String,
    /// Kind.
    pub kind: AssetKind,
    /// Lowercase hex SHA-256 of the file ([`sha256_hex`]).
    pub sha256_or_hash: String,
}

/// The kit's manifest (`assets.toml`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct KitManifest {
    /// Every generated file, in generation order.
    pub entries: Vec<KitEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    schema_version: u32,
    generator: String,
    generator_version: u32,
    table: ManifestTable,
    #[serde(default)]
    entries: Vec<ManifestEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestTable {
    title: String,
    palette: Vec<String>,
    /// Decimal string: TOML integers cannot hold every `u64`.
    seed: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    id: String,
    path: String,
    kind: AssetKind,
    generator_version: u32,
    sha256_or_hash: String,
}

impl KitManifest {
    /// The entry with stable id `id`.
    pub fn get(&self, id: &str) -> Option<&KitEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// `[[sounds]]` definitions for every sound entry (sound effects on bus
    /// `sfx`, music on `music`, motifs on `callout`), ready to put into a
    /// `table.toml`.
    pub fn sound_defs(&self) -> Vec<pin_core::schema::table::SoundDef> {
        use pin_core::schema::table::{SoundBus, SoundDef};
        self.entries
            .iter()
            .filter_map(|e| {
                let bus = match e.kind {
                    AssetKind::Sound => SoundBus::Sfx,
                    AssetKind::Music => SoundBus::Music,
                    AssetKind::Motif => SoundBus::Callout,
                    AssetKind::Font | AssetKind::Image => return None,
                };
                Some(SoundDef {
                    id: e.id.clone(),
                    file: e.path.clone(),
                    bus,
                })
            })
            .collect()
    }

    /// The manifest as written to `assets.toml` for `meta`.
    pub fn to_toml(&self, meta: &TableMeta) -> String {
        let file = ManifestFile {
            schema_version: MANIFEST_SCHEMA_VERSION,
            generator: "pin_assetgen".into(),
            generator_version: GENERATOR_VERSION,
            table: ManifestTable {
                title: meta.title.clone(),
                palette: meta
                    .palette
                    .iter()
                    .map(|c| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
                    .collect(),
                seed: meta.seed.to_string(),
            },
            entries: self
                .entries
                .iter()
                .map(|e| ManifestEntry {
                    id: e.id.clone(),
                    path: e.path.clone(),
                    kind: e.kind,
                    generator_version: GENERATOR_VERSION,
                    sha256_or_hash: e.sha256_or_hash.clone(),
                })
                .collect(),
        };
        // Plain data with string keys: serialisation cannot fail.
        toml::to_string(&file).unwrap_or_default()
    }

    /// Parses an `assets.toml`. Never panics; unknown keys, a different
    /// schema version, duplicate ids and paths that are absolute, empty or
    /// contain `..` / `\` are errors.
    pub fn from_toml(text: &str) -> Result<KitManifest, String> {
        let file: ManifestFile = toml::from_str(text).map_err(|e| e.to_string())?;
        if file.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(format!(
                "unsupported assets.toml schema_version {}",
                file.schema_version
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut entries = Vec::with_capacity(file.entries.len());
        for e in file.entries {
            if !seen.insert(e.id.clone()) {
                return Err(format!("duplicate asset id {:?}", e.id));
            }
            if !is_bundle_path(&e.path) {
                return Err(format!("invalid bundle path {:?} for {:?}", e.path, e.id));
            }
            entries.push(KitEntry {
                id: e.id,
                path: e.path,
                kind: e.kind,
                sha256_or_hash: e.sha256_or_hash,
            });
        }
        Ok(KitManifest { entries })
    }

    /// Reads and parses `<dir>/assets.toml`.
    pub fn read(dir: &Path) -> std::io::Result<KitManifest> {
        let text = std::fs::read_to_string(dir.join(MANIFEST_FILE))?;
        KitManifest::from_toml(&text)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

/// A relative, `/`-separated path without empty, `.` or `..` components.
fn is_bundle_path(p: &str) -> bool {
    !p.is_empty()
        && !p.contains('\\')
        && !p.contains(':')
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// The 64-bit seed every metadata-dependent generator starts from: FNV-1a over
/// the length-prefixed title bytes, palette bytes and seed, finished with
/// SplitMix64.
pub fn meta_seed(meta: &TableMeta) -> u64 {
    use rng::{FNV_OFFSET, fnv1a, mix64};
    let mut h = fnv1a(FNV_OFFSET, &(meta.title.len() as u64).to_le_bytes());
    h = fnv1a(h, meta.title.as_bytes());
    h = fnv1a(h, &(meta.palette.len() as u64).to_le_bytes());
    for c in &meta.palette {
        h = fnv1a(h, c);
    }
    h = fnv1a(h, &meta.seed.to_le_bytes());
    mix64(h)
}

/// Every stable id the kit provides, in manifest order.
pub fn stable_ids() -> Vec<String> {
    plan().into_iter().map(|p| p.id).collect()
}

/// What to generate for one entry.
enum Source {
    Sfx(&'static str),
    Music,
    Motif(&'static str),
    FontSheet(&'static fonts::BitmapFont),
    BackglassBase,
    BackglassLogo,
    BackglassLogoMask,
    Playfield,
    /// The playfield art drawn from a layout ([`generate_kit_for_layout`]).
    PlayfieldLayout,
    Insert(&'static str),
    /// A cabinet, backbox or apron surface ([`art::CABINET_ART`] id).
    Cabinet(&'static str),
}

/// The table a layout-driven kit draws its playfield art from.
type LayoutSource<'a> = (
    &'a pin_core::schema::LayoutManifest,
    &'a pin_core::schema::table::TableManifest,
);

struct Planned {
    id: String,
    path: String,
    kind: AssetKind,
    source: Source,
}

fn plan() -> Vec<Planned> {
    let mut v = Vec::new();
    let mut push = |id: String, path: String, kind, source| {
        v.push(Planned {
            id,
            path,
            kind,
            source,
        })
    };
    for &id in sounds::SFX_IDS {
        push(
            id.into(),
            format!("audio/{id}.wav"),
            AssetKind::Sound,
            Source::Sfx(id),
        );
    }
    push(
        sounds::MUSIC_ID.into(),
        format!("audio/{}.wav", sounds::MUSIC_ID),
        AssetKind::Music,
        Source::Music,
    );
    for &id in sounds::MOTIF_IDS {
        push(
            id.into(),
            format!("audio/{id}.wav"),
            AssetKind::Motif,
            Source::Motif(id),
        );
    }
    for font in [fonts::FONT_5X7, fonts::FONT_8X16] {
        let n = font.name();
        push(
            format!("font_dmd_{n}"),
            format!("fonts/dmd_{n}.png"),
            AssetKind::Font,
            Source::FontSheet(font),
        );
    }
    let img = AssetKind::Image;
    push(
        "img_backglass_base".into(),
        "backglass/base.png".into(),
        img,
        Source::BackglassBase,
    );
    push(
        "img_backglass_logo".into(),
        "backglass/logo.png".into(),
        img,
        Source::BackglassLogo,
    );
    push(
        "img_backglass_logo_mask".into(),
        "backglass/logo_mask.png".into(),
        img,
        Source::BackglassLogoMask,
    );
    push(
        "img_playfield".into(),
        "art/playfield.png".into(),
        img,
        Source::Playfield,
    );
    for &(name, text) in art::INSERT_LABELS {
        push(
            format!("img_insert_{name}"),
            format!("art/inserts/{name}.png"),
            img,
            Source::Insert(text),
        );
    }
    for &(id, path) in art::CABINET_ART {
        push(id.into(), path.into(), img, Source::Cabinet(id));
    }
    v
}

/// What the cabinet art is drawn for: the cabinet geometry and the theme.
struct CabinetSource {
    cabinet: pin_core::schema::CabinetGeometry,
    theme: pin_core::schema::Theme,
}

/// The kit's cabinet art source: the [`KIT_CABINET_PRESET`] geometry and
/// `table.effective_theme()`, or without a table `meta`'s title and palette
/// with the default motif.
fn cabinet_source(
    meta: &TableMeta,
    table: Option<&pin_core::schema::table::TableManifest>,
) -> std::io::Result<CabinetSource> {
    let cabinet = pin_core::schema::CabinetGeometry::preset(KIT_CABINET_PRESET)
        .map_err(|e| std::io::Error::other(format!("pin_assetgen: cabinet preset: {e}")))?;
    let theme = match table {
        Some(t) => t.effective_theme(),
        None => pin_core::schema::Theme {
            title: meta.title.clone(),
            palette: meta.palette.clone(),
            motif: pin_core::schema::parts::DEFAULT_MOTIF.to_owned(),
            fonts: std::collections::BTreeMap::new(),
        },
    };
    Ok(CabinetSource { cabinet, theme })
}

fn invalid(what: &str) -> std::io::Error {
    std::io::Error::other(format!("pin_assetgen: could not encode {what}"))
}

fn render(
    meta: &TableMeta,
    p: &Planned,
    layout: Option<LayoutSource<'_>>,
    cabinet: &CabinetSource,
    high: bool,
) -> std::io::Result<Vec<u8>> {
    let rate = sounds::KIT_SAMPLE_RATE;
    let wav = |s: Option<Vec<f32>>| s.and_then(|s| sounds::encode_wav(&s, rate));
    let backglass = |layer, fallback: fn(&TableMeta) -> art::Image| {
        match art::poster::Print::for_motif(&cabinet.theme.motif) {
            Some(print) => art::poster::translite(
                print,
                meta,
                &cabinet.theme.title,
                layer,
                art::look::Look::of(&cabinet.theme),
            ),
            None => fallback(meta),
        }
        .to_png()
    };
    let bytes = match p.source {
        Source::Sfx(id) => wav(sounds::render_sfx(id, rate)),
        Source::Music => wav(sounds::render_music(meta, rate)),
        Source::Motif(id) => wav(sounds::render_motif(id, rate)),
        Source::FontSheet(f) => art::font_sheet(f).to_png(),
        Source::BackglassBase => backglass(art::ColorType::Rgb, art::translite_base),
        Source::BackglassLogo => backglass(art::ColorType::Rgba, art::translite_logo),
        Source::BackglassLogoMask => backglass(art::ColorType::Gray, art::translite_logo_mask),
        Source::Playfield => art::playfield(meta).to_png(),
        Source::PlayfieldLayout => {
            let draw = if high {
                art::playfield_from_layout_hd
            } else {
                art::playfield_from_layout
            };
            layout.and_then(|(l, t)| draw(meta, l, t).to_png())
        }
        Source::Insert(text) => art::insert_label(meta, text).to_png(),
        Source::Cabinet(id) => {
            art::cabinet::cabinet_print(meta, &cabinet.theme, &cabinet.cabinet, id, high)
                .and_then(|img| img.to_png())
        }
    };
    bytes.ok_or_else(|| invalid(&p.id))
}

/// Generates the kit for `meta` into `out_dir` (created if missing; existing
/// kit files are overwritten, other files are left alone), writes
/// `<out_dir>/assets.toml` and returns the manifest.
pub fn generate_kit(meta: &TableMeta, out_dir: &Path) -> std::io::Result<KitManifest> {
    write_kit(meta, out_dir, None, false)
}

/// [`generate_kit`] for a table with a layout: the same files, ids, paths
/// and manifest order, except that `img_playfield` (`art/playfield.png`) is
/// [`art::playfield_from_layout`] of `layout` and `table` (inserts, shot
/// lanes and title band where the generated playfield puts them, the motif
/// of `table.effective_theme()`), the image the generated `playfield.glb`
/// maps onto its floor (REQ-VIS-003), and the cabinet art
/// ([`art::CABINET_ART`]) is drawn with `table.effective_theme()` (its title
/// and motif; [`generate_kit`] uses `meta.title` and the default motif).
/// [`stable_ids`] are unchanged. Explicitly opted-in scene reels are
/// emitted separately by [`media::write_scene_media`].
pub fn generate_kit_for_layout(
    meta: &TableMeta,
    layout: &pin_core::schema::LayoutManifest,
    table: &pin_core::schema::table::TableManifest,
    out_dir: &Path,
) -> std::io::Result<KitManifest> {
    generate_layout(meta, layout, table, out_dir, false)
}

/// Like [`generate_kit_for_layout`] with the illustrated playfield drawn at
/// [`art::playfield_from_layout_hd`] density. Stock apron cards also render
/// at four times their native dimensions. Asset IDs are unchanged.
pub fn generate_kit_for_layout_hd(
    meta: &TableMeta,
    layout: &pin_core::schema::LayoutManifest,
    table: &pin_core::schema::table::TableManifest,
    out_dir: &Path,
) -> std::io::Result<KitManifest> {
    generate_layout(meta, layout, table, out_dir, true)
}

fn generate_layout(
    meta: &TableMeta,
    layout: &pin_core::schema::LayoutManifest,
    table: &pin_core::schema::table::TableManifest,
    out_dir: &Path,
    high: bool,
) -> std::io::Result<KitManifest> {
    let kit = write_kit(meta, out_dir, Some((layout, table)), high)?;
    media::write_scene_media(table, out_dir)?;
    Ok(kit)
}

fn write_kit(
    meta: &TableMeta,
    out_dir: &Path,
    layout: Option<LayoutSource<'_>>,
    high: bool,
) -> std::io::Result<KitManifest> {
    let cabinet = cabinet_source(meta, layout.map(|(_, t)| t))?;
    std::fs::create_dir_all(out_dir)?;
    let mut manifest = KitManifest::default();
    for mut p in plan() {
        if layout.is_some() && matches!(p.source, Source::Playfield) {
            p.source = Source::PlayfieldLayout;
        }
        let bytes = render(meta, &p, layout, &cabinet, high)?;
        let mut target = out_dir.to_path_buf();
        for part in p.path.split('/') {
            target.push(part);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, &bytes)?;
        manifest.entries.push(KitEntry {
            id: p.id,
            path: p.path,
            kind: p.kind,
            sha256_or_hash: sha256_hex(&bytes),
        });
    }
    std::fs::write(out_dir.join(MANIFEST_FILE), manifest.to_toml(meta))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> TableMeta {
        TableMeta {
            title: "Apex \"Circuit\"\n\u{1F680}".into(),
            palette: vec![[0x0b, 0x1d, 0x3a], [0xf2, 0xa9, 0x00]],
            seed: u64::MAX,
        }
    }

    #[test]
    fn plan_is_unique_and_valid() {
        let ids = stable_ids();
        let set: std::collections::BTreeSet<_> = ids.iter().collect();
        assert_eq!(set.len(), ids.len());
        for p in plan() {
            assert!(is_bundle_path(&p.path), "{}", p.path);
        }
        for id in sounds::SFX_IDS.iter().chain(sounds::MOTIF_IDS) {
            assert!(ids.iter().any(|i| i == id));
        }
    }

    #[test]
    fn meta_seed_depends_on_every_field() {
        let m = meta();
        let s = meta_seed(&m);
        assert_eq!(s, meta_seed(&m.clone()));
        let mut t = m.clone();
        t.title.push('x');
        assert_ne!(meta_seed(&t), s);
        let mut t = m.clone();
        t.palette[1][2] ^= 1;
        assert_ne!(meta_seed(&t), s);
        let mut t = m.clone();
        t.seed = 0;
        assert_ne!(meta_seed(&t), s);
        // Length prefixes keep "ab"+[] apart from "a"+... style collisions.
        let a = TableMeta {
            title: "ab".into(),
            palette: vec![],
            seed: 0,
        };
        let b = TableMeta {
            title: "a".into(),
            palette: vec![],
            seed: 0,
        };
        assert_ne!(meta_seed(&a), meta_seed(&b));
    }

    #[test]
    fn manifest_round_trip_and_errors() {
        let m = KitManifest {
            entries: vec![KitEntry {
                id: "sfx_x".into(),
                path: "audio/x.wav".into(),
                kind: AssetKind::Sound,
                sha256_or_hash: sha256_hex(b"x"),
            }],
        };
        let text = m.to_toml(&meta());
        assert_eq!(KitManifest::from_toml(&text).unwrap(), m);
        assert!(text.contains("seed = \"18446744073709551615\""));
        assert!(KitManifest::from_toml("").is_err());
        assert!(
            KitManifest::from_toml(&text.replace("schema_version = 1", "schema_version = 2"))
                .is_err()
        );
        assert!(KitManifest::from_toml(&text.replace("audio/x.wav", "../x.wav")).is_err());
        assert!(KitManifest::from_toml(&text.replace("audio/x.wav", "/x.wav")).is_err());
        assert!(KitManifest::from_toml(&text.replace("audio/x.wav", "a\\\\x.wav")).is_err());
        let dup = format!(
            "{text}\n[[entries]]\nid = \"sfx_x\"\npath = \"b.wav\"\nkind = \"sound\"\ngenerator_version = 1\nsha256_or_hash = \"\"\n"
        );
        assert!(
            KitManifest::from_toml(&dup)
                .unwrap_err()
                .contains("duplicate")
        );
        assert!(
            KitManifest::from_toml(&text.replace("kind = \"sound\"", "kind = \"scene\"")).is_err()
        );
    }

    #[test]
    fn sound_defs_cover_sounds_only() {
        use pin_core::schema::table::SoundBus;
        let m = KitManifest {
            entries: plan()
                .into_iter()
                .map(|p| KitEntry {
                    id: p.id,
                    path: p.path,
                    kind: p.kind,
                    sha256_or_hash: String::new(),
                })
                .collect(),
        };
        let defs = m.sound_defs();
        assert_eq!(
            defs.len(),
            sounds::SFX_IDS.len() + 1 + sounds::MOTIF_IDS.len()
        );
        assert_eq!(defs.iter().filter(|d| d.bus == SoundBus::Music).count(), 1);
        assert_eq!(
            defs.iter().filter(|d| d.bus == SoundBus::Callout).count(),
            sounds::MOTIF_IDS.len()
        );
        assert_eq!(m.get("img_playfield").unwrap().path, "art/playfield.png");
        assert!(m.get("nope").is_none());
    }

    fn apex() -> (
        TableMeta,
        pin_core::schema::LayoutManifest,
        pin_core::schema::table::TableManifest,
    ) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit");
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let layout = pin_core::schema::LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
        let table =
            pin_core::schema::table::TableManifest::from_toml_str(&read("table.toml")).unwrap();
        let meta = TableMeta {
            title: "Apex Circuit".into(),
            palette: vec![[0x0b, 0x13, 0x2b], [0x1c, 0x25, 0x41], [0xff, 0x6b, 0x35]],
            seed: 0,
        };
        (meta, layout, table)
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("pin_assetgen_kp028_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// SHA-256 of the `assets.toml` `generate_kit` writes for [`apex`]'s
    /// meta: it pins every kit file's hash. Re-baselined by #112 KP-031 (the
    /// eleven cabinet art entries appended); before it, from #109 on
    /// (origin/main 18d6ef8 to cd22feb), it was
    /// `5680bb9777a2ed0440baa579f34546359bc753a85b8ec75f6f10e53a01724677`,
    /// and [`PRE_KP031_APEX_ENTRIES`] proves those entries are unchanged.
    /// #132's new 8x16 sheet moved it again (from `c80498dd...61e72`).
    const PRE_KP028_APEX_KIT: &str =
        "54eeab90cba1b340e4c05b1f87239ad3204a510873b381d9e0d099f135852a8a";

    /// `(id, path, sha256)` of every `generate_kit` entry for [`apex`]'s
    /// meta at origin/main cd22feb (before #112 KP-031), captured from the
    /// `assets.toml` whose SHA-256 was the old `PRE_KP028_APEX_KIT`. Only the
    /// `font_dmd_8x16` hash was updated by #132 (new sheet, was `cfb83d07...155c`);
    /// the ids, paths, order and every other hash are the pre-#112 values.
    const PRE_KP031_APEX_ENTRIES: &[(&str, &str, &str)] = &[
        (
            "sfx_flipper",
            "audio/sfx_flipper.wav",
            "fdfaf8719c7db59292e73eb126db9648dfc0a684326464c989b4389ae67d5010",
        ),
        (
            "sfx_bumper",
            "audio/sfx_bumper.wav",
            "22c624ce1eeb1b518c3f0857ff8dd4328a1d80a36faf045381610b04bc6cd7b5",
        ),
        (
            "sfx_sling",
            "audio/sfx_sling.wav",
            "97b64fed2e589eac2077e56ba45a247acdc520776a580037eae40f85899c7574",
        ),
        (
            "sfx_drop_target",
            "audio/sfx_drop_target.wav",
            "a3bc0d42453ae0bfa1aedcf3de9bea304d41d798024a1418ad353b9cdfcc78b5",
        ),
        (
            "sfx_spinner",
            "audio/sfx_spinner.wav",
            "343511cccc73bff222dd25d7e47eac70f08deba1625c7cb642f9b62aa767a499",
        ),
        (
            "sfx_ball_roll",
            "audio/sfx_ball_roll.wav",
            "bb413a367695eacd759ef35f77a9caa95a4e550bff4d5baa3e8152da2673b3ee",
        ),
        (
            "sfx_knocker",
            "audio/sfx_knocker.wav",
            "11a76b66b6af856ea5e34bf173c28698153ac2a1f4de0449dbcf355205d9b518",
        ),
        (
            "sfx_drain",
            "audio/sfx_drain.wav",
            "e5cc9e35685ff3305375589f38c4fa5f6fb3149d436a307d451386d7be454771",
        ),
        (
            "sfx_launch",
            "audio/sfx_launch.wav",
            "5af6b7add32d8b4735bb7097ea2801dcc5a4cf4d25471ba4d01e054df4f25610",
        ),
        (
            "music_main",
            "audio/music_main.wav",
            "4e5455fa7c4d8fccd221403126f11134854e432879493485f81a6a302f0bd979",
        ),
        (
            "callout_extra_ball",
            "audio/callout_extra_ball.wav",
            "c05815cb79366b9b1a25b04bf1ae952446858d168c4f7da3c40c753ca787478c",
        ),
        (
            "callout_jackpot",
            "audio/callout_jackpot.wav",
            "12f5b25eb4383ccc573808006566ffc9524c24b6dee064f892ba0e7c0ae4857e",
        ),
        (
            "callout_multiball",
            "audio/callout_multiball.wav",
            "4ae9f0992a051a2481af09c03233a6df313053b06e351cafb7adca46a0d257ef",
        ),
        (
            "callout_tilt",
            "audio/callout_tilt.wav",
            "dded77a4606a4fec79e46c322e68e248140a6129dfc11be860bdb5fca5dcf7df",
        ),
        (
            "callout_game_over",
            "audio/callout_game_over.wav",
            "f8e1ef7e39bfda2a0ba41a5881a6b59d70bf6452c33c7dd2a4ddcce5471ee5a1",
        ),
        (
            "callout_ball_saved",
            "audio/callout_ball_saved.wav",
            "a34b2191d73b81bfbbb5f130c84af60c4dfee791cd3e65cdb96ebeb9a9b66d28",
        ),
        (
            "callout_replay",
            "audio/callout_replay.wav",
            "07a93db67144d1cb4e5e503033d1f33edae6411b6a01be5bc93e61025b131f34",
        ),
        (
            "callout_high_score",
            "audio/callout_high_score.wav",
            "b207fcccae8f357799005b000678c518e5a2a4e0cc91afa3e745a0e67efa746c",
        ),
        (
            "callout_mode_start",
            "audio/callout_mode_start.wav",
            "faa65581043479bab11d70023ed88921ddddbeae787b86f0a19412ff76a03943",
        ),
        (
            "callout_mode_complete",
            "audio/callout_mode_complete.wav",
            "c90ae28b7b013b184361226b5ef9e45e93416814040e999a426e436180aa4aed",
        ),
        (
            "font_dmd_5x7",
            "fonts/dmd_5x7.png",
            "9b6c88a717a05cf486b9b22e7993603ac95d1d2b3039682aea27442402c5b0ce",
        ),
        (
            "font_dmd_8x16",
            "fonts/dmd_8x16.png",
            "6c5209c9f035152d669ea3279d898df12d2a18ce31a0a5ba88109eb763554662",
        ),
        (
            "img_backglass_base",
            "backglass/base.png",
            "0918d8539b8d05e852e095c7fb7c6b81fbf9675684ed48a9e05c7dad1a9bb6cc",
        ),
        (
            "img_backglass_logo",
            "backglass/logo.png",
            "d0310a965e7eadba8e125fa8f1cbd9a32c22526c7ac2075de49406f4dd138c2d",
        ),
        (
            "img_backglass_logo_mask",
            "backglass/logo_mask.png",
            "b1b3abeff83782d4dfd429527dab6194e7590826a4e9c458ba55a3a9344c3b61",
        ),
        (
            "img_playfield",
            "art/playfield.png",
            "425290c9189d3b04ea7bc4649a236179af628133ebe7b4a0bf20b07a12d8b3d9",
        ),
        (
            "img_insert_extra_ball",
            "art/inserts/extra_ball.png",
            "5e7fec8ec8a6c236bb21c9e9da8fcff367cae73a638e70388ff46f822700cd42",
        ),
        (
            "img_insert_shoot_again",
            "art/inserts/shoot_again.png",
            "e4df69685ccf2857ad1f3ff124e188f78327b46e9eee3ded19c522474a798733",
        ),
        (
            "img_insert_jackpot",
            "art/inserts/jackpot.png",
            "2295ed47ef3562a4d53fadf6f2f168e9bf96002581f42ef774fa8171269b3097",
        ),
        (
            "img_insert_super_jackpot",
            "art/inserts/super_jackpot.png",
            "1b4e81a0adc22aa02fc93a24c390d93e90f2be7fc2d6beeaf53a28d5ae1d16c6",
        ),
        (
            "img_insert_multiball",
            "art/inserts/multiball.png",
            "55196a1b36fc398d2680b603378cbed1af72a631f5a273c0a958f43bf780f857",
        ),
        (
            "img_insert_lock",
            "art/inserts/lock.png",
            "5e02bf40809102ba6cc59dff997fcb356b8fe50d1ac810d4f1efb88f6eb29dbd",
        ),
        (
            "img_insert_special",
            "art/inserts/special.png",
            "38fed4ba86afe783f9ebaffe0f6f175951390b01c3dd9caf6cb6e0b8b5900520",
        ),
        (
            "img_insert_x2",
            "art/inserts/x2.png",
            "54dbf0398dd82c93b62461e0e354be8a04bfaa1d6db07b7322a6b454ee38f744",
        ),
        (
            "img_insert_x3",
            "art/inserts/x3.png",
            "bb60aaa780d208034af3e915853c4d6914f014cff6ea1e85237330ae1aa96ce2",
        ),
        (
            "img_insert_x5",
            "art/inserts/x5.png",
            "f4f4650bf6708abcbaf974a838056e80f3409469754e428ae3ebf19464c6d986",
        ),
    ];

    /// REQ-CAB-002 / D32 (#112 KP-031, R10): the kit's entries before #112
    /// are unchanged (ids, paths, order, file bytes); the cabinet art is
    /// appended after them in [`art::CABINET_ART`] order.
    #[test]
    fn req_cab_002_pre_kp031_entries_unchanged() {
        let (meta, _, _) = apex();
        let dir = scratch("pre031");
        let k = generate_kit(&meta, &dir).unwrap();
        let old = PRE_KP031_APEX_ENTRIES.len();
        assert_eq!(k.entries.len(), old + art::CABINET_ART.len());
        for (e, &(id, path, sha)) in k.entries.iter().zip(PRE_KP031_APEX_ENTRIES) {
            assert_eq!(
                (e.id.as_str(), e.path.as_str(), e.sha256_or_hash.as_str()),
                (id, path, sha)
            );
        }
        for (e, &(id, path)) in k.entries[old..].iter().zip(art::CABINET_ART) {
            assert_eq!((e.id.as_str(), e.path.as_str()), (id, path));
            assert_eq!(e.kind, AssetKind::Image);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// REQ-CAB-002 / D32 (#109 KP-028): the layout kit has the same ids,
    /// paths and order as `generate_kit`; the manifest hashes are the files'
    /// SHA-256; two runs are byte-identical; `generate_kit` itself is
    /// unchanged. Besides `img_playfield`, the layout kit's cabinet art
    /// ([`art::CABINET_ART`]) is drawn with the table's `[theme]` (Apex
    /// Circuit v2, #118 KP-037: motif `circuit` and its own palette), so it
    /// is exactly [`art::cabinet_art`] of that theme and differs from
    /// `generate_kit`'s (meta's title and palette, the default motif); every
    /// other file is `generate_kit`'s.
    #[test]
    fn req_cab_002_kit_for_layout() {
        let (meta, layout, table) = apex();
        let (a, b, plain) = (scratch("a"), scratch("b"), scratch("plain"));
        let ka = generate_kit_for_layout(&meta, &layout, &table, &a).unwrap();
        let kb = generate_kit_for_layout(&meta, &layout, &table, &b).unwrap();
        let kp = generate_kit(&meta, &plain).unwrap();
        assert_eq!(ka, kb);
        let ids: Vec<String> = ka.entries.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids, stable_ids());
        let paths = |k: &KitManifest| k.entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&ka), paths(&kp));
        assert_eq!(
            sha256_hex(&std::fs::read(plain.join(MANIFEST_FILE)).unwrap()),
            PRE_KP028_APEX_KIT,
            "generate_kit output changed"
        );
        assert_eq!(
            std::fs::read(a.join(MANIFEST_FILE)).unwrap(),
            std::fs::read(b.join(MANIFEST_FILE)).unwrap()
        );
        assert_eq!(KitManifest::read(&a).unwrap(), ka);
        let theme = table.effective_theme();
        assert_eq!(theme.motif, "circuit");
        assert_ne!(theme.palette, meta.palette, "the table's own palette");
        let cab = pin_core::schema::CabinetGeometry::preset(KIT_CABINET_PRESET).unwrap();
        for e in &ka.entries {
            let bytes = std::fs::read(a.join(&e.path)).unwrap();
            assert_eq!(sha256_hex(&bytes), e.sha256_or_hash, "{}", e.id);
            assert_eq!(bytes, std::fs::read(b.join(&e.path)).unwrap(), "{}", e.id);
            let same = bytes == std::fs::read(plain.join(&e.path)).unwrap();
            let cabinet = art::CABINET_ART.iter().any(|(id, _)| *id == e.id);
            let poster = e.path.starts_with("backglass/");
            assert_eq!(
                same,
                e.id != "img_playfield" && !cabinet && !poster,
                "{}",
                e.id
            );
            if poster {
                let layer = match e.id.as_str() {
                    "img_backglass_base" => art::ColorType::Rgb,
                    "img_backglass_logo" => art::ColorType::Rgba,
                    "img_backglass_logo_mask" => art::ColorType::Gray,
                    _ => panic!("unexpected layer"),
                };
                let expected = art::poster::translite(
                    art::poster::Print::Race,
                    &meta,
                    &theme.title,
                    layer,
                    art::look::Look::of(&theme),
                );
                assert_eq!(bytes, expected.to_png().unwrap());
            }
            if cabinet {
                let want = art::cabinet_art(&meta, &theme, &cab, &e.id)
                    .unwrap()
                    .to_png()
                    .unwrap();
                assert_eq!(bytes, want, "{} drawn with the table theme", e.id);
            }
        }
        let png = std::fs::read(a.join("art/playfield.png")).unwrap();
        let want = art::playfield_from_layout(&meta, &layout, &table)
            .to_png()
            .unwrap();
        assert_eq!(png, want);
        for d in [a, b, plain] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn bundle_paths() {
        assert!(is_bundle_path("a/b.png"));
        for bad in ["", "/a", "a//b", "a/./b", "a/../b", "c:x", "a\\b", "a/"] {
            assert!(!is_bundle_path(bad), "{bad}");
        }
    }
}
