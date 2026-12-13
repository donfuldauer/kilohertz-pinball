//! KPV1: indexed, independently decodable PNG/JPEG frames. All VFS access
//! and stream indexing happens once, on the display asset loading path.

use super::{RgbaImage, SceneLibrary};
use image::{ImageFormat, ImageReader, Limits};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::ops::Range;
use std::sync::Arc;

mod cache;
#[cfg(test)]
mod tests;

pub(super) const SLOTS: usize = 2;
const MIB: usize = 1024 * 1024;
const PRELOAD: usize = 32 * MIB;
const MAX_ENCODED: usize = if cfg!(target_arch = "wasm32") { 24 } else { 64 } * MIB;

#[derive(Debug)]
struct Entry {
    bytes: Range<usize>,
    format: ImageFormat,
}

/// A validated KPV1 header and frame index. Payloads are decoded on demand.
#[derive(Debug)]
pub struct VideoClip {
    width: u32,
    height: u32,
    num: u32,
    den: u32,
    frames: Vec<Entry>,
    encoded: Vec<u8>,
}

fn word(bytes: &[u8], offset: &mut usize) -> Result<u32, String> {
    let end = offset.checked_add(4).ok_or("offset overflow")?;
    let raw = bytes.get(*offset..end).ok_or("truncated KPV1 word")?;
    *offset = end;
    Ok(u32::from_le_bytes(raw.try_into().expect("four bytes")))
}

fn reader(raw: &[u8], format: ImageFormat, width: u32, height: u32) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some((32 * MIB) as u64);
    reader.limits(limits);
    reader
}

impl VideoClip {
    /// Checks byte, dimension, frame and rate limits, all frame boundaries
    /// and image headers. Only self-contained PNG or JPEG payloads are valid.
    pub fn parse(encoded: Vec<u8>) -> Result<Self, String> {
        if encoded.len() > MAX_ENCODED || !encoded.starts_with(b"KPV1") {
            return Err("oversized clip or invalid KPV1 signature".into());
        }
        let mut off = 4;
        let width = word(&encoded, &mut off)?;
        let height = word(&encoded, &mut off)?;
        let num = word(&encoded, &mut off)?;
        let den = word(&encoded, &mut off)?;
        let count = word(&encoded, &mut off)? as usize;
        if !(1..=1920).contains(&width)
            || !(1..=1080).contains(&height)
            || den == 0
            || num < den
            || u64::from(num) > 60 * u64::from(den)
            || !(1..=3600).contains(&count)
            || count > (encoded.len() - off) / 4
        {
            return Err("invalid KPV1 dimensions, frame rate or frame count".into());
        }
        let mut frames = Vec::with_capacity(count);
        for index in 0..count {
            let len = word(&encoded, &mut off)? as usize;
            if !(1..=8 * MIB).contains(&len) {
                return Err(format!("frame {index}: invalid length"));
            }
            let end = off.checked_add(len).ok_or("offset overflow")?;
            let raw = encoded.get(off..end).ok_or("truncated KPV1 payload")?;
            let format = if raw.starts_with(b"\x89PNG\r\n\x1a\n")
                && raw.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
            {
                ImageFormat::Png
            } else if raw.starts_with(&[255, 216, 255]) && raw.ends_with(&[255, 217]) {
                ImageFormat::Jpeg
            } else {
                return Err(format!("frame {index}: expected a complete PNG or JPEG"));
            };
            let size = reader(raw, format, width, height)
                .into_dimensions()
                .map_err(|e| format!("frame {index}: {e}"))?;
            if size != (width, height) {
                return Err(format!("frame {index}: dimensions differ from KPV1 header"));
            }
            frames.push(Entry {
                bytes: off..end,
                format,
            });
            off = end;
        }
        if off != encoded.len() {
            return Err("trailing bytes after KPV1 clip".into());
        }
        Ok(Self {
            width,
            height,
            num,
            den,
            frames,
            encoded,
        })
    }

    /// Frame at the given layer-relative millisecond. Seeks are constant
    /// time even after a long pause. Hold the final frame until layer exit.
    pub fn frame_index(&self, elapsed_ms: u64) -> usize {
        let frame = u128::from(elapsed_ms) * u128::from(self.num) / (1000 * u128::from(self.den));
        frame.min((self.frames.len() - 1) as u128) as usize
    }

    /// Decode just the indexed frame under strict dimensions and a decoder
    /// allocation budget. Invalid entropy data remains a recoverable error.
    pub fn decode_frame(&self, index: usize) -> Result<RgbaImage, String> {
        let f = self.frames.get(index).ok_or("frame index out of range")?;
        let img = reader(
            &self.encoded[f.bytes.clone()],
            f.format,
            self.width,
            self.height,
        )
        .decode()
        .map_err(|e| format!("frame {index}: {e}"))?
        .into_rgba8();
        RgbaImage::from_rgba(self.width, self.height, img.into_raw())
            .ok_or_else(|| "bad decoded image size".into())
    }

    fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// Shared immutable pixels of one presentation sample. A draw-list clone
/// holds a reference only, never a copy of the video buffer.
#[derive(Clone, Debug)]
pub struct VideoFrame(Arc<RgbaImage>);

impl VideoFrame {
    /// Straight-alpha RGBA8 pixels.
    pub fn image(&self) -> &RgbaImage {
        &self.0
    }
}

impl PartialEq for VideoFrame {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

struct Clip {
    data: VideoClip,
    resident: Vec<VideoFrame>,
}

struct Bank {
    clips: BTreeMap<String, Arc<Clip>>,
    cache: Option<cache::Cache>,
}

#[derive(Default, Clone)]
pub(super) struct Videos(Option<Arc<Bank>>);

impl std::fmt::Debug for Videos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().flat_map(|b| b.clips.keys()))
            .finish()
    }
}

impl PartialEq for Videos {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Videos {
    pub(super) fn sample(&self, slot: usize, file: &str, ms: u64) -> Option<VideoFrame> {
        let bank = self.0.as_ref()?;
        let clip = bank.clips.get(file)?;
        let index = clip.data.frame_index(ms);
        #[cfg(not(target_arch = "wasm32"))]
        if index == 0 && clip.resident.len() == 1 && clip.data.frames.len() > 1 {
            // Schedule the second frame while the resident poster is visible.
            if let Some(cache) = bank.cache.as_ref() {
                let _ = cache.sample(slot, clip, 1);
            }
        }
        clip.resident
            .get(index)
            .cloned()
            .or_else(|| bank.cache.as_ref()?.sample(slot, clip, index))
    }
}

impl super::ScoreDisplayModel {
    /// A new value invalidates same-tick presentation caches when a
    /// background seek completes while the simulation is paused.
    pub fn video_revision(&self) -> u32 {
        self.library()
            .videos
            .0
            .as_ref()
            .and_then(|bank| bank.cache.as_ref())
            .map_or(0, |cache| {
                cache.revision.load(std::sync::atomic::Ordering::Acquire)
            })
    }
}

impl SceneLibrary {
    /// Resolve each distinct video once on the table-loading thread. The
    /// reader must check VFS file size against the supplied remaining byte
    /// budget before reading. Unavailable media skips only its own layer.
    /// Clones of this library share both resident frames and stream cache.
    pub fn load_videos(
        &mut self,
        mut read: impl FnMut(&str, usize) -> Result<Vec<u8>, String>,
        warnings: &mut Vec<String>,
    ) {
        let mut remaining = MAX_ENCODED;
        let mut preload = PRELOAD;
        let mut clips = BTreeMap::new();
        let mut cache = None;
        let mut files = BTreeSet::new();
        for file in self.video_files() {
            if !files.insert(file) {
                continue;
            }
            if files.len() > 64 {
                warnings.push("display: at most 64 distinct video files".into());
                break;
            }
            let mut load = || -> Result<Clip, String> {
                let bytes = read(file, remaining)?;
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or("table video byte budget exceeded")?;
                let data = VideoClip::parse(bytes)?;
                let mut resident = Vec::new();
                let n = if data.frames.len() <= preload / data.frame_bytes() {
                    data.frames.len()
                } else {
                    if cache.is_none() {
                        cache = Some(cache::Cache::new()?);
                    }
                    usize::from(preload >= data.frame_bytes())
                };
                for index in 0..n {
                    resident.push(VideoFrame(Arc::new(data.decode_frame(index)?)));
                }
                preload -= n * data.frame_bytes();
                Ok(Clip { data, resident })
            };
            match load() {
                Ok(clip) => {
                    clips.insert(file.to_owned(), Arc::new(clip));
                }
                Err(e) => warnings.push(format!("display video {file}: {e}")),
            }
        }
        self.videos = Videos((!clips.is_empty()).then(|| Arc::new(Bank { clips, cache })));
    }
}
