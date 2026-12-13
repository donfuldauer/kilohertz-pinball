//! Optional, originally composed show reels for REQ-MEDIA-001.
//!
//! The opt-in is an exact sound asset declaration, independent of the
//! table's title or ID. Scene assets are separate from the fixed D32 kit.
//! Custom tables can reuse a reel or supply their own files.

mod audio;
mod video;

use pin_core::TableManifest;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Show {
    Fair,
    Relay,
    Solar,
    Post,
    Circuit,
    Flight,
    Dive,
    Lab,
}

impl Show {
    fn directory(self) -> &'static str {
        match self {
            Self::Fair => "media/penny_fair",
            Self::Relay => "media/bell_garden",
            Self::Solar => "media/solar_relay",
            Self::Post => "media/night_post",
            Self::Circuit => "media/apex_circuit",
            Self::Dive => "media/deep_current",
            Self::Flight => "media/sky_deck",
            Self::Lab => "media/feature_lab",
        }
    }

    fn tracks(self) -> &'static [&'static str] {
        match self {
            Self::Fair => &["sfx_click"],
            Self::Relay => &["sfx_reel"],
            Self::Solar => &["sfx_beep"],
            Self::Post => &["sfx_route", "music_post"],
            _ => &[
                "music_theme",
                "music_intro",
                "sfx_mode",
                "sfx_award",
                "sfx_pass",
                "sfx_final",
            ],
        }
    }
}

type Reel = Vec<(&'static str, Vec<u8>)>;

fn synthesize(show: Show) -> io::Result<Reel> {
    let mut files = Vec::new();
    for &track in show.tracks() {
        let data = audio::render(show, track).map_err(io::Error::other)?;
        files.push((track, data));
    }
    // Physical tally, reels and segment displays have no video controller.
    if matches!(show, Show::Dive | Show::Flight | Show::Circuit | Show::Lab) {
        for name in ["intro", "mode", "award"] {
            files.push((name, video::render(show, name)?));
        }
    }
    Ok(files)
}

/// Emit the optional reel requested by the table's sound declarations.
/// This is also available to legacy builders using `generate_kit` without
/// a layout. No paths from the manifest are used for writing files.
pub fn write_scene_media(table: &TableManifest, out: &Path) -> io::Result<()> {
    // Rendering is CPU-only and deterministic. Keep at most eight finished
    // reels so repeated bundle builds in one process don't re-encode video.
    static REELS: [OnceLock<Reel>; 8] = [const { OnceLock::new() }; 8];
    for (i, show) in [
        Show::Fair,
        Show::Relay,
        Show::Solar,
        Show::Post,
        Show::Circuit,
        Show::Flight,
        Show::Dive,
        Show::Lab,
    ]
    .into_iter()
    .enumerate()
    {
        let dir = show.directory();
        let marker = show.tracks()[0];
        let path = format!("{dir}/{marker}.wav");
        if !table
            .sounds
            .iter()
            .any(|s| s.id == marker && s.file == path)
        {
            continue;
        }
        let reel = &REELS[i];
        let files = match reel.get() {
            Some(files) => files,
            None => {
                let assets = synthesize(show)?;
                reel.get_or_init(|| assets)
            }
        };
        let folder = out.join(dir);
        std::fs::create_dir_all(&folder)?;
        for (name, bytes) in files {
            let ext = if show.tracks().contains(name) {
                "wav"
            } else {
                "kpv"
            };
            std::fs::write(folder.join(format!("{name}.{ext}")), bytes)?;
        }
    }
    Ok(())
}
