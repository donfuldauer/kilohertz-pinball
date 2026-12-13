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
pub(crate) fn displays(width: u32, height: u32) -> [Option<Inset>; 2] {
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
    [fit(backglass, 3, true), fit(score, 1, false)]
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
                let [Some(glass), Some(score)] = displays(w, h) else {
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
        assert!(displays(1, 1).iter().all(Option::is_none));
    }
}
