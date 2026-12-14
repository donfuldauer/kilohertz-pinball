//! REQ-WEB-023. Keep the backglass and score between the header and the
//! launch/flipper controls. Work in canvas pixels, independent of device DPR.

#[derive(Clone, Copy, Debug)]
pub(crate) struct Inset {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Backglass on the right and score on the left. The portrait band is
/// shallow, so give the wider score display more of the available width.
pub(crate) fn displays(width: u32, height: u32, score_aspect: (u32, u32)) -> [Option<Inset>; 2] {
    let percent = |size: u32, n: u32| (u64::from(size) * u64::from(n) / 100) as u32;
    let (center, max_height, backglass, score) = if width >= height {
        (50, 34, 22, 22)
    } else {
        (19, 15, 37, 51)
    };
    let margin = percent(width, 3);
    let fit = |share, ratio_h, right| {
        // Whole 4:3 or 4:1 blocks preserve the topology display aspects,
        // even when the safe height limits an ultrawide viewport.
        let unit = (percent(width, share) / 4).min(percent(height, max_height) / ratio_h);
        if unit == 0 {
            return None;
        }
        let w = unit * 4;
        let h = unit * ratio_h;
        let x = if right { width - margin - w } else { margin };
        let y = percent(height, center) - h / 2;
        Some(Inset { x, y, w, h })
    };
    let (sw, sh) = score_aspect;
    let panel = if sw == 0 || sh == 0 {
        None
    } else if u64::from(sh) * 4 == u64::from(sw) {
        // Preserve the established 128x32 DMD route pixel-for-pixel.
        fit(score, 1, false)
    } else {
        // The active device owns its aspect. A 4:1 viewport would halve
        // the available size of a 16:9 LCD or an instrument panel.
        let w = percent(width, score);
        let limit = percent(height, max_height);
        let (sw, sh) = (u64::from(sw), u64::from(sh));
        let (w, h) = if u64::from(w) * sh <= u64::from(limit) * sw {
            (w, ((u64::from(w) * sh + sw / 2) / sw) as u32)
        } else {
            (((u64::from(limit) * sw + sh / 2) / sh) as u32, limit)
        };
        (w > 0 && h > 0).then(|| Inset {
            x: margin,
            y: percent(height, center) - h / 2,
            w,
            h,
        })
    };
    [fit(backglass, 3, true), panel]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_web_023_insets_clear_controls_and_each_other() {
        for (w, h) in [
            (390, 844),
            (412, 915),
            (320, 568),
            (768, 1024),
            (1080, 1920),
            (720, 3440),
        ] {
            for (w, h, top, bottom) in [(w, h, 10, 27), (h, w, 30, 69)] {
                let [Some(glass), Some(score)] = displays(w, h, (128, 32)) else {
                    panic!("missing display at {w}x{h}")
                };
                assert!(score.x + score.w < glass.x);
                assert_eq!(3 * glass.w, 4 * glass.h);
                assert_eq!(score.w, 4 * score.h);
                for r in [glass, score] {
                    assert!(r.x + r.w < w && r.w > 0 && r.h > 0);
                    assert!(r.y * 100 >= top * h && (r.y + r.h) * 100 <= bottom * h);
                }
            }
        }
        assert!(displays(1, 1, (128, 32)).iter().all(Option::is_none));
    }

    #[test]
    fn req_web_023_fit_score_device_inside_the_safe_band() {
        for (width, height) in [
            (1200, 800),
            (1920, 1080),
            (800, 540),
            (844, 390),
            (568, 320),
            (320, 568),
            (390, 844),
            (1080, 1920),
            (3440, 720),
        ] {
            let (share, limit) = if width >= height { (22, 34) } else { (51, 15) };
            for aspect in [(1920, 1080), (192, 64), (160, 120), (640, 640), (200, 480)] {
                let [Some(glass), Some(score)] = displays(width, height, aspect) else {
                    panic!("missing panel")
                };
                assert!(score.x + score.w < glass.x);
                assert!(score.w == width * share / 100 || score.h == height * limit / 100);
                let (w, h) = aspect;
                assert!((w * score.h).abs_diff(h * score.w) <= w.max(h) / 2);
                if width >= height {
                    assert!(score.x + score.w <= width / 4);
                    assert!(
                        score.y * 100 >= 32 * height && (score.y + score.h) * 100 <= 68 * height
                    );
                } else {
                    assert!(
                        score.y * 100 >= 10 * height && (score.y + score.h) * 100 <= 27 * height
                    );
                }
            }
        }
        let panel = displays(1200, 800, (1920, 1080))[1].unwrap();
        assert_eq!((panel.x, panel.y, panel.w, panel.h), (36, 326, 264, 149));
    }
}
