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

//! The game's side of the upgrade screen, for the rules' tests: what the game
//! does after a pick, an Esc or the rules' release.
//!
//! * `confirmUpgrade` takes one level and clears `upgradeCancelled`.
//! * `declineUpgrade` (Esc) keeps the levels, and the game does not chain
//!   again until the next pick.
//! * Both, and the rules' release, end in `leaveUpgrade`. It chains into
//!   `gotoUpgrade` while a level waits, nothing cancelled the chain, the player
//!   has no Ataraxia and upgrade chaining is on. Otherwise it defers
//!   `leaveUpgradeDeferred`.
//! * A level-granting pick's alarm adds its levels before `leaveUpgrade` runs.
//! * `gotoUpgrade` opens a screen only with a level to take (`levelup >= 1`).

#![forbid(unsafe_code)]

use std::time::Instant;

use super::{Observed, Rules};

/// One game's upgrade state as the game keeps it.
#[derive(Debug, Clone, Copy)]
pub(super) struct UpgradeGame {
    /// `global.levelup`.
    pub(super) levels: u32,
    /// `mAtaraxia` in `playerMods` (sticky once seen).
    pub(super) ataraxia: bool,
    /// Upgrade chaining on (the setting off).
    pub(super) chaining: bool,
    /// No chain until the next pick: after a Void pick or a decline.
    pub(super) cancelled: bool,
}

impl Default for UpgradeGame {
    /// No level to take, and the game's default setting (chaining on).
    fn default() -> Self {
        Self {
            levels: 0,
            ataraxia: false,
            chaining: true,
            cancelled: false,
        }
    }
}

/// `leaveUpgrade`'s branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leave {
    /// Straight into `gotoUpgrade`: a new screen, no `leaveUpgradeDeferred`.
    Chains,
    /// `leaveUpgradeDeferred` deferred (the rules may skip it: the card).
    Defers,
}

/// What came of leaving a screen or the card ([`answer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// It chained into a new screen. True when `upgrade_opened` fades it in.
    Chained(bool),
    /// `leaveUpgradeDeferred`, skipped by the rules: held on the card.
    Held,
    /// `leaveUpgradeDeferred` ran: back in play.
    Gone,
}

impl UpgradeGame {
    /// A game with `levels` to take.
    pub(super) fn with_levels(levels: u32) -> Self {
        Self {
            levels,
            ..Self::default()
        }
    }

    /// What the game shows this frame: `o` with its levels and Ataraxia.
    /// Ataraxia once seen stays.
    pub(super) fn shown(&mut self, o: Observed) -> Observed {
        self.ataraxia |= o.ataraxia;
        Observed {
            levelup: Some(f64::from(self.levels)),
            ataraxia: self.ataraxia,
            ..o
        }
    }

    /// `leaveUpgrade`, now.
    fn leaves(self) -> Leave {
        if self.levels > 0 && !self.cancelled && !self.ataraxia && self.chaining {
            Leave::Chains
        } else {
            Leave::Defers
        }
    }

    /// The player picks: `confirmUpgrade` takes a level and clears the
    /// cancel, then `leaveUpgrade`.
    pub(super) fn pick(&mut self) -> Leave {
        self.levels = self.levels.saturating_sub(1);
        self.cancelled = false;
        self.leaves()
    }

    /// The player picks an upgrade that grants `granted` levels, such as
    /// Grandeur (two) or Transmogrification (one).
    pub(super) fn pick_granting(&mut self, granted: u32) -> Leave {
        self.levels = self.levels.saturating_sub(1) + granted;
        self.cancelled = false;
        self.leaves()
    }

    /// The player backs out with Esc (`declineUpgrade`): the levels stay,
    /// and no chain until the next pick.
    pub(super) fn decline(&mut self) -> Leave {
        self.cancelled = true;
        self.leaves()
    }

    /// The rules' `ReleaseUpgrade` (`leaveUpgrade` as `oController`).
    pub(super) fn release(self) -> Leave {
        self.leaves()
    }

    /// Whether the rules' `GotoUpgrade` opens a screen (its level guard).
    pub(super) fn opens(self) -> bool {
        self.levels >= 1
    }
}

/// The rules' hooks on the game's branch: a chain reaches `upgrade_opened`,
/// a deferral `upgrade_leaving` (true holds the card).
pub(super) fn answer(leave: Leave, r: &mut Rules, t: Instant) -> Left {
    match leave {
        Leave::Chains => Left::Chained(r.upgrade_opened()),
        Leave::Defers if r.upgrade_leaving(t) => Left::Held,
        Leave::Defers => Left::Gone,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leave_upgrade_chains_only_with_a_level_and_nothing_against_it() {
        let mut g = UpgradeGame::with_levels(2);
        assert_eq!(g.pick(), Leave::Chains, "a level left");
        assert_eq!(g.pick(), Leave::Defers, "the last level");
        assert_eq!(g.release(), Leave::Defers);
        g.levels = 1;
        assert_eq!(g.release(), Leave::Chains, "a level came on the card");
        assert_eq!(g.decline(), Leave::Defers, "Esc keeps the level");
        assert_eq!(g.release(), Leave::Defers, "no chain after a decline");
        assert_eq!(g.levels, 1);
        g.levels = 2;
        assert_eq!(g.pick(), Leave::Chains, "a pick clears it");
        let mut grand = UpgradeGame::with_levels(1);
        assert_eq!(grand.pick_granting(2), Leave::Chains, "Grandeur's two");
        assert_eq!(grand.levels, 2);
        let mut a = UpgradeGame::with_levels(2);
        a.shown(Observed {
            ataraxia: true,
            ..Observed::default()
        });
        assert_eq!(a.pick(), Leave::Defers, "Ataraxia");
        let off = UpgradeGame {
            chaining: false,
            ..UpgradeGame::with_levels(1)
        };
        assert_eq!(off.release(), Leave::Defers, "chaining off");
        assert!(off.opens() && !UpgradeGame::default().opens());
    }
}
