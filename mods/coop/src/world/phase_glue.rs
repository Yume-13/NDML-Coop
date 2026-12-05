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

//! An enemy's phase machine is the host's word: the game side (a child of
//! the world view, `view_glue`). The rule is in [`crate::world::phase`].

#![forbid(unsafe_code)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ndml_net::msg::{NetId, WorldCall};
use ndml_sdk::{Builtin, Call, ModContext, Script, Value, Variable};

use super::super::{ROLE_CLIENT, ROLE_HOST, WorldHooks};
use crate::world::marks::PHASE_CALL;

pub use crate::world::phase::*;

/// Whether an `enemyPhaseAdvance` is vetoed: on a joining game, on a copy of
/// a host instance, unless it is the host's word being applied. The host's
/// own (its stand-in bracket's events included) always run.
#[must_use]
pub fn veto(role: u8, is_copy: bool, applying: bool) -> bool {
    role == ROLE_CLIENT && is_copy && !applying
}

/// `ev_alarm`, `event_perform`'s event type.
const EV_ALARM: f64 = 2.0;

/// Per-session state (in `ViewState`).
#[derive(Debug, Default)]
pub(super) struct PhaseState {
    pub(super) host: PhaseHost,
    pub(super) client: PhaseClient,
    pub(super) counts: PhaseCounts,
}

struct Handles {
    advance: Option<Script>,
    phase: Option<Variable>,
    timer: Option<Variable>,
    duration: Option<Variable>,
    /// `event_perform` (a phase clock's run at the host's word).
    perform: Option<Builtin>,
}

static H: OnceLock<Handles> = OnceLock::new();

/// The phase clocks' object indexes, alarms and writes (resolved at the
/// first frame that needs them; an object this game lacks is left out).
static CLOCKS: OnceLock<Vec<(u32, u8, &'static [&'static str])>> = OnceLock::new();

/// This game is applying the host's word now (its own advance runs).
static APPLYING: AtomicBool = AtomicBool::new(false);

/// Resolve the handles (init).
pub(super) fn resolve(ctx: &ModContext) {
    let _ = H.set(Handles {
        advance: ctx.script(ADVANCE).ok(),
        phase: ctx.variable("phase").ok(),
        timer: ctx.variable("phaseTimer").ok(),
        duration: ctx.variable("phaseDuration").ok(),
        perform: ctx.builtin(crate::names::rules_fn::EVENT_PERFORM).ok(),
    });
}

impl WorldHooks {
    /// Before `enemyPhaseAdvance`: a copy's own is vetoed ([`veto`]).
    pub(in crate::world) fn phase_before(&self, call: &mut Call<'_>) {
        let role = self.role();
        if role != ROLE_CLIENT {
            return;
        }
        let Some(me) = call.instance() else { return };
        let Ok(id) = me.builtin_value(crate::world::names::builtin_var::ID) else {
            return;
        };
        let key = me.key();
        let net = self.lock().client.net_id_for(key, &id);
        if veto(role, net.is_some(), APPLYING.load(Ordering::Relaxed)) {
            call.skip_original();
            let _ = call.set_return(0.0);
            let mut st = self.lock();
            st.view.phase.counts.vetoed += 1;
        }
    }

    /// After `enemyPhaseAdvance` (or a phase clock's event) on the host: the
    /// word for a replicated instance.
    pub(in crate::world) fn phase_after(&self, call: &Call<'_>) {
        if self.role() != ROLE_HOST {
            return;
        }
        let (Some(h), Some(me)) = (H.get(), call.instance()) else {
            return;
        };
        let Some(pv) = h.phase else {
            return;
        };
        let Ok(id) = me.builtin_value(crate::world::names::builtin_var::ID) else {
            return;
        };
        let Some(phase) = me.get_f64(pv) else {
            return;
        };
        // A phase clock's object has no `phaseTimer`: 0.
        let timer = h.timer.and_then(|v| me.get_f64(v)).unwrap_or(0.0);
        let key = me.key();
        let mut st = self.lock();
        let Some(net) = st.host.net_id_for(key, &id) else {
            return;
        };
        let now = st.repl.now_ms;
        st.view.phase.host.changed(net, phase, timer, now);
        st.view.phase.counts.sent += 1;
    }

    /// Host, with the view: this frame's words as calls.
    pub(super) fn phase_host(&self) -> Vec<WorldCall> {
        self.lock()
            .view
            .phase
            .host
            .take()
            .iter()
            .map(|w| WorldCall {
                time_ms: w.at_ms,
                script: PHASE_CALL.to_owned(),
                args: phase_args(w),
            })
            .collect()
    }

    /// Client, from the inbox: a host word.
    pub(super) fn phase_take(&self, c: &WorldCall) {
        if let Some(w) = phase_word(c) {
            self.lock().view.phase.client.arrived(w);
        }
    }

    /// Client, each frame after the copies are made: the words the shown
    /// time reached, each applied to its copy once.
    pub(in crate::world) fn phase_client(&self, call: &Call<'_>) {
        if self.role() != ROLE_CLIENT {
            return;
        }
        let Some(h) = H.get() else { return };
        let clocks = self.clocks(call);
        let (due, shown) = {
            let mut st = self.lock();
            let shown = st.repl.shown_ms;
            let due = st.view.phase.client.due(shown);
            // Each word taken reaches the copy's kept first state
            // ([`fold_word`]).
            for w in &due {
                if let Some(kept) = st.transfer.kept_vars(w.net) {
                    fold_word(kept, w);
                }
            }
            let due = due
                .into_iter()
                .map(|w| (w, st.client.id_of(w.net)))
                .collect::<Vec<_>>();
            (due, shown.unwrap_or(0))
        };
        let _ = shown;
        for (w, id) in due {
            let Some(id) = id else {
                let mut st = self.lock();
                st.view.phase.counts.dropped += 1;
                continue;
            };
            if apply(true, self.exists(call, &id), false) == Apply::Wait {
                self.lock().view.phase.client.again(w);
                continue;
            }
            let mut applied = false;
            let _ = call.with(&id, |inst, _| {
                if apply(true, true, self.dmg.is_dying(inst.key())) == Apply::Drop {
                    return;
                }
                let object = inst
                    .builtin_value("object_index")
                    .ok()
                    .as_ref()
                    .and_then(crate::world::classify::object_index);
                let clock = object.and_then(|o| clocks.iter().find(|c| c.0 == o));
                if let Some(&(_, alarm, _)) = clock {
                    applied = self.clock_apply(&inst, h, alarm, w.phase);
                    return;
                }
                let (Some(advance), Some(tv)) = (h.advance, h.timer) else {
                    return;
                };
                APPLYING.store(true, Ordering::Relaxed);
                let _ = inst.call_script(advance, &[Value::Real(w.phase)]);
                APPLYING.store(false, Ordering::Relaxed);
                let _ = inst.set_f64(tv, w.timer);
                if let Some(d) = h.duration {
                    let _ = inst.set_f64(d, w.timer);
                }
                applied = true;
            });
            let mut st = self.lock();
            if applied {
                st.view.phase.counts.applied += 1;
            } else {
                st.view.phase.counts.dropped += 1;
            }
        }
    }

    /// Host repair of `net`, an `object` (`gen_glue`): the variables left
    /// out ([`repair_leaves`]).
    pub(in crate::world) fn phase_repair_leaves(
        &self,
        call: &Call<'_>,
        net: NetId,
        object: u32,
        has_phases: bool,
        phase: Option<f64>,
    ) -> &'static [&'static str] {
        let clock = self
            .clocks(call)
            .iter()
            .find(|c| c.0 == object)
            .map(|c| c.2);
        let last = self.lock().view.phase.host.last_phase(net);
        repair_leaves(has_phases, clock, phase, last)
    }

    /// The phase clocks this game has ([`PHASE_CLOCKS`] by object index).
    fn clocks(&self, call: &Call<'_>) -> &'static [(u32, u8, &'static [&'static str])] {
        if let Some(c) = CLOCKS.get() {
            return c;
        }
        let found: Vec<_> = PHASE_CLOCKS
            .iter()
            .filter_map(|&(name, alarm, writes)| Some((self.asset(call, name)?, alarm, writes)))
            .collect();
        // Before the objects are there (the menus) nothing is kept.
        if found.is_empty() {
            return &[];
        }
        CLOCKS.get_or_init(|| found)
    }

    /// Before a phase clock's event ([`PHASE_CLOCKS`]): a copy's own run is
    /// skipped on a joining game ([`veto`]; its alarm then stays off until
    /// the host's word runs the event).
    pub(in crate::world) fn clock_before(&self, call: &mut Call<'_>) {
        if self.role() != ROLE_CLIENT {
            return;
        }
        let Some(me) = call.instance() else { return };
        let Ok(id) = me.builtin_value(crate::world::names::builtin_var::ID) else {
            return;
        };
        let key = me.key();
        let net = self.lock().client.net_id_for(key, &id);
        if veto(ROLE_CLIENT, net.is_some(), APPLYING.load(Ordering::Relaxed)) {
            call.skip_original();
            let mut st = self.lock();
            st.view.phase.counts.vetoed += 1;
        }
    }

    /// After a phase clock's event: the host's word ([`Self::phase_after`]).
    pub(in crate::world) fn clock_after(&self, call: &Call<'_>) {
        self.phase_after(call);
    }

    /// A due word for a phase clock's copy `inst`: its event `alarm` runs
    /// once now as the host's did ([`clock_runs`]), and its phase is the
    /// word's after. Whether the word was taken.
    fn clock_apply(
        &self,
        inst: &ndml_sdk::Instance<'_>,
        h: &Handles,
        alarm: u8,
        phase: f64,
    ) -> bool {
        let (Some(perform), Some(pv)) = (h.perform, h.phase) else {
            return false;
        };
        let run = clock_runs(inst.get_f64(pv), phase);
        if run {
            APPLYING.store(true, Ordering::Relaxed);
            let _ = inst.call_builtin(perform, &[EV_ALARM.into(), f64::from(alarm).into()]);
            APPLYING.store(false, Ordering::Relaxed);
        }
        let put = inst.get_f64(pv).map(f64::to_bits) != Some(phase.to_bits());
        if put {
            let _ = inst.set_f64(pv, phase);
        }
        let mut st = self.lock();
        let c = &mut st.view.phase.counts;
        if run {
            c.clock_runs += 1;
        } else {
            c.clock_taken += 1;
        }
        c.clock_put += u64::from(put);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy never advances on its own; the host's own always runs (its
    /// stand-in bracket's events with it: the bracket is never what moves
    /// a phase, the host's advance is).
    #[test]
    fn a_copy_never_advances_alone() {
        assert!(veto(ROLE_CLIENT, true, false), "the copy's own advance");
        assert!(!veto(ROLE_CLIENT, true, true), "the host's word applied");
        assert!(
            !veto(ROLE_CLIENT, false, false),
            "the joining game's own instance"
        );
        assert!(
            !veto(ROLE_HOST, true, false),
            "the host's (bracketed or not)"
        );
        assert!(!veto(ROLE_HOST, false, false));
    }
}
