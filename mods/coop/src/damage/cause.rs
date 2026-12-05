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

//! Which local hull changes on a copy are the joining player's (pure part;
//! the hooks are in [`super::glue`]). Only those cross the network; every
//! other local change to a copy's hull is the host's and is put back at once.
//! Each hull writer ([`super::sites::AUDIT_SITES`]) is bracketed, its context
//! decided from the call's `self` and `other`, its changes taken from a read
//! of `hull` before and after ([`super::scope`]):
//!
//! * [`Ctx::Player`]: `self` or `other` is player-side (the mirror's rule).
//! * [`Ctx::Chained`]: `self` is not a measured copy and took a player-side
//!   hit this frame or the last (a part passing damage to its leader).
//! * [`Ctx::Status`]: a status tick on a copy the local player has hit.
//! * [`Ctx::Host`]: everything else.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use super::nest::Nest;
use super::scope::Hulls;

/// Changes below this are float noise.
const EPS: f64 = 1e-3;

/// Why a bracketed call's changes count as the player's, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctx {
    Player,
    Chained,
    Status,
    Host,
}

impl Ctx {
    /// Whether changes made in this context are the joining player's.
    #[must_use]
    pub fn counts(self) -> bool {
        self != Self::Host
    }

    fn index(self) -> usize {
        match self {
            Self::Player => 0,
            Self::Chained => 1,
            Self::Status => 2,
            Self::Host => 3,
        }
    }
}

/// Per source function: hull lowered on copies in each context (`Host`:
/// put back), and how many changes were put back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceRow {
    pub lowered: [f64; 4],
    pub restored_events: u64,
}

/// What was done to an instance inside a bracket.
#[derive(Debug, Clone, Copy, Default)]
struct Inside {
    /// Change made by nested brackets that counted.
    counted: f64,
    /// The mod's own writes.
    own: f64,
}

impl std::ops::AddAssign for Inside {
    fn add_assign(&mut self, o: Self) {
        self.counted += o.counted;
        self.own += o.own;
    }
}

fn denoised(v: f64) -> f64 {
    if v.abs() > EPS { v } else { 0.0 }
}

/// See the module docs.
#[derive(Debug, Default)]
pub struct Causes {
    nest: Nest<usize, Inside>,
    frame: u64,
    /// Instance key -> last frame a counted change lowered its hull.
    hit: HashMap<usize, u64>,
    /// Copies the local player has damaged (status ticks count on these).
    touched: HashSet<usize>,
    rows: HashMap<u16, SourceRow>,
    /// Per instance: hull the counted contexts took off since its last
    /// measurement (and the frame of the last), for [`Self::take_counted`].
    counted: HashMap<usize, (f64, u64)>,
    /// Drops the measurement saw that no counted context explains (not
    /// reported: a cause outside every bracket is not the player's).
    unexplained: (u64, f64),
    missed: Missed,
}

/// What brackets of their call's own instances missed, by a read of every
/// `oSolid` (the audit).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Missed {
    /// Brackets checked.
    pub checked: u64,
    /// Missed changes on copies, their hull, and those in a context that
    /// counts.
    pub changes: u64,
    pub hull: f64,
    pub counted: u64,
    /// Per source function: such changes.
    pub by_source: HashMap<u16, u64>,
    /// Such changes on instances that are not copies.
    pub others: u64,
}

impl Causes {
    /// An empty attribution.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A new game frame (the taint window is this frame and the last).
    pub fn begin_frame(&mut self, frame: u64) {
        self.frame = frame;
        self.nest.clear();
        self.hit.retain(|_, f| frame.saturating_sub(*f) <= 1);
        self.counted.retain(|_, c| frame.saturating_sub(c.1) <= 2);
    }

    /// Whether `key` took a counted hit this frame or the last.
    #[must_use]
    pub fn hit_lately(&self, key: usize) -> bool {
        self.hit
            .get(&key)
            .is_some_and(|f| self.frame.saturating_sub(*f) <= 1)
    }

    /// Whether the local player has damaged `key` before.
    #[must_use]
    pub fn touched(&self, key: usize) -> bool {
        self.touched.contains(&key)
    }

    /// The local player's status reached `key` without a hull change (a
    /// corrosion spread): its status ticks there are the player's.
    pub fn touch(&mut self, key: usize) {
        self.touched.insert(key);
    }

    /// An instance left the game (its key may be reused).
    pub fn forget(&mut self, key: usize) {
        self.hit.remove(&key);
        self.touched.remove(&key);
        self.counted.remove(&key);
    }

    /// A bracketed call begins.
    pub fn enter(&mut self) {
        self.nest.enter();
    }

    /// The mod wrote `delta` to `key`'s hull (not a game cause).
    pub fn own_write(&mut self, key: usize, delta: f64) {
        if delta.abs() > EPS {
            self.nest.add(
                key,
                Inside {
                    counted: 0.0,
                    own: delta,
                },
            );
        }
    }

    /// A bracketed call of `src` in context `ctx` ended. `is_copy`: whether
    /// an instance is a measured copy. Returns the hulls to put back
    /// (`Host` changes on copies), as (key, hull).
    pub fn leave(
        &mut self,
        src: u16,
        ctx: Ctx,
        before: &Hulls,
        after: &Hulls,
        is_copy: &dyn Fn(usize) -> bool,
    ) -> Vec<(usize, f64)> {
        let child = self.nest.leave(|k| before.get(k).is_some());
        let mut restore = Vec::new();
        for (key, b) in before.iter() {
            let Some(a) = after.get(key) else { continue };
            if !(a.is_finite() && b.is_finite()) {
                continue;
            }
            let Inside {
                counted: nested,
                own,
            } = child.get(&key).copied().unwrap_or_default();
            let mine = a - b - own - nested;
            // On to the bracket around it: the mod's own writes, and what
            // counted.
            let up = Inside {
                counted: denoised(if ctx.counts() { mine + nested } else { nested }),
                own: denoised(own),
            };
            if up.counted != 0.0 || up.own != 0.0 {
                self.nest.add(key, up);
            }
            if ctx.counts() {
                if mine < -EPS {
                    self.hit.insert(key, self.frame);
                    let c = self.counted.entry(key).or_insert((0.0, self.frame));
                    c.0 += -mine;
                    c.1 = self.frame;
                    if is_copy(key) {
                        self.touched.insert(key);
                        self.row(src).lowered[ctx.index()] += -mine;
                    }
                }
                continue;
            }
            if mine.abs() <= EPS || !is_copy(key) {
                continue;
            }
            let r = self.row(src);
            r.restored_events += 1;
            if mine < 0.0 {
                r.lowered[Ctx::Host.index()] += -mine;
            }
            restore.push((key, a - mine));
        }
        restore
    }

    /// The audit's check of a bracket of its call's own instances, before its
    /// [`Self::leave`]. Returns how many changes on copies it missed
    /// ([`Self::missed`]).
    pub fn witness(
        &mut self,
        src: u16,
        ctx: Ctx,
        read: &Hulls,
        all_before: &HashMap<usize, f64>,
        all_after: &HashMap<usize, f64>,
        is_copy: &dyn Fn(usize) -> bool,
    ) -> u64 {
        if !self.nest.open() {
            return 0;
        }
        let mut n = 0;
        for (&key, &b) in all_before {
            if read.get(key).is_some() {
                continue;
            }
            let Some(&a) = all_after.get(&key) else {
                continue;
            };
            if !(a.is_finite() && b.is_finite()) {
                continue;
            }
            let inside = self.nest.inside(key);
            let mine = a - b - inside.own - inside.counted;
            if mine.abs() <= EPS {
                continue;
            }
            if is_copy(key) {
                n += 1;
                self.missed.hull += mine.abs();
            } else {
                self.missed.others += 1;
            }
        }
        self.missed.checked += 1;
        self.missed.changes += n;
        if n > 0 {
            if ctx.counts() {
                self.missed.counted += n;
            }
            *self.missed.by_source.entry(src).or_default() += n;
        }
        n
    }

    /// What [`Self::witness`] found so far.
    #[must_use]
    pub fn missed(&self) -> &Missed {
        &self.missed
    }

    fn row(&mut self, src: u16) -> &mut SourceRow {
        self.rows.entry(src).or_default()
    }

    /// A copy's measurement: the hull counted contexts took off it since the
    /// last one (the rest of `drop` is counted as unexplained).
    pub fn take_counted(&mut self, key: usize, drop: f64) -> f64 {
        let counted = self.counted.remove(&key).map_or(0.0, |c| c.0);
        if drop > counted + EPS {
            self.unexplained.0 += 1;
            self.unexplained.1 += drop - counted;
        }
        counted
    }

    /// Drops no counted context explains: (events, hull).
    #[must_use]
    pub fn unexplained(&self) -> (u64, f64) {
        self.unexplained
    }

    /// Totals: hull lowered on copies per context (player, chained, status,
    /// host-owned and put back) and the changes put back.
    #[must_use]
    pub fn totals(&self) -> ([f64; 4], u64) {
        let mut t = [0.0; 4];
        let mut n = 0;
        for r in self.rows.values() {
            for (a, b) in t.iter_mut().zip(r.lowered) {
                *a += b;
            }
            n += r.restored_events;
        }
        (t, n)
    }

    /// Per source, sorted by host-owned hull put back (largest first).
    #[must_use]
    pub fn rows(&self) -> Vec<(u16, SourceRow)> {
        let mut v: Vec<(u16, SourceRow)> = self.rows.iter().map(|(k, r)| (*k, r.clone())).collect();
        v.sort_by(|a, b| {
            b.1.lowered[3]
                .total_cmp(&a.1.lowered[3])
                .then(a.0.cmp(&b.0))
        });
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read of every `oSolid`.
    fn m(v: &[(usize, f64)]) -> Hulls {
        Hulls::All(v.iter().copied().collect())
    }

    /// A read of the call's own instances.
    fn own(a: Option<(usize, f64)>, b: Option<(usize, f64)>) -> Hulls {
        Hulls::Own([a, b])
    }

    #[test]
    fn a_read_of_the_calls_own_instances_attributes_as_a_read_of_all() {
        let copy = |k: usize| k == 1 || k == 2;
        let run = |wide: bool| {
            let mut c = Causes::new();
            c.begin_frame(10);
            let ends = |b: [(usize, f64); 2], a: [(usize, f64); 2]| {
                if wide {
                    let rest = [(5, 70.0), (6, 80.0)];
                    (
                        m(&[b[0], b[1], rest[0], rest[1]]),
                        m(&[a[0], a[1], rest[0], rest[1]]),
                    )
                } else {
                    (own(Some(b[0]), Some(b[1])), own(Some(a[0]), Some(a[1])))
                }
            };
            c.enter();
            let (b, a) = ends([(1, 100.0), (9, 3.0)], [(1, 90.0), (9, 3.0)]);
            let r1 = c.leave(1, Ctx::Player, &b, &a, &copy);
            c.enter();
            let (b, a) = ends([(2, 50.0), (9, 3.0)], [(2, 45.0), (9, 3.0)]);
            let r2 = c.leave(0, Ctx::Host, &b, &a, &copy);
            (r1, r2, c.totals(), c.touched(1), c.take_counted(1, 10.0))
        };
        let (narrow, wide) = (run(false), run(true));
        assert_eq!(narrow, wide);
        assert!(narrow.0.is_empty(), "the player's hit stays");
        assert_eq!(narrow.1, vec![(2, 50.0)]);
    }

    #[test]
    fn the_witness_counts_what_a_read_of_the_calls_own_instances_missed() {
        let mut c = Causes::new();
        c.begin_frame(4);
        let copy = |k: usize| k == 1 || k == 7;
        let all = |h7: f64, h1: f64| -> HashMap<usize, f64> {
            [(2, 10.0), (7, h7), (1, h1)].into_iter().collect()
        };
        // A part's call reads itself only: its own change on copy 1 is missed.
        c.enter();
        c.enter();
        let _ = c.leave(1, Ctx::Player, &m(&[(7, 100.0)]), &m(&[(7, 60.0)]), &copy);
        let read = own(Some((2, 10.0)), None);
        let (wb, wa) = (all(100.0, 50.0), all(60.0, 45.0));
        assert_eq!(c.witness(3, Ctx::Chained, &read, &wb, &wa, &copy), 1);
        let _ = c.leave(3, Ctx::Chained, &read, &read, &copy);
        let missed = c.missed().clone();
        assert_eq!((missed.checked, missed.changes, missed.counted), (1, 1, 1));
        assert!((missed.hull - 5.0).abs() < 1e-9);
        assert_eq!(missed.by_source.get(&3), Some(&1));
        c.enter();
        let (b, a) = (own(Some((1, 45.0)), None), own(Some((1, 40.0)), None));
        let (wb, wa) = (all(60.0, 45.0), all(60.0, 40.0));
        assert_eq!(c.witness(0, Ctx::Host, &b, &wb, &wa, &copy), 0);
        let _ = c.leave(0, Ctx::Host, &b, &a, &copy);
        assert_eq!((c.missed().checked, c.missed().changes), (2, 1));
        c.enter();
        let (wb, wa) = (all(60.0, 40.0), all(60.0, 40.0));
        let wa: HashMap<usize, f64> = wa
            .into_iter()
            .map(|(k, h)| (k, if k == 2 { 9.0 } else { h }))
            .collect();
        assert_eq!(c.witness(0, Ctx::Host, &b, &wb, &wa, &copy), 0);
        let _ = c.leave(0, Ctx::Host, &b, &b, &copy);
        assert_eq!((c.missed().changes, c.missed().others), (1, 1));
    }

    #[test]
    fn nested_changes_on_an_instance_the_bracket_did_not_read_go_up() {
        let mut c = Causes::new();
        c.begin_frame(3);
        let copy = |k: usize| k == 1 || k == 7;
        // A host event, a part's call of its own instance, then a hit and a
        // write on copy 7.
        c.enter();
        c.enter();
        c.enter();
        let r = c.leave(2, Ctx::Player, &m(&[(7, 100.0)]), &m(&[(7, 60.0)]), &copy);
        assert!(r.is_empty());
        c.own_write(7, 5.0);
        let r = c.leave(
            1,
            Ctx::Host,
            &own(Some((2, 10.0)), None),
            &own(Some((2, 10.0)), None),
            &copy,
        );
        assert!(r.is_empty());
        let r = c.leave(
            0,
            Ctx::Host,
            &m(&[(2, 10.0), (7, 100.0)]),
            &m(&[(2, 10.0), (7, 65.0)]),
            &copy,
        );
        assert!(r.is_empty(), "{r:?}");
        assert!((c.take_counted(7, 40.0) - 40.0).abs() < 1e-9);
    }

    #[test]
    fn host_causes_on_copies_are_put_back_and_player_hits_stay() {
        let mut c = Causes::new();
        c.begin_frame(10);
        let copy = |k: usize| k == 1 || k == 2;
        // A hazard the copy's own code made lowers copy 1 and a local
        // missile (3, not a copy).
        c.enter();
        let r = c.leave(
            0,
            Ctx::Host,
            &m(&[(1, 100.0), (3, 10.0)]),
            &m(&[(1, 60.0), (3, 0.0)]),
            &copy,
        );
        assert_eq!(r, vec![(1, 100.0)]);
        // A player shot lowers copy 2: kept, and the copy is touched.
        c.enter();
        let r = c.leave(1, Ctx::Player, &m(&[(2, 50.0)]), &m(&[(2, 40.0)]), &copy);
        assert!(r.is_empty());
        assert!(c.touched(2) && c.hit_lately(2) && !c.touched(1));
        let (t, n) = c.totals();
        assert!((t[0] - 10.0).abs() < 1e-9 && (t[3] - 40.0).abs() < 1e-9 && n == 1);
    }

    #[test]
    fn a_counted_nested_call_survives_its_host_owned_parent() {
        let mut c = Causes::new();
        c.begin_frame(5);
        let copy = |k: usize| k == 1;
        // The copy's own Step (host-owned) calls a status tick that counts
        // (-5), and itself lowers the hull by 20 more.
        c.enter();
        c.enter();
        let r = c.leave(1, Ctx::Status, &m(&[(1, 100.0)]), &m(&[(1, 95.0)]), &copy);
        assert!(r.is_empty());
        let r = c.leave(0, Ctx::Host, &m(&[(1, 100.0)]), &m(&[(1, 75.0)]), &copy);
        assert_eq!(r, vec![(1, 95.0)]);
    }

    #[test]
    fn the_mods_own_writes_are_not_a_cause_and_parts_are_not_put_back() {
        let mut c = Causes::new();
        c.begin_frame(1);
        let copy = |k: usize| k == 1;
        c.enter();
        c.own_write(1, -30.0);
        let r = c.leave(
            0,
            Ctx::Host,
            &m(&[(1, 100.0), (7, 9.0)]),
            &m(&[(1, 70.0), (7, 1.0)]),
            &copy,
        );
        assert!(
            r.is_empty(),
            "the mod's write stays, the part (7) is the game's"
        );
    }

    #[test]
    fn only_counted_hull_is_measured() {
        let mut c = Causes::new();
        c.begin_frame(1);
        c.enter();
        let _ = c.leave(0, Ctx::Player, &m(&[(1, 100.0)]), &m(&[(1, 90.0)]), &|k| {
            k == 1
        });
        // The copy measured 25 down: 10 the player's, 15 from nowhere.
        assert!((c.take_counted(1, 25.0) - 10.0).abs() < 1e-9);
        assert_eq!(c.unexplained().0, 1);
        assert!((c.unexplained().1 - 15.0).abs() < 1e-9);
        assert!(c.take_counted(1, 0.0).abs() < 1e-9, "taken once");
    }

    #[test]
    fn the_taint_lasts_this_frame_and_the_next() {
        let mut c = Causes::new();
        c.begin_frame(1);
        c.enter();
        let _ = c.leave(0, Ctx::Player, &m(&[(9, 10.0)]), &m(&[(9, 5.0)]), &|_| {
            false
        });
        assert!(
            c.hit_lately(9) && !c.touched(9),
            "a part: tainted, never touched"
        );
        c.begin_frame(2);
        assert!(c.hit_lately(9));
        c.begin_frame(3);
        assert!(!c.hit_lately(9));
    }
}

/// The copies whose corrosion stacks a spread raised: `before` and `after`
/// are (key, `corrosiveStacks`) read round the game's `corrosiveSpread`.
#[must_use]
pub fn risen(before: &[(usize, f64)], after: &[(usize, f64)]) -> Vec<usize> {
    let was: HashMap<usize, f64> = before.iter().copied().collect();
    after
        .iter()
        .filter(|(k, v)| *v > was.get(k).copied().unwrap_or(0.0) + EPS)
        .map(|(k, _)| *k)
        .collect()
}

#[cfg(test)]
mod spread_tests {
    use super::*;

    #[test]
    fn a_spread_marks_the_copies_it_raised_and_their_ticks_count() {
        let before = [(1, 0.0), (2, 3.0), (3, 2.0)];
        let after = [(1, 2.0), (2, 3.0), (3, 1.0), (4, 2.0)];
        // Raised: 1 (0 -> 2) and 4 (new in the list); 2 unchanged, 3 fell.
        assert_eq!(risen(&before, &after), vec![1, 4]);
        let mut c = Causes::default();
        assert!(!c.touched(1));
        for k in risen(&before, &after) {
            c.touch(k);
        }
        assert!(c.touched(1) && c.touched(4) && !c.touched(2));
        c.forget(1);
        assert!(!c.touched(1), "a gone copy is forgotten");
    }
}
