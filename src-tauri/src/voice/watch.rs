//! Which terminals the bubble sent something to, so it can say when each has
//! finished: once, and only for a turn that came after the text.

use std::collections::HashMap;

/// The echo of the text itself is output too: a terminal that goes quiet this
/// soon after has not done anything yet.
pub const GRACE_MS: u64 = 3_000;
/// Nobody wants to hear about a turn from this long ago.
pub const FORGET_AFTER_MS: u64 = 2 * 60 * 60 * 1000;

#[derive(Debug, Default)]
pub struct Watch {
    sent_at: HashMap<String, u64>,
}

impl Watch {
    pub fn sent(&mut self, ids: impl IntoIterator<Item = String>, now: u64) {
        for id in ids {
            self.sent_at.insert(id, now);
        }
    }

    /// The user typed into it, or it was closed or replaced: whatever happens
    /// next is no longer the bubble's to announce.
    pub fn forget(&mut self, id: &str) {
        self.sent_at.remove(id);
    }

    /// The terminal went quiet. True the first time, for a watched terminal.
    pub fn finished(&mut self, id: &str, now: u64) -> bool {
        self.sent_at.retain(|_, at| now.saturating_sub(*at) < FORGET_AFTER_MS);
        match self.sent_at.get(id) {
            Some(at) if now.saturating_sub(*at) >= GRACE_MS => {
                self.sent_at.remove(id);
                true
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.sent_at.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watching(ids: &[&str]) -> Watch {
        let mut w = Watch::default();
        w.sent(ids.iter().map(|s| s.to_string()), 1_000);
        w
    }

    #[test]
    fn it_announces_once_per_text() {
        let mut w = watching(&["a"]);
        assert!(w.finished("a", 60_000));
        assert!(!w.finished("a", 120_000));
    }

    #[test]
    fn only_terminals_it_sent_to() {
        let mut w = watching(&["a"]);
        assert!(!w.finished("b", 60_000));
        assert!(w.finished("a", 60_000));
    }

    #[test]
    fn the_echo_of_the_text_is_not_the_end_of_the_turn() {
        let mut w = watching(&["a"]);
        assert!(!w.finished("a", 2_000));
        assert!(w.finished("a", 9_000), "and the real end still counts");
    }

    #[test]
    fn typing_into_it_or_closing_it_cancels_the_notice() {
        let mut w = watching(&["a", "b"]);
        w.forget("a");
        assert!(!w.finished("a", 60_000));
        assert!(w.finished("b", 60_000));
    }

    #[test]
    fn sending_again_starts_the_grace_again() {
        let mut w = watching(&["a"]);
        w.sent(["a".to_string()], 50_000);
        assert!(!w.finished("a", 51_000));
        assert!(w.finished("a", 54_000));
    }

    #[test]
    fn old_texts_are_dropped() {
        let mut w = watching(&["a"]);
        assert!(!w.finished("a", FORGET_AFTER_MS + 5_000));
        assert!(w.is_empty());
    }
}
