//! Last score reports to reapply after a renderer quality change.

/// Player IDs are bytes, including in user-authored games. Allocate all slots
/// once on table load. A previously unseen player never grows the cache during
/// play. Each table owns a fresh cache, so swapping out a replay preserves it.
pub(crate) struct Scores(Box<[Option<(i64, u64)>; 256]>);

impl Default for Scores {
    fn default() -> Self {
        Self(Box::new([None; 256]))
    }
}

impl Scores {
    pub(crate) fn record(&mut self, player: u8, score: i64, tick: u64) {
        self.0[usize::from(player)] = Some((score, tick));
    }

    /// Match the original ascending key order, preserving explicitly reported
    /// zero scores while skipping players who have never reported.
    pub(crate) fn reports(&self) -> impl Iterator<Item = (u8, i64, u64)> + '_ {
        (u8::MIN..=u8::MAX)
            .zip(self.0.iter())
            .filter_map(|(id, slot)| slot.map(|(score, tick)| (id, score, tick)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_web_015_quality_change_restores_only_reported_players_in_order() {
        let mut scores = Scores::default();
        assert_eq!(scores.reports().next(), None);
        scores.record(255, 520, 1);
        scores.record(1, -9, 2);
        scores.record(0, 0, 3);
        scores.record(255, i64::MAX, 4);
        let expected = [(0, 0, 3), (1, -9, 2), (255, i64::MAX, 4)];
        assert!(scores.reports().eq(expected));
        // Replay and table changes install a fresh renderer state. Restoring
        // the live table must not pick up a replay's reports.
        let live = std::mem::take(&mut scores);
        assert_eq!(scores.reports().next(), None);
        scores.record(104, 1024, 8);
        assert!(scores.reports().eq([(104, 1024, 8)]));
        assert!(live.reports().eq(expected));
    }
}
