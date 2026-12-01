//! When the speaker has finished, judged from the level meter alone.

/// Readings arrive every ~50 ms (`capture::LEVEL_EVERY`).
const QUIET_READINGS: u32 = 30; // 1.5 s
const GIVE_UP_READINGS: u32 = 160; // 8 s
/// Loud readings, out of the last ten, that count as speech. One alone is a
/// click or a key press. They needn't be consecutive: each reading is a 10 ms
/// glimpse every 50, and from two metres away syllables fall between them.
const ONSET_READINGS: u32 = 3;
const ONSET_WINDOW: u32 = 0x3ff;
/// Speech is at least this loud and this far above the room.
const MIN_LEVEL: f32 = 0.008;
const ABOVE_ROOM: f32 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Listening,
    /// They spoke and then went quiet.
    Finished,
    /// They never spoke.
    NothingSaid,
}

#[derive(Debug)]
pub struct Silence {
    room: f32,
    /// The last readings, newest in the lowest bit: 1 is loud.
    loud: u32,
    quiet: u32,
    heard: bool,
    total: u32,
    verdict: Verdict,
}

impl Default for Silence {
    fn default() -> Self {
        Self { room: 0.004, loud: 0, quiet: 0, heard: false, total: 0, verdict: Verdict::Listening }
    }
}

impl Silence {
    /// One reading. Once it decides, the verdict no longer changes.
    pub fn push(&mut self, level: f32) -> Verdict {
        if self.verdict != Verdict::Listening {
            return self.verdict;
        }
        let level = if level.is_finite() { level.max(0.0) } else { 0.0 };
        self.total += 1;
        if level > (self.room * ABOVE_ROOM).max(MIN_LEVEL) {
            self.loud = ((self.loud << 1) | 1) & ONSET_WINDOW;
            self.quiet = 0;
            if self.loud.count_ones() >= ONSET_READINGS {
                self.heard = true;
            }
        } else {
            self.loud = (self.loud << 1) & ONSET_WINDOW;
            self.quiet += 1;
            // The room is learnt only from what isn't speech.
            self.room += (level - self.room) * 0.1;
        }
        // A steady hum louder than the first guess must not pass for speech
        // forever: the room creeps up to it, slowly enough not to eat a word.
        if level > self.room {
            self.room += (level - self.room) * 0.004;
        }
        if self.heard && self.quiet >= QUIET_READINGS {
            self.verdict = Verdict::Finished;
        } else if !self.heard && self.total >= GIVE_UP_READINGS {
            self.verdict = Verdict::NothingSaid;
        }
        self.verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(levels: impl IntoIterator<Item = f32>) -> (Verdict, usize) {
        let mut s = Silence::default();
        for (i, l) in levels.into_iter().enumerate() {
            let v = s.push(l);
            if v != Verdict::Listening {
                return (v, i + 1);
            }
        }
        (Verdict::Listening, 0)
    }
    /// Syllables: loud and soft readings alternating.
    fn speech(n: usize, level: f32) -> impl Iterator<Item = f32> {
        (0..n).map(move |i| if i % 6 < 4 { level } else { level * 0.1 })
    }

    #[test]
    fn it_finishes_a_second_and_a_half_after_the_last_word() {
        let (v, at) = run(std::iter::repeat_n(0.002, 20).chain(speech(58, 0.08)).chain(std::iter::repeat_n(0.002, 100)));
        assert_eq!(v, Verdict::Finished);
        assert!((78 + 28..=78 + 32).contains(&at), "at {at}");
    }

    #[test]
    fn a_pause_to_think_does_not_cut_you_off() {
        let (v, _) = run(speech(40, 0.08).chain(std::iter::repeat_n(0.002, 24)).chain(speech(40, 0.08)));
        assert_eq!(v, Verdict::Listening);
    }

    #[test]
    fn a_quiet_voice_counts() {
        assert_eq!(run(speech(40, 0.02).chain(std::iter::repeat_n(0.001, 60))).0, Verdict::Finished);
    }

    #[test]
    fn silence_alone_gives_up_instead_of_listening_forever() {
        assert_eq!(run(std::iter::repeat_n(0.002, 400)), (Verdict::NothingSaid, 160));
    }

    #[test]
    fn a_key_press_is_not_speech() {
        let clicks = (0..400).map(|i| if i % 40 == 0 { 0.2 } else { 0.002 });
        assert_eq!(run(clicks).0, Verdict::NothingSaid);
    }

    #[test]
    fn a_short_phrase_heard_in_glimpses_counts() {
        let far = [0.002, 0.02, 0.003, 0.018, 0.004, 0.002, 0.025, 0.003].into_iter();
        assert_eq!(run(far.chain(std::iter::repeat_n(0.002, 60))).0, Verdict::Finished);
    }

    #[test]
    fn it_still_finishes_over_a_fan() {
        let (v, _) = run(std::iter::repeat_n(0.012, 400).take(60).chain(speech(60, 0.15)).chain(std::iter::repeat_n(0.012, 600)));
        assert_eq!(v, Verdict::Finished);
    }

    #[test]
    fn nonsense_readings_are_silence() {
        assert_eq!(run(std::iter::repeat_n(f32::NAN, 400)).0, Verdict::NothingSaid);
    }
}
