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
    Relay,
    Circuit,
    Flight,
    Lab,
}

impl Show {
    fn directory(self) -> &'static str {
        match self {
            Self::Relay => "media/greybox",
            Self::Circuit => "media/apex_circuit",
            Self::Flight => "media/sky_deck",
            Self::Lab => "media/feature_lab",
        }
    }

    fn tracks(self) -> &'static [&'static str] {
        if self == Self::Relay {
            &["sfx_reel"]
        } else {
            &[
                "music_theme",
                "music_intro",
                "sfx_mode",
                "sfx_award",
                "sfx_pass",
                "sfx_final",
            ]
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
    for name in ["intro", "mode", "award"] {
        files.push((name, video::render(show, name)?));
    }
    Ok(files)
}

/// Emit the optional reel requested by the table's sound declarations.
/// This is also available to legacy builders using `generate_kit` without
/// a layout. No paths from the manifest are used for writing files.
pub fn write_scene_media(table: &TableManifest, out: &Path) -> io::Result<()> {
    // Rendering is CPU-only and deterministic. Keep at most four finished
    // reels so repeated bundle builds in one process don't re-encode video.
    static REELS: [OnceLock<Reel>; 4] = [const { OnceLock::new() }; 4];
    for (i, show) in [Show::Relay, Show::Circuit, Show::Flight, Show::Lab]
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
