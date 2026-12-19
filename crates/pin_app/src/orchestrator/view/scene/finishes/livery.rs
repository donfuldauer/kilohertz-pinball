//! Per-table liveries of the generated parts kit: the plastics, their trim
//! and accent, the metal of post caps and flipper edges, and the post
//! rubber. A themed table opts in by its id together with its theme motif
//! (as the period finishes do), so a custom table that merely reuses an id
//! keeps the shared kit look.
use super::Ink;

/// One table's finish colours (sRGB inks; `rubber` is a linear base colour).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Livery {
    /// Moulded plastics: flipper bodies, wing and bumper panels, shoulders.
    pub light: Ink,
    /// Printed outlines, rings and recesses.
    pub dark: Ink,
    /// Plated metal: post caps, flipper edges, ferrules.
    pub metal: Ink,
    /// Flipper bodies (kept bright enough to read against the playfield).
    pub flipper: Ink,
    /// Wing chevrons, bumper petals, target rings, post bands.
    pub accent: Ink,
    /// Edge stripes of wings and slings, bumper centres.
    pub trim: Ink,
    /// The rubber ring around every post (linear RGB).
    pub rubber: [f32; 3],
}

/// The post rubber of the shared kit (linear RGB).
pub(super) const KIT_RUBBER: [f32; 3] = [0.014, 0.019, 0.025];

impl Livery {
    /// The livery of the themed table `id` with theme motif `motif`, if it
    /// has one.
    pub(super) fn of(id: &str, motif: Option<&str>) -> Option<Livery> {
        let l = |light, dark, metal, flipper: Option<Ink>, accent, trim, rubber| {
            Some(Livery {
                light,
                dark,
                metal,
                flipper: flipper.unwrap_or(light),
                accent,
                trim,
                rubber,
            })
        };
        match (id, motif?) {
            // Gloss black plastics with the theme's signal orange, signal
            // yellow trim and signal yellow flippers.
            ("apex_circuit", "circuit") => l(
                [30, 32, 38],
                [6, 6, 8],
                [206, 210, 216],
                Some([255, 206, 48]),
                [255, 107, 53],
                [255, 206, 48],
                KIT_RUBBER,
            ),
            // Cool grey plastics, brushed steel and an amber instrument
            // accent with cyan trim.
            ("feature_lab", "atomic") => l(
                [172, 180, 190],
                [36, 42, 52],
                [214, 218, 222],
                None,
                [255, 183, 3],
                [48, 237, 213],
                [0.030, 0.034, 0.040],
            ),
            // Drab military plastics with hazard-yellow trim.
            ("sky_deck", "dots") => l(
                [124, 130, 98],
                [28, 31, 24],
                [150, 156, 146],
                None,
                [74, 80, 60],
                [255, 204, 51],
                [0.020, 0.022, 0.016],
            ),
            // Fairground cream and red with gold and warm rubber.
            ("penny_fair", "penny_fair") => l(
                [248, 218, 148],
                [83, 37, 25],
                [214, 170, 80],
                None,
                [175, 54, 41],
                [226, 182, 86],
                [0.22, 0.07, 0.03],
            ),
            // Pastel garden: mint plastics, pink and sunflower, pale brass.
            ("bell_garden", "bell_garden") => l(
                [206, 234, 214],
                [22, 78, 68],
                [232, 214, 170],
                None,
                [212, 71, 114],
                [244, 200, 74],
                [0.05, 0.13, 0.07],
            ),
            // White plastics, bright silver and a single red accent.
            ("solar_relay", "solar_relay") => l(
                [246, 247, 250],
                [58, 62, 70],
                [210, 214, 224],
                None,
                [254, 52, 37],
                [200, 206, 216],
                [0.55, 0.55, 0.54],
            ),
            // Dark navy with amber and teal; amber flippers.
            ("night_post", "night_post") => l(
                [28, 34, 76],
                [8, 10, 26],
                [152, 162, 182],
                Some([255, 195, 70]),
                [255, 195, 70],
                [49, 205, 225],
                [0.010, 0.013, 0.035],
            ),
            // Teal plastics with brass.
            ("deep_current", "deep_current") => l(
                [34, 148, 150],
                [4, 16, 40],
                [212, 172, 92],
                None,
                [20, 96, 110],
                [222, 184, 104],
                [0.015, 0.060, 0.065],
            ),
            _ => None,
        }
    }
}

/// Every themed table with a livery, `(id, motif)`.
#[cfg(test)]
pub(super) const THEMED: [(&str, &str); 8] = [
    ("apex_circuit", "circuit"),
    ("feature_lab", "atomic"),
    ("sky_deck", "dots"),
    ("penny_fair", "penny_fair"),
    ("bell_garden", "bell_garden"),
    ("solar_relay", "solar_relay"),
    ("night_post", "night_post"),
    ("deep_current", "deep_current"),
];
