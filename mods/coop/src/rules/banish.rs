// MIT License
//
// Copyright © 2026 Yume-13
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Upgrades banished for every co-op run, each on the games it names: Last
//! Stand on both, the Challenger on the joining game.
//!
//! Each game calls the game's own `banishMod(mod)` as `oPowers` once per run,
//! at the run's first tick past the start gate.
//! * `oPowers.banishMods` is made by `oPowers_Create_0`: each run has a new one.
//! * `addModIfValid` refuses a banished mod. The game's banished row shows it.
//! * Each upgrade screen removes the banished mods from its wild pools, the
//!   only offer of `mChallenger`.

#![forbid(unsafe_code)]

/// The games a session banish applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// The host's game and the joining game.
    Both,
    /// The joining game only.
    Joining,
}

/// An upgrade object banished in every co-op run, on the games of `whose`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Banish {
    pub object: &'static str,
    pub whose: Whose,
}

/// The upgrades banished in every co-op run.
pub const SESSION_BANISHED: &[Banish] = &[
    Banish {
        object: "mLastStand",
        whose: Whose::Both,
    },
    // The Challenger spawns on the game where it is picked, and a joining
    // game makes no enemies.
    Banish {
        object: "mChallenger",
        whose: Whose::Joining,
    },
];

/// The upgrades this game banishes in a co-op run, by its role.
pub fn banished_here(is_host: bool) -> impl Iterator<Item = &'static str> {
    SESSION_BANISHED
        .iter()
        .filter(move |b| b.whose == Whose::Both || !is_host)
        .map(|b| b.object)
}

/// Once per run: true the first time it is asked with `ready` for a run
/// key, false until the key changes.
#[derive(Debug, Default)]
pub struct RunLatch<K: PartialEq + Copy> {
    done: Option<K>,
}

impl<K: PartialEq + Copy> RunLatch<K> {
    /// Whether to act now for run `key`: `ready` (a co-op run, its gate
    /// past) and not yet done for this key.
    pub fn due(&mut self, key: K, ready: bool) -> bool {
        if !ready || self.done == Some(key) {
            return false;
        }
        self.done = Some(key);
        true
    }

    /// The run ended (menu): the next run is due again even with the same
    /// key.
    pub fn reset(&mut self) {
        self.done = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_per_run_and_only_when_ready() {
        let mut l = RunLatch::default();
        assert!(!l.due(1u32, false), "gate still holding");
        assert!(l.due(1, true));
        assert!(!l.due(1, true), "once");
        assert!(l.due(2, true), "the next run");
        l.reset();
        assert!(l.due(2, true), "after the menu, again");
    }

    /// Last Stand is banished on both games, the Challenger on the joining
    /// game only.
    #[test]
    fn each_role_banishes_its_own_list() {
        let host: Vec<_> = banished_here(true).collect();
        let joining: Vec<_> = banished_here(false).collect();
        assert_eq!(host, ["mLastStand"]);
        assert_eq!(joining, ["mLastStand", "mChallenger"]);
    }

    /// The rule applies once per co-op run past the start gate, by the role
    /// then. A solo run banishes nothing.
    #[test]
    fn a_run_banishes_by_the_role_it_starts_with() {
        let mut latch = RunLatch::default();
        let mut run = |key: u32, coop_run_past_gate: bool, is_host: bool| -> Vec<&str> {
            if latch.due(key, coop_run_past_gate) {
                banished_here(is_host).collect()
            } else {
                Vec::new()
            }
        };
        assert!(run(1, false, false).is_empty(), "at the start gate");
        assert_eq!(run(1, true, false), ["mLastStand", "mChallenger"]);
        assert!(run(1, true, false).is_empty(), "once a run");
        assert!(run(2, false, false).is_empty(), "a solo run");
        assert_eq!(run(3, true, true), ["mLastStand"], "a run as host");
    }
}
