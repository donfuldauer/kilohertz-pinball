//! A small, bounded PNG reader for font sheets (untrusted bundle content,
//! R11 / D25).
//!
//! `pin_assetgen` has no image-decoding dependency (it stays a light
//! dependency of `pin_render`, `pin_sim` and the web build; DECISIONS "#132 —
//! Font sheet loading"), so this module decodes PNG itself with the crate's
//! `flate2` and `crc32fast`. It supports every standard non-animated PNG
//! form: colour types 0, 2, 3, 4 and 6 at every legal bit depth,
//! non-interlaced and Adam7, `PLTE` and `tRNS`. Each pixel is reduced to an
//! 8-bit luma and an 8-bit alpha, with the luma weights of the `image`
//! crate's `to_luma8` (Rec. 709: `(2126 R + 7152 G + 722 B) / 10000`).
//!
//! Bounds: the caller checks the IHDR size before calling [`decode`]; the
//! decoder itself caps width × height at [`MAX_PIXELS`] and inflates at most
//! the exact byte count the image needs, so a decode bomb costs no more than
//! a valid image of the same size. Every malformed input is an `Err`, never a
//! panic.

use std::io::Read;

/// Largest image (width × height) the decoder accepts.
pub(super) const MAX_PIXELS: u64 = 1 << 20;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// A decoded image: one luma and one alpha byte per pixel, row-major.
pub(super) struct Decoded {
    pub width: u32,
    pub height: u32,
    pub luma: Vec<u8>,
    pub alpha: Vec<u8>,
}

/// Width and height from the IHDR chunk in the first 24 bytes, without
/// decoding anything. `Err` when the bytes do not start like a PNG.
pub(super) fn ihdr_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 24 {
        return Err(format!("{} bytes is too short for a PNG", bytes.len()));
    }
    if bytes[..8] != SIGNATURE {
        return Err("missing PNG signature".into());
    }
    if &bytes[12..16] != b"IHDR" {
        return Err("first chunk is not IHDR".into());
    }
    Ok((be32(&bytes[16..20]), be32(&bytes[20..24])))
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

struct Header {
    width: u32,
    height: u32,
    depth: u8,
    color: u8,
    interlace: bool,
}

impl Header {
    fn channels(&self) -> usize {
        match self.color {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        }
    }

    fn bits_per_pixel(&self) -> usize {
        self.channels() * usize::from(self.depth)
    }

    /// Bytes of one unfiltered row of `w` pixels.
    fn stride(&self, w: u32) -> usize {
        (w as usize * self.bits_per_pixel()).div_ceil(8)
    }
}

fn parse_header(data: &[u8]) -> Result<Header, String> {
    if data.len() != 13 {
        return Err(format!("IHDR of {} bytes", data.len()));
    }
    let h = Header {
        width: be32(&data[0..4]),
        height: be32(&data[4..8]),
        depth: data[8],
        color: data[9],
        interlace: data[12] == 1,
    };
    if h.width == 0 || h.height == 0 {
        return Err("zero image size".into());
    }
    if u64::from(h.width) * u64::from(h.height) > MAX_PIXELS {
        return Err(format!("image {}x{} is too large", h.width, h.height));
    }
    let depth_ok = match h.color {
        0 => matches!(h.depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(h.depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(h.depth, 8 | 16),
        c => return Err(format!("colour type {c}")),
    };
    if !depth_ok {
        return Err(format!("bit depth {} for colour type {}", h.depth, h.color));
    }
    if data[10] != 0 || data[11] != 0 || data[12] > 1 {
        return Err("unknown compression, filter or interlace method".into());
    }
    Ok(h)
}

/// Adam7 passes `(x0, y0, dx, dy)`; a non-interlaced image is one pass.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

fn passes(h: &Header) -> Vec<(u32, u32, u32, u32, u32, u32)> {
    let list: &[(u32, u32, u32, u32)] = if h.interlace { &ADAM7 } else { &[(0, 0, 1, 1)] };
    list.iter()
        .filter_map(|&(x0, y0, dx, dy)| {
            let pw = (h.width.saturating_sub(x0)).div_ceil(dx);
            let ph = (h.height.saturating_sub(y0)).div_ceil(dy);
            (pw > 0 && ph > 0).then_some((x0, y0, dx, dy, pw, ph))
        })
        .collect()
}

/// Decodes a PNG to luma and alpha. Never panics.
pub(super) fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    if bytes.len() < 8 || bytes[..8] != SIGNATURE {
        return Err("missing PNG signature".into());
    }
    let mut pos = 8usize;
    let mut header: Option<Header> = None;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut ended = false;
    while pos < bytes.len() {
        let rest = &bytes[pos..];
        if rest.len() < 12 {
            return Err("truncated chunk".into());
        }
        let len = be32(&rest[0..4]) as usize;
        let kind = &rest[4..8];
        let Some(total) = len.checked_add(12).filter(|&t| t <= rest.len()) else {
            return Err("chunk runs past the end".into());
        };
        let data = &rest[8..8 + len];
        let crc = be32(&rest[8 + len..total]);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(kind);
        hasher.update(data);
        if hasher.finalize() != crc {
            return Err(format!("CRC mismatch in {}", String::from_utf8_lossy(kind)));
        }
        pos += total;
        match kind {
            b"IHDR" => {
                if header.is_some() {
                    return Err("second IHDR".into());
                }
                header = Some(parse_header(data)?);
            }
            _ if header.is_none() => return Err("first chunk is not IHDR".into()),
            b"PLTE" => {
                if !data.len().is_multiple_of(3) || data.len() > 256 * 3 {
                    return Err("bad PLTE length".into());
                }
                palette = data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            }
            b"tRNS" => trns = data.to_vec(),
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                ended = true;
                break;
            }
            _ => {
                // Ancillary chunks are skipped; an unknown critical chunk
                // (uppercase first letter) cannot be ignored safely.
                if kind[0].is_ascii_uppercase() {
                    return Err(format!(
                        "unknown critical chunk {}",
                        String::from_utf8_lossy(kind)
                    ));
                }
            }
        }
    }
    let h = header.ok_or("no IHDR")?;
    if !ended {
        return Err("no IEND".into());
    }
    if h.color == 3 && palette.is_empty() {
        return Err("palette image without PLTE".into());
    }
    let passes = passes(&h);
    let mut need = 0usize;
    for &(_, _, _, _, pw, ph) in &passes {
        need += (h.stride(pw) + 1) * ph as usize;
    }
    let mut raw = Vec::with_capacity(need);
    flate2::read::ZlibDecoder::new(idat.as_slice())
        .take(need as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("inflate: {e}"))?;
    if raw.len() < need {
        return Err(format!("image data {} of {need} bytes", raw.len()));
    }
    let n = h.width as usize * h.height as usize;
    let mut out = Decoded {
        width: h.width,
        height: h.height,
        luma: vec![0; n],
        alpha: vec![255; n],
    };
    let bpp = h.bits_per_pixel().div_ceil(8).max(1);
    let mut off = 0usize;
    for (x0, y0, dx, dy, pw, ph) in passes {
        let stride = h.stride(pw);
        let mut prev = vec![0u8; stride];
        let mut cur = vec![0u8; stride];
        for j in 0..ph {
            let filter = raw[off];
            cur.copy_from_slice(&raw[off + 1..off + 1 + stride]);
            off += stride + 1;
            unfilter(filter, bpp, &prev, &mut cur)?;
            for i in 0..pw {
                let (l, a) = pixel(&h, &cur, i as usize, &palette, &trns)?;
                let (x, y) = (x0 + i * dx, y0 + j * dy);
                let o = y as usize * h.width as usize + x as usize;
                out.luma[o] = l;
                out.alpha[o] = a;
            }
            core::mem::swap(&mut prev, &mut cur);
        }
    }
    Ok(out)
}

fn unfilter(filter: u8, bpp: usize, prev: &[u8], cur: &mut [u8]) -> Result<(), String> {
    match filter {
        0 => {}
        1 => {
            for i in bpp..cur.len() {
                cur[i] = cur[i].wrapping_add(cur[i - bpp]);
            }
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(p);
            }
        }
        3 => {
            for i in 0..cur.len() {
                let a = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
                cur[i] = cur[i].wrapping_add(((a + u16::from(prev[i])) / 2) as u8);
            }
        }
        4 => {
            for i in 0..cur.len() {
                let a = if i >= bpp { cur[i - bpp] } else { 0 };
                let c = if i >= bpp { prev[i - bpp] } else { 0 };
                cur[i] = cur[i].wrapping_add(paeth(a, prev[i], c));
            }
        }
        f => return Err(format!("filter type {f}")),
    }
    Ok(())
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Sample `k` (0-based, in channel units) of a row, as the raw value.
fn sample(h: &Header, row: &[u8], k: usize) -> u16 {
    match h.depth {
        16 => u16::from_be_bytes([row[2 * k], row[2 * k + 1]]),
        8 => u16::from(row[k]),
        d => {
            let d = usize::from(d);
            let bit = k * d;
            let byte = row[bit / 8];
            let shift = 8 - d - bit % 8;
            u16::from((byte >> shift) & ((1u8 << d) - 1))
        }
    }
}

/// A raw sample scaled to 8 bits.
fn to8(h: &Header, v: u16) -> u8 {
    match h.depth {
        16 => ((u32::from(v) * 255 + 32_767) / 65_535) as u8,
        8 => v as u8,
        d => (u32::from(v) * 255 / ((1u32 << d) - 1)) as u8,
    }
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b)) / 10_000) as u8
}

/// Luma and alpha of pixel `i` of an unfiltered row.
fn pixel(
    h: &Header,
    row: &[u8],
    i: usize,
    palette: &[[u8; 3]],
    trns: &[u8],
) -> Result<(u8, u8), String> {
    let c = h.channels();
    let s = |k: usize| sample(h, row, i * c + k);
    let key = |k: usize| {
        trns.get(2 * k..2 * k + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    Ok(match h.color {
        0 => {
            let v = s(0);
            let a = if key(0) == Some(v) { 0 } else { 255 };
            (to8(h, v), a)
        }
        2 => {
            let (r, g, b) = (s(0), s(1), s(2));
            let keyed = key(0) == Some(r) && key(1) == Some(g) && key(2) == Some(b);
            (
                luma(to8(h, r), to8(h, g), to8(h, b)),
                if keyed { 0 } else { 255 },
            )
        }
        3 => {
            let idx = usize::from(s(0));
            let [r, g, b] = *palette
                .get(idx)
                .ok_or_else(|| format!("palette index {idx} out of range"))?;
            (luma(r, g, b), trns.get(idx).copied().unwrap_or(255))
        }
        4 => (to8(h, s(0)), to8(h, s(1))),
        _ => (luma(to8(h, s(0)), to8(h, s(1)), to8(h, s(2))), to8(h, s(3))),
    })
}

/// The Paeth predictor, for tests that build filtered scanlines.
#[cfg(test)]
pub(super) fn tests_paeth(a: u8, b: u8, c: u8) -> u8 {
    paeth(a, b, c)
}
