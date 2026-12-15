//! REQ-MEDIA-001. Audit the authored timeline and the generated files together.
use pin_assetgen::media::write_scene_media;
use pin_core::TableManifest;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn word(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

fn check_clip(path: &Path, lcd: bool) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"KPV1");
    let shape = if lcd { (320, 180, 15) } else { (128, 32, 16) };
    assert_eq!((word(&bytes, 4), word(&bytes, 8), word(&bytes, 12)), shape);
    assert_eq!(word(&bytes, 16), 1);
    let frames = word(&bytes, 20);
    assert!(frames >= shape.2);
    let mut offset = 24;
    let mut seen = BTreeSet::new();
    for _ in 0..frames {
        let n = word(&bytes, offset);
        let png = &bytes[offset + 4..offset + 4 + n];
        let decoded = image::load_from_memory(png).unwrap();
        assert_eq!(decoded.width(), shape.0 as u32);
        assert_eq!(decoded.height(), shape.1 as u32);
        assert!(seen.insert(png), "repeated frame in {}", path.display());
        offset += 4 + n;
    }
    assert_eq!(offset, bytes.len());
}

fn check_audio(path: &Path, lcd: bool) {
    let mut stream = hound::WavReader::open(path).unwrap();
    assert_eq!(stream.spec().channels, if lcd { 2 } else { 1 });
    assert_eq!(stream.spec().sample_rate, 24000);
    let pcm: Vec<i16> = stream.samples().map(Result::unwrap).collect();
    assert_eq!((pcm[0], pcm[pcm.len() - 1]), (0, 0));
    let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!(
        (3000..30000).contains(&peak),
        "{} peak {peak}",
        path.display()
    );
    if lcd {
        assert!(pcm.chunks_exact(2).any(|p| p[0] != p[1]));
    }
}

#[test]
fn every_scene_resolves_and_has_changing_frames_and_audible_pcm() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("reel-{}", std::process::id()));
    let tables = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    for name in [
        "apex_circuit",
        "feature_lab",
        "sky_deck",
        "generations/deep_current",
    ] {
        let src = tables.join(name);
        let mut table =
            TableManifest::from_toml_str(&fs::read_to_string(src.join("table.toml")).unwrap())
                .unwrap();
        let lcd = matches!(name, "sky_deck" | "generations/deep_current");
        write_scene_media(&table, &dir).unwrap();
        let mut sounds = BTreeSet::new();
        let mut clips = BTreeSet::new();
        let mut bytes = 0;
        for scene in &table.scenes {
            let raw = fs::read_to_string(src.join(&scene.file)).unwrap();
            let def: toml::Table = toml::from_str(&raw).unwrap();
            assert_eq!(
                def["hardware"].as_str(),
                Some(if lcd { "modern" } else { "dmd" })
            );
            for layer in def["layers"].as_array().unwrap() {
                if layer["kind"].as_str() == Some("video") {
                    let clip = layer["file"].as_str().unwrap();
                    let path = dir.join(clip);
                    if clips.insert(path.clone()) {
                        check_clip(&path, lcd);
                    }
                } else if lcd && layer["kind"].as_str() == Some("text") {
                    let half = layer["w"].as_float().unwrap() / 2.;
                    let x = layer["x"].as_float().unwrap();
                    assert!(x - half >= 0.58 && x + half <= 0.98);
                }
            }
            let mut last = 0;
            let duration = def["duration_ms"].as_integer().unwrap();
            for cue in def["audio"].as_array().unwrap() {
                let time = cue
                    .get("start_ms")
                    .and_then(|s| s.as_integer())
                    .unwrap_or(0);
                assert!(time >= last && (duration == 0 || time < duration));
                last = time;
                if let Some(id) = cue.get("sound").and_then(|v| v.as_str()) {
                    let sound = table.sounds.iter().find(|s| s.id == id).unwrap();
                    let path = dir.join(&sound.file);
                    if sounds.insert(path.clone()) {
                        check_audio(&path, lcd);
                    }
                }
            }
        }
        assert_eq!((clips.len(), sounds.len()), (3, 6));
        for path in clips.iter().chain(&sounds) {
            bytes += fs::metadata(path).unwrap().len();
        }
        assert!(bytes < 4 * 1024 * 1024);
        // A title, theme or ID match alone must never replace custom files.
        table.sounds.clear();
        let custom = dir.join("custom");
        write_scene_media(&table, &custom).unwrap();
        assert!(!custom.exists());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn early_machines_have_distinct_pcm_and_fixed_legends() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("period-{}", std::process::id()));
    let mut samples = BTreeSet::new();
    for (name, fx) in [
        ("penny_fair", "sfx_click"),
        ("bell_garden", "sfx_reel"),
        ("solar_relay", "sfx_beep"),
        ("night_post", "sfx_route"),
    ] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables/generations")
            .join(name);
        // Opt-in is the sound declaration, even on another layout.
        let mut table =
            TableManifest::from_toml_str(include_str!("../../../tables/sky_deck/table.toml"))
                .unwrap();
        table.sounds.truncate(1);
        table.sounds[0].id = fx.into();
        table.sounds[0].file = format!("media/{name}/{fx}.wav");
        write_scene_media(&table, &dir).unwrap();
        let path = dir.join(&table.sounds[0].file);
        check_audio(&path, false);
        if name == "bell_garden" {
            // One scoring pulse should have a throw and a return. Leave
            // space for the chime instead of ratcheting repeatedly.
            let pcm: Vec<i16> = hound::WavReader::open(&path)
                .unwrap()
                .samples()
                .map(Result::unwrap)
                .collect();
            let peak = |lo: usize, hi: usize| {
                pcm[lo * 24..hi * 24]
                    .iter()
                    .map(|s| s.unsigned_abs())
                    .max()
                    .unwrap()
            };
            assert!(peak(0, 24) > 3000 && peak(44, 72) > 3000);
            assert!(peak(100, 285) < 64);
        }
        assert!(samples.insert(fs::read(path).unwrap()));
        if name == "night_post" {
            check_audio(&dir.join("media/night_post/music_post.wav"), false);
            continue;
        }
        let mut captions = BTreeSet::new();
        for scene in ["attract", "score", "award", "game_over"] {
            let spec = fs::read_to_string(src.join(format!("display/scene_{scene}.toml"))).unwrap();
            let printed: Vec<_> = spec
                .lines()
                .filter(|s| s.starts_with("text = "))
                .map(str::to_owned)
                .collect();
            assert!(printed.iter().any(|s| s.contains("{persist:ball}")));
            captions.insert(printed);
        }
        assert_eq!(
            captions.len(),
            1,
            "{name}: fixed legends changed during play"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
