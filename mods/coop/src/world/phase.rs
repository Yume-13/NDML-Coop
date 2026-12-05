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

//! An enemy's phase machine is the host's word (a child of the world view,
//! `view_glue`).
//!
//! An enemy with a `phases` table runs it from `oEnemyStandard_Step_0`, which
//! counts `phaseTimer` down and at 0 calls `enemyPhaseAdvance`; its phase
//! actions (`enemyChargeUp`, `enemyEscape`, `starEaterChomp`) call it too. A
//! copy running it alone would go by its own dice, screen and target.
//!
//! * Host: after each `enemyPhaseAdvance` of a replicated instance, the new
//!   `phase` and `phaseTimer` go out with the host's time ([`PHASE_CALL`],
//!   reliable).
//! * Joining game: a copy's own advance is vetoed (`phase_glue`). At the word's
//!   shown time the copy runs `enemyPhaseAdvance(phase)` itself, so the entry
//!   is its own, then takes the host's `phaseTimer`.
//! * An enemy's own phase clock ([`PHASE_CLOCKS`]), an alarm event that
//!   writes `phase`, follows the same rule: the copy runs the event once
//!   (`event_perform`) at the word's shown time.
//! * Repairs leave out what a word carries while the host's last word
//!   carries the phase captured ([`repair_leaves`]). Other code's direct
//!   writes of `phase` go with the repairs.
//! * Each word taken also reaches the copy's kept first state ([`fold_word`]).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};

use ndml_net::msg::{NetId, StateValue, WorldCall};

use crate::world::marks::PHASE_CALL;

/// The machine's advance.
pub const ADVANCE: &str = "gml_Script_enemyPhaseAdvance";
/// Words kept waiting per copy at most (a copy that never comes).
const PENDING_MAX: usize = 16;

/// One host phase change: the net id, its count on the host (in order,
/// from 1), the phase and timer after it, and the host's time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseWord {
    pub net: NetId,
    pub seq: u32,
    pub phase: f64,
    pub timer: f64,
    pub at_ms: u32,
}

/// The call's arguments.
#[must_use]
pub fn phase_args(w: &PhaseWord) -> Vec<StateValue> {
    vec![
        StateValue::Real(f64::from(w.net)),
        StateValue::Real(f64::from(w.seq)),
        StateValue::Real(w.phase),
        StateValue::Real(w.timer),
    ]
    .into_iter()
    .map(StateValue::compact)
    .collect()
}

/// A phase word from a call (`None`: another call, or not four numbers).
#[must_use]
pub fn phase_word(c: &WorldCall) -> Option<PhaseWord> {
    if c.script != PHASE_CALL {
        return None;
    }
    let n = |i: usize| match c.args.get(i)?.clone().expanded() {
        StateValue::Real(v) if v.is_finite() => Some(v),
        StateValue::Int(i) => Some(f64::from(i32::try_from(i).ok()?)),
        _ => None,
    };
    let whole = |v: f64, max: f64| (v >= 0.0 && v <= max && v.fract() == 0.0).then_some(v);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "whole numbers within the type, checked just above"
    )]
    Some(PhaseWord {
        net: whole(n(0)?, f64::from(u16::MAX))? as NetId,
        seq: whole(n(1)?, f64::from(u32::MAX))? as u32,
        phase: n(2)?,
        timer: n(3)?,
        at_ms: c.time_ms,
    })
}

/// Whether host time `a` is at or before `b` (ms, the clock wraps).
#[expect(
    clippy::cast_possible_wrap,
    reason = "the wrapped difference as a signed span"
)]
fn at_or_before(a: u32, b: u32) -> bool {
    (b.wrapping_sub(a) as i32) >= 0
}

/// Host: the words of this frame, each net's count and last word.
#[derive(Debug, Default)]
pub struct PhaseHost {
    seq: HashMap<NetId, u32>,
    last: HashMap<NetId, f64>,
    out: Vec<PhaseWord>,
}

impl PhaseHost {
    /// The host's `net` advanced to `phase` with `timer` at `now_ms`.
    pub fn changed(&mut self, net: NetId, phase: f64, timer: f64, now_ms: u32) {
        let seq = self.seq.entry(net).or_insert(0);
        *seq = seq.wrapping_add(1).max(1);
        self.last.insert(net, phase);
        self.out.push(PhaseWord {
            net,
            seq: *seq,
            phase,
            timer,
            at_ms: now_ms,
        });
    }

    /// This frame's words, to send.
    pub fn take(&mut self) -> Vec<PhaseWord> {
        std::mem::take(&mut self.out)
    }

    /// The phase the host's last word for `net` carried.
    #[must_use]
    pub fn last_phase(&self, net: NetId) -> Option<f64> {
        self.last.get(&net).copied()
    }
}

/// Joining game: the host's words waiting for their shown time, by copy
/// and count, and the count each copy last took.
#[derive(Debug, Default)]
pub struct PhaseClient {
    pending: HashMap<NetId, BTreeMap<u32, PhaseWord>>,
    taken: HashMap<NetId, u32>,
}

impl PhaseClient {
    /// A word arrived: kept unless this copy took it, or a later one,
    /// already (a repeat, or one overtaken).
    pub fn arrived(&mut self, w: PhaseWord) {
        if self.taken.get(&w.net).is_some_and(|t| w.seq <= *t) {
            return;
        }
        let q = self.pending.entry(w.net).or_default();
        q.insert(w.seq, w);
        while q.len() > PENDING_MAX {
            q.pop_first();
        }
    }

    /// The words whose host time the shown time `shown_ms` reached, each
    /// copy's in order; taken here (each once).
    pub fn due(&mut self, shown_ms: Option<u32>) -> Vec<PhaseWord> {
        let Some(shown) = shown_ms else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (net, q) in &mut self.pending {
            while let Some((&seq, w)) = q.first_key_value() {
                if !at_or_before(w.at_ms, shown) {
                    break;
                }
                out.push(*w);
                q.remove(&seq);
                self.taken.insert(*net, seq);
            }
        }
        self.pending.retain(|_, q| !q.is_empty());
        out.sort_by_key(|w| (w.at_ms, w.net, w.seq));
        out
    }

    /// A due word its copy could not take yet (deactivated here: this game's
    /// freeze, the birth-order hold): due again at the next frame, before
    /// any later one of that copy.
    pub fn again(&mut self, w: PhaseWord) {
        if self.taken.get(&w.net).is_some_and(|t| *t >= w.seq) {
            self.taken.insert(w.net, w.seq.saturating_sub(1));
        }
        let q = self.pending.entry(w.net).or_default();
        q.insert(w.seq, w);
        while q.len() > PENDING_MAX {
            q.pop_first();
        }
    }

    /// Words waiting.
    #[cfg(test)]
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.pending.values().map(BTreeMap::len).sum()
    }
}

/// What a due word does to its copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// The copy takes it.
    Take,
    /// Kept for the next frame: the copy is here but deactivated (this
    /// game's freeze, the birth-order hold). Repairs do not carry the phase.
    Wait,
    /// Dropped: no live copy here (not made yet: its first state carries
    /// the host's phase; or gone), or one this game's prediction killed (it
    /// dies by its own code, never by a phase).
    Drop,
}

/// The decision for a due word: `copy_live` (a copy of it in the table),
/// `active` (that copy active here), `dying` (this game's prediction killed
/// it).
#[must_use]
pub fn apply(copy_live: bool, active: bool, dying: bool) -> Apply {
    match (copy_live, active, dying) {
        (false, _, _) | (true, true, true) => Apply::Drop,
        (true, false, _) => Apply::Wait,
        (true, true, false) => Apply::Take,
    }
}

/// The variables the phase word carries for a machine user, left out of its
/// repairs while the host's last word carries the phase now captured.
pub const CARRIED: [&str; 3] = ["phase", "phaseTimer", "phaseDuration"];

/// Joining game: a word taken for a copy, brought into its kept first state as
/// a repair is: `phase`, and `phaseTimer` and `phaseDuration` where the state
/// has them. A copy made again from that state starts in the host's phase.
pub fn fold_word(kept: &mut Vec<(String, StateValue)>, w: &PhaseWord) {
    for (name, v) in [
        (CARRIED[0], w.phase),
        (CARRIED[1], w.timer),
        (CARRIED[2], w.timer),
    ] {
        match kept.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = StateValue::Real(v),
            None if name == CARRIED[0] => kept.push((name.to_owned(), StateValue::Real(v))),
            None => {}
        }
    }
}

/// An enemy's own phase clock: the object, the alarm, and what that event
/// writes on its instance (an alarm event that writes `phase` on its
/// instance, re-arms that alarm, and calls no GML script and no builtin but
/// pure ones). No Star Eater object is one.
pub const PHASE_CLOCKS: &[(&str, u8, &[&str])] = &[
    (
        "oCelestial",
        0,
        &[
            "bombAlt",
            "bombDist",
            "bombEndPositionX",
            "bombEndPositionY",
            "bombIncrement",
            "bombPhase",
            "bombProgression",
            "bombStartPosition",
            "bombStartPositionX",
            "bombStartPositionY",
            "canFire",
            "clockwise",
            "dronePhase",
            "phase",
            "shots",
            "targOrbitShape",
            "targOrbitSpeed",
            "targRot",
            "targSpeed",
        ],
    ),
    (
        "oStationCore",
        5,
        &[
            "intro",
            "phase",
            "phaseCount",
            "phaseOrbs",
            "phaseOrbs2",
            "phaseVulcan",
            "vulcanCount",
        ],
    ),
];

/// The phase clock's event function.
#[must_use]
pub fn clock_event(object: &str, alarm: u8) -> String {
    format!("gml_Object_{object}_Alarm_{alarm}")
}

/// What a due word does to a phase clock's copy (`copy_phase`: its phase
/// now): its event runs, or (the copy already in the word's phase: its first
/// state carried the host's run) the word is taken without a run.
#[must_use]
pub fn clock_runs(copy_phase: Option<f64>, word_phase: f64) -> bool {
    copy_phase.map(f64::to_bits) != Some(word_phase.to_bits())
}

/// What a repair leaves out (`has_phases`: a machine user; `clock`: a phase
/// clock's writes): [`CARRIED`] for a machine user, the clock's writes for a
/// phase clock, while the host's last word carries the phase captured;
/// nothing otherwise.
#[must_use]
pub fn repair_leaves(
    has_phases: bool,
    clock: Option<&'static [&'static str]>,
    captured_phase: Option<f64>,
    last_word: Option<f64>,
) -> &'static [&'static str] {
    let carried =
        matches!((captured_phase, last_word), (Some(c), Some(w)) if c.to_bits() == w.to_bits());
    match (carried, clock) {
        (true, Some(writes)) => writes,
        (true, None) if has_phases => &CARRIED,
        _ => &[],
    }
}

/// The phase words' counts.
#[derive(Debug, Default, Clone, Copy)]
pub struct PhaseCounts {
    pub sent: u64,
    pub applied: u64,
    pub vetoed: u64,
    pub dropped: u64,
    /// Phase clocks: words taken by a run of the event, words taken
    /// without one (the copy already in that phase), runs put to the word's
    /// phase after.
    pub clock_runs: u64,
    pub clock_taken: u64,
    pub clock_put: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(net: NetId, seq: u32, phase: f64, at_ms: u32) -> PhaseWord {
        PhaseWord {
            net,
            seq,
            phase,
            timer: 60.0,
            at_ms,
        }
    }

    #[test]
    fn a_word_goes_and_comes_back() {
        let w = PhaseWord {
            net: 42,
            seq: 7,
            phase: 3.0,
            timer: 120.5,
            at_ms: 60_000,
        };
        let c = WorldCall {
            time_ms: w.at_ms,
            script: PHASE_CALL.to_owned(),
            args: phase_args(&w),
        };
        assert_eq!(phase_word(&c), Some(w));
        let other = WorldCall {
            script: crate::world::marks::DIRECTOR_CALL.to_owned(),
            ..c.clone()
        };
        assert_eq!(phase_word(&other), None);
        let short = WorldCall {
            args: c.args[..3].to_vec(),
            ..c
        };
        assert_eq!(phase_word(&short), None);
    }

    /// A host change is applied once, at its shown time, with its timer;
    /// two changes in flight each at their own time, in order.
    #[test]
    fn a_host_change_is_applied_once_at_its_shown_time() {
        let mut c = PhaseClient::default();
        c.arrived(word(5, 1, 1.0, 1000));
        c.arrived(word(5, 2, 2.0, 1100));
        assert!(c.due(Some(990)).is_empty(), "not shown yet");
        assert!(c.due(None).is_empty(), "no shown time");
        let first = c.due(Some(1000));
        assert_eq!(first.len(), 1);
        assert_eq!((first[0].phase, first[0].timer), (1.0, 60.0));
        assert!(c.due(Some(1050)).is_empty(), "once");
        assert_eq!(
            c.due(Some(1200)).iter().map(|w| w.seq).collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(c.waiting(), 0);
    }

    /// Out of order and repeated: each count is taken once, never one older
    /// than the last taken; the clock may wrap.
    #[test]
    fn out_of_order_and_repeated_words_are_taken_once_in_order() {
        let mut c = PhaseClient::default();
        c.arrived(word(5, 3, 3.0, 1200));
        c.arrived(word(5, 2, 2.0, 1100));
        c.arrived(word(5, 2, 2.0, 1100));
        let got: Vec<u32> = c.due(Some(1300)).iter().map(|w| w.seq).collect();
        assert_eq!(got, [2, 3]);
        c.arrived(word(5, 3, 3.0, 1200));
        c.arrived(word(5, 1, 1.0, 1000));
        assert!(c.due(Some(1300)).is_empty(), "a repeat and an old one");
        let mut w = PhaseClient::default();
        w.arrived(word(9, 1, 1.0, u32::MAX - 5));
        assert_eq!(w.due(Some(10)).len(), 1, "across the wrap");
    }

    /// A word that comes due while its copy is deactivated here (this game
    /// paused) waits for the copy instead of being dropped, and comes due
    /// again before the host's next word.
    #[test]
    fn a_word_for_a_deactivated_copy_waits_for_it() {
        assert_eq!(apply(true, false, false), Apply::Wait, "frozen or held");
        assert_eq!(apply(true, false, true), Apply::Wait);
        let mut c = PhaseClient::default();
        c.arrived(word(41, 1, 1.0, 120_000));
        let due = c.due(Some(120_100));
        assert_eq!(due.len(), 1);
        c.again(due[0]);
        c.arrived(word(41, 1, 1.0, 120_000));
        assert_eq!(c.waiting(), 1, "a resend is the same word");
        c.arrived(word(41, 2, 2.0, 130_000));
        let due = c.due(Some(128_000));
        assert_eq!(
            due.iter().map(|w| (w.seq, w.phase)).collect::<Vec<_>>(),
            vec![(1, 1.0)],
            "due again after the resume, the next one at its own time"
        );
        let due = c.due(Some(130_050));
        assert_eq!(due.iter().map(|w| w.seq).collect::<Vec<_>>(), vec![2]);
        assert!(c.due(Some(140_000)).is_empty(), "each taken once");
    }

    /// An enemy this game predicted dead takes no word (it dies by its own
    /// code); one with no live copy here neither. Waiting words are bounded.
    #[test]
    fn a_copy_predicted_dead_takes_no_word() {
        assert_eq!(apply(true, true, false), Apply::Take);
        assert_eq!(apply(true, true, true), Apply::Drop, "predicted dead here");
        assert_eq!(apply(false, false, false), Apply::Drop, "no live copy");
        let mut c = PhaseClient::default();
        for s in 1..=(PENDING_MAX as u32 + 4) {
            c.arrived(word(6, s, 1.0, 5000));
        }
        assert_eq!(c.waiting(), PENDING_MAX, "bounded");
    }

    #[test]
    fn the_host_counts_each_nets_changes() {
        let mut h = PhaseHost::default();
        h.changed(5, 1.0, 80.0, 100);
        h.changed(6, 0.0, 30.0, 100);
        h.changed(5, 2.0, 60.0, 116);
        let out = h.take();
        assert_eq!(
            out.iter().map(|w| (w.net, w.seq)).collect::<Vec<_>>(),
            [(5, 1), (6, 1), (5, 2)]
        );
        assert!(h.take().is_empty());
        assert_eq!(h.last_phase(5), Some(2.0));
        assert_eq!(h.last_phase(7), None);
    }

    /// Every word taken is folded into the kept state, so a copy made from it
    /// starts in the host's last phase. A phase clock's state gets the phase
    /// alone.
    #[test]
    fn a_copy_made_again_starts_in_the_hosts_last_phase() {
        let mut kept = vec![
            ("phase".to_owned(), StateValue::Real(0.0)),
            ("phaseTimer".to_owned(), StateValue::Real(90.0)),
            ("phaseDuration".to_owned(), StateValue::Real(90.0)),
            ("hull".to_owned(), StateValue::Real(40.0)),
        ];
        let mut c = PhaseClient::default();
        c.arrived(word(23, 1, 1.0, 40_000));
        for w in c.due(Some(40_001)) {
            fold_word(&mut kept, &w);
        }
        let get = |k: &[(String, StateValue)], n: &str| {
            k.iter().find(|(m, _)| m == n).map(|(_, v)| v.clone())
        };
        assert_eq!(get(&kept, "phase"), Some(StateValue::Real(1.0)));
        assert_eq!(get(&kept, "phaseTimer"), Some(StateValue::Real(60.0)));
        assert_eq!(get(&kept, "phaseDuration"), Some(StateValue::Real(60.0)));
        assert_eq!(get(&kept, "hull"), Some(StateValue::Real(40.0)));
        // A phase clock's state: the phase, no timer added.
        let mut clock = vec![("bombPhase".to_owned(), StateValue::Real(2.0))];
        fold_word(&mut clock, &word(9, 1, 3.0, 100));
        assert_eq!(get(&clock, "phase"), Some(StateValue::Real(3.0)));
        assert_eq!(get(&clock, "phaseTimer"), None);
    }

    /// A repair of a machine user leaves the phase out while the host's
    /// last word carries it; a phase other code wrote goes with the repair.
    /// A phase clock's repair leaves out everything its event writes, on the
    /// same condition.
    #[test]
    fn a_repair_leaves_out_what_the_word_carries() {
        assert_eq!(repair_leaves(true, None, Some(2.0), Some(2.0)), CARRIED);
        assert!(
            repair_leaves(true, None, Some(3.0), Some(2.0)).is_empty(),
            "a direct write"
        );
        assert!(
            repair_leaves(true, None, Some(2.0), None).is_empty(),
            "no word yet"
        );
        assert!(
            repair_leaves(false, None, Some(2.0), Some(2.0)).is_empty(),
            "no machine"
        );
        let celestial = PHASE_CLOCKS[0].2;
        assert_eq!(
            repair_leaves(false, Some(celestial), Some(1.0), Some(1.0)),
            celestial
        );
        assert!(repair_leaves(false, Some(celestial), Some(2.0), Some(1.0)).is_empty());
    }

    /// A phase clock's word runs its event unless the copy is in that phase
    /// already (its first state carried the host's run: a second run would
    /// move it on, the Celestial's `phase += 1`).
    #[test]
    fn a_clock_word_runs_the_event_once_from_the_phase_before() {
        assert!(clock_runs(Some(1.0), 2.0));
        assert!(clock_runs(Some(3.0), 1.0), "the wrap of the cycle");
        assert!(!clock_runs(Some(2.0), 2.0), "already in it: taken");
        assert!(clock_runs(None, 2.0), "no phase read: run");
        assert_eq!(
            clock_event("oCelestial", 0),
            "gml_Object_oCelestial_Alarm_0"
        );
    }

    /// Each phase clock writes `phase`, not a machine's `phases`, and none is
    /// a Star Eater object.
    #[test]
    fn phase_clocks_write_phase_and_none_is_the_star_eaters() {
        for (object, _, writes) in PHASE_CLOCKS {
            assert!(!object.starts_with("oStarEater"), "{object}");
            assert!(writes.contains(&"phase"), "{object}");
            assert!(!writes.contains(&"phases"), "{object}: a machine user");
        }
    }
}
