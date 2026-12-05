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

//! The mirror's drawing decisions: the owner's trials of each object's Draw code and
//! the values it sends, and the viewer's values per key, applied whole at their time.
//! The game side is `glue/draw.rs`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};

use ndml_net::mirror::{KeyVars, MirrorDraw};
use ndml_net::mirror_vars::{ArrayEdit, DrawSender, values_of};
use ndml_net::msg::StateValue;

/// Send ticks after settling when a live code object is tried again (also
/// after every freeze: the build may have changed).
pub(super) const RETRY_EVERY: u32 = 300;

/// Failures (and more than one in [`FAIL_PER`] draws) after which a code
/// object keeps the default draw for the run.
pub(super) const FAIL_LIMIT: u32 = 8;
pub(super) const FAIL_PER: u32 = 100;

/// A trial's outcome for one code object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Trial {
    pub safe: bool,
    pub names: Vec<String>,
    /// Why not safe (the runner's message, shortened).
    pub why: String,
}

/// Owner state.
#[derive(Debug, Default)]
pub(super) struct OwnerDraw {
    /// Objects announced as drawing with code (instance object).
    pub(super) announced: HashSet<u32>,
    /// Instance object → code object, as announced.
    pub(super) code_of: HashMap<u32, u32>,
    pub(super) trials: HashMap<u32, Trial>,
    /// Code objects being tried.
    pub(super) trying: HashMap<u32, Trying>,
    /// Per code object: the variable count and settledness last sent.
    pub(super) names_sent: HashMap<u32, (usize, bool)>,
    /// The draw values as sent (`MirrorDraw::Edits`).
    pub(super) values: DrawSender,
    pub(super) tick: u32,
    /// Other objects' variables sent (`MirrorDraw::Reads`), as sent.
    pub(super) reads_sent: HashMap<String, StateValue>,
    /// Per settled code object: the send tick it settled at.
    pub(super) settled_at: HashMap<u32, u32>,
    /// The game was frozen since the last send tick.
    pub(super) was_frozen: bool,
    /// Per code object: the result last logged.
    pub(super) logged: HashMap<u32, Trial>,
}

impl OwnerDraw {
    /// Whether `c`'s settled result differs from the one last logged
    /// (recording it), so a retry that settles the same is not logged.
    pub(super) fn result_is_new(&mut self, c: u32, t: &Trial) -> bool {
        if self.logged.get(&c) == Some(t) {
            return false;
        }
        self.logged.insert(c, t.clone());
        true
    }

    /// The game is frozen this frame (no send tick runs).
    pub(super) fn frozen(&mut self) {
        self.was_frozen = true;
    }

    /// Try settled code object `c` again; its result stands meanwhile.
    pub(super) fn retry(&mut self, c: u32) {
        if let Some(t) = self.trials.remove(&c) {
            self.trying.insert(
                c,
                Trying {
                    done: 0,
                    first: self.tick,
                    next: self.tick,
                    merged: t,
                    again: true,
                },
            );
        }
    }

    /// Settled code objects of `live` due another trial: all after a freeze,
    /// else those settled [`RETRY_EVERY`] send ticks ago.
    pub(super) fn retries_due(&mut self, live: &HashSet<u32>) -> Vec<u32> {
        let thawed = std::mem::take(&mut self.was_frozen);
        let mut due: Vec<u32> = self
            .trials
            .keys()
            .filter(|c| live.contains(c))
            .filter(|c| {
                thawed
                    || self
                        .settled_at
                        .get(c)
                        .is_none_or(|t| self.tick >= t + RETRY_EVERY)
            })
            .copied()
            .collect();
        due.sort_unstable();
        due
    }

    /// `c`'s result as it stands and whether it is settled; with
    /// `provisional`, the union so far once a trial ran clean.
    pub(super) fn current(&self, c: u32, provisional: bool) -> Option<(&Trial, bool)> {
        self.trials.get(&c).map(|t| (t, true)).or_else(|| {
            self.trying
                .get(&c)
                .filter(|t| (provisional || t.again) && t.merged.safe)
                .map(|t| (&t.merged, false))
        })
    }
}

/// A code object between its first trial and its settled result.
#[derive(Debug)]
pub(super) struct Trying {
    pub(super) done: u32,
    pub(super) first: u32,
    pub(super) next: u32,
    pub(super) merged: Trial,
    /// Tried again after it had settled.
    pub(super) again: bool,
}

impl Trying {
    /// Fold a trial in: safe if any ran clean; variables in first-found order.
    pub(super) fn add(&mut self, t: Trial) {
        self.done += 1;
        if t.safe {
            if !self.merged.safe {
                self.merged.safe = true;
                self.merged.names.clear();
                self.merged.why.clear();
            }
            for n in t.names {
                if !self.merged.names.contains(&n) {
                    self.merged.names.push(n);
                }
            }
        } else if !self.merged.safe {
            self.merged.why = t.why;
        }
    }
}

/// Viewer state.
#[derive(Debug, Default)]
pub(super) struct ViewerDraw {
    /// Instance object → code object (the owner's announcement).
    pub(super) drawn: HashMap<u16, u16>,
    /// Code object -> (safe, variables, settled).
    pub(super) names: HashMap<u16, (bool, Vec<String>, bool)>,
    pub(super) vals: HashMap<u16, Vec<Option<StateValue>>>,
    /// Key → the slots given a value since its proxy last took them
    /// ([`Self::take_writes`]).
    pub(super) dirty: HashMap<u16, Slots>,
    /// Code objects whose code failed here [`FAIL_LIMIT`] times, and why.
    pub(super) failed: HashMap<u16, String>,
    /// Failures and draws by its code per code object so far.
    pub(super) fails: HashMap<u16, u32>,
    pub(super) runs: HashMap<u16, u32>,
    /// Key → the proxy instance (id key) its values were last set on.
    pub(super) applied: HashMap<u16, u64>,
    /// Proxy instance (id key) → (key, object).
    pub(super) proxy_of: HashMap<u64, (u16, u16)>,
    /// Values not yet due: key -> owner time -> pieces ([`Self::advance`]).
    pub(super) incoming: HashMap<u16, BTreeMap<u32, Tick>>,
    /// The viewer's running render time ([`Self::advance`]): the shown
    /// time's steps from one drawn frame to the next, each counted up to
    /// [`RUN_STEP_MS`]. Then the last shown time it stepped from, and per key
    /// the running time its newest values came at.
    pub(super) run_ms: u32,
    pub(super) last_shown: Option<u32>,
    pub(super) came_at: HashMap<u16, u32>,
    /// Ticks applied, dropped incomplete, keys started over, dropped late.
    pub(super) ticks: [u64; 4],
    /// Per key: the owner time of the newest tick applied.
    pub(super) applied_at: HashMap<u16, u32>,
    /// The owner's values of other objects' variables (`"object.variable"`).
    pub(super) reads: HashMap<String, StateValue>,
}

/// A set of a key's slots (a slot is a `u8` on the wire).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Slots([u64; 4]);

impl Slots {
    pub(super) fn insert(&mut self, slot: u8) {
        self.0[usize::from(slot >> 6)] |= 1 << (slot & 63);
    }

    pub(super) fn contains(&self, slot: usize) -> bool {
        slot < 256 && self.0[slot >> 6] & (1 << (slot & 63)) != 0
    }
}

/// One key's values of one owner time, as its pieces arrive.
#[derive(Debug, Default)]
pub(super) struct Tick {
    pub(super) pieces: Vec<Option<KeyVars<ArrayEdit>>>,
    /// Time since the key's previous send (0: never; `None`: not given).
    pub(super) after: Option<u32>,
}

impl Tick {
    pub(super) fn complete(&self) -> bool {
        self.pieces.iter().all(Option::is_some)
    }
}

/// Ticks kept per key while waiting for their time (about 2 s of sends).
pub(super) const TICKS_KEPT: usize = 64;
/// A key with nothing drawn this long after its newest values is forgotten
/// (running render time: a hold does not count).
pub(super) const INCOMING_STALE_MS: u32 = 3000;
/// The most render time one drawn frame adds to the running time: more is a
/// hold or a stall the viewer did not run through.
pub(super) const RUN_STEP_MS: u32 = 250;

impl ViewerDraw {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn on_message(&mut self, m: MirrorDraw) {
        match m {
            MirrorDraw::Drawn { objects, .. } => {
                for (o, c) in objects {
                    self.drawn.insert(o, c);
                }
            }
            MirrorDraw::Names {
                object,
                safe,
                names,
                settled,
                ..
            } => {
                // More variables: the failures so far may have been those.
                if self
                    .names
                    .get(&object)
                    .is_none_or(|(_, n, _)| n.len() != names.len())
                {
                    self.fails.remove(&object);
                    self.failed.remove(&object);
                }
                self.names.insert(object, (safe, names, settled));
            }
            MirrorDraw::Reads { vals, .. } => {
                for (k, v) in &vals {
                    log::info!("co-op mirror draw: the owner's {k} = {v:?}");
                }
                self.reads.extend(vals);
            }
            // Values in any form.
            m @ (MirrorDraw::Vars { .. } | MirrorDraw::Ticks { .. } | MirrorDraw::Edits { .. }) => {
                if let Ok((_, time_ms, keys)) = values_of(m) {
                    self.on_ticks(time_ms, keys.into_iter());
                }
            }
        }
    }

    /// One part's values of owner time `time_ms`.
    pub(super) fn on_ticks(
        &mut self,
        time_ms: u32,
        keys: impl Iterator<Item = (Option<u32>, KeyVars<ArrayEdit>)>,
    ) {
        for (after, k) in keys {
            let (key, i, n) = (k.key, usize::from(k.piece), usize::from(k.pieces));
            self.came_at.insert(key, self.run_ms);
            let ticks = self.incoming.entry(key).or_default();
            let tick = ticks.entry(time_ms).or_insert_with(|| Tick {
                pieces: vec![None; n.max(1)],
                after,
            });
            if tick.pieces.len() == n
                && let Some(p) = tick.pieces.get_mut(i)
            {
                *p = Some(k);
            }
            // Too many waiting: apply the oldest now, in order.
            let mut over = Vec::new();
            while ticks.len() > TICKS_KEPT {
                over.extend(ticks.pop_first());
            }
            for (time, t) in over {
                self.apply_tick(key, time, t);
            }
        }
    }

    /// Apply every tick of `key` up to `at`, oldest first. An incomplete tick
    /// waits while it is the newest, else it is dropped.
    pub(super) fn advance_key(&mut self, key: u16, at: u32) {
        let Some(ticks) = self.incoming.get_mut(&key) else {
            return;
        };
        let mut due = Vec::new();
        while let Some((&time, tick)) = ticks.first_key_value() {
            if time > at || (!tick.complete() && ticks.len() == 1) {
                break;
            }
            due.extend(ticks.pop_first());
        }
        for (time, t) in due {
            self.apply_tick(key, time, t);
        }
    }

    /// Bring drawn keys' values to their poses' times; forget stale keys.
    pub(super) fn advance(&mut self, shown: impl IntoIterator<Item = (u16, u32)>, t: u32) {
        let step = self
            .last_shown
            .map_or(0, |l| t.saturating_sub(l).min(RUN_STEP_MS));
        self.run_ms = self.run_ms.saturating_add(step);
        self.last_shown = Some(t);
        for (key, at) in shown {
            self.advance_key(key, at);
        }
        let now = self.run_ms;
        let came_at = &self.came_at;
        self.incoming.retain(|key, _| {
            came_at
                .get(key)
                .is_some_and(|c| c.saturating_add(INCOMING_STALE_MS) >= now)
        });
        let incoming = &self.incoming;
        self.came_at.retain(|key, _| incoming.contains_key(key));
    }

    /// Apply `key`'s values of owner time `time`. After a missed send the
    /// values start over and the key draws plain until all have come again.
    pub(super) fn apply_tick(&mut self, key: u16, time: u32, tick: Tick) {
        if !tick.complete() {
            self.ticks[1] += 1;
            return;
        }
        let newest = self.applied_at.get(&key).copied();
        if newest.is_some_and(|n| time <= n) {
            self.ticks[3] += 1;
            return;
        }
        self.ticks[0] += 1;
        self.applied_at.insert(key, time);
        let v = self.vals.entry(key).or_default();
        if let Some(after) = tick.after {
            let previous = (after > 0).then(|| time.wrapping_sub(after));
            if previous != newest {
                v.clear();
                // `after` 0: a reused key, nothing was lost.
                if after > 0 {
                    self.ticks[2] += 1;
                }
            }
        }
        let dirty = self.dirty.entry(key).or_default();
        for k in tick.pieces.into_iter().flatten() {
            for (slot, val) in k.vals {
                let i = usize::from(slot);
                if v.len() <= i {
                    v.resize(i + 1, None);
                }
                v[i] = Some(val);
                dirty.insert(slot);
            }
            // A change to an array not held here empties the slot until
            // the next full value.
            for d in k.deltas {
                let i = usize::from(d.slot);
                if v.len() <= i {
                    v.resize(i + 1, None);
                }
                let new = match &v[i] {
                    Some(StateValue::Array(old)) => d.apply(old),
                    _ => None,
                };
                v[i] = new.map(StateValue::Array);
                dirty.insert(d.slot);
            }
        }
    }

    /// Whether proxies of `object` are drawn by the owner's code here.
    pub(super) fn runs_code(&self, object: u16) -> bool {
        self.drawn.get(&object).is_some_and(|c| {
            !self.failed.contains_key(c) && self.names.get(c).is_some_and(|(safe, ..)| *safe)
        })
    }

    pub(super) fn forget(&mut self, key: u16) {
        self.incoming.remove(&key);
        self.came_at.remove(&key);
        self.vals.remove(&key);
        self.dirty.remove(&key);
        self.applied.remove(&key);
        self.applied_at.remove(&key);
    }

    /// The values to set on `key`'s proxy (id key `idk`) before code object `code`
    /// draws it. All of them on a new instance for the key, else those given a value
    /// since the last call.
    pub(super) fn take_writes(
        &mut self,
        key: u16,
        idk: u64,
        code: u16,
    ) -> Vec<(String, StateValue)> {
        let fresh = self.applied.get(&key) != Some(&idk);
        let dirty = self.dirty.remove(&key);
        if fresh {
            self.applied.insert(key, idk);
        } else if dirty.is_none() {
            return Vec::new();
        }
        let (Some((_, names, _)), Some(vals)) = (self.names.get(&code), self.vals.get(&key)) else {
            return Vec::new();
        };
        names
            .iter()
            .zip(vals)
            .enumerate()
            .filter(|(i, _)| fresh || dirty.is_some_and(|d| d.contains(*i)))
            .filter_map(|(_, (n, v))| v.as_ref().map(|v| (n.clone(), v.clone())))
            .collect()
    }

    /// Whether every one of `n` slots of `key` holds a value.
    pub(super) fn ready(&self, key: u16, n: usize) -> bool {
        n == 0
            || self
                .vals
                .get(&key)
                .is_some_and(|v| v.len() >= n && v.iter().take(n).all(Option::is_some))
    }
}

/// `found` plus the code's `PATH_READS` the model has, in the model's order.
pub(super) fn with_path_reads(
    mut found: Vec<(String, StateValue)>,
    all: &[(String, StateValue)],
    path: &[&str],
) -> Vec<(String, StateValue)> {
    for (n, v) in all {
        if path.contains(&n.as_str()) && !found.iter().any(|(f, _)| f == n) {
            found.push((n.clone(), v.clone()));
        }
    }
    found
}

/// `Variable <object>.<name>(...) not set before reading it`: (object, name).
#[must_use]
pub fn missing_var(text: &str) -> Option<(String, String)> {
    let i = text.find("Variable ")? + "Variable ".len();
    let rest = &text[i..];
    let end = rest.find(['(', ' '])?;
    let full = &rest[..end];
    if !text[i + end..].contains("not set before reading") {
        return None;
    }
    let (obj, name) = full.rsplit_once('.')?;
    Some((obj.to_owned(), name.to_owned()))
}

/// The runner's message on one line, its "ERROR" words lowered (expected).
pub(super) fn short(text: &str) -> String {
    let t = text.trim().replace('\n', " | ");
    let t = t
        .strip_prefix("ERROR in action number 1 | ")
        .unwrap_or(&t)
        .replace(" ERROR ", " error ");
    t.chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndml_net::mirror::ArrayDelta;
    use ndml_net::msg::PeerId;

    fn arr(from: u32) -> Vec<StateValue> {
        (from..from + 40)
            .map(|i| StateValue::Real(f64::from(i)))
            .collect()
    }

    fn vars(time_ms: u32, keys: Vec<KeyVars>) -> MirrorDraw {
        MirrorDraw::Vars {
            peer: PeerId(1),
            part: 0,
            time_ms,
            keys,
        }
    }

    fn piece(key: u16, piece: u8, pieces: u8, slot: u8, v: Vec<StateValue>) -> KeyVars {
        KeyVars {
            piece,
            pieces,
            ..KeyVars::whole(key, vec![(slot, StateValue::Array(v))], Vec::new())
        }
    }

    #[test]
    fn more_variables_from_a_later_trial_clear_the_failures() {
        let names = |n: &[&str], settled: bool| MirrorDraw::Names {
            peer: PeerId(1),
            object: 808,
            safe: true,
            names: n.iter().map(|x| (*x).to_owned()).collect(),
            settled,
        };
        let mut v = ViewerDraw::default();
        v.on_message(names(&["NodeCount"], false));
        v.fails.insert(808, 5);
        v.failed.insert(808, "STRING argument is unset".into());
        // The same set again (settled): the failures stand.
        v.on_message(names(&["NodeCount"], true));
        assert_eq!(v.fails.get(&808), Some(&5));
        // More variables: a fresh start.
        v.on_message(names(&["NodeCount", "TrailX"], true));
        assert!(v.fails.is_empty() && v.failed.is_empty());
        assert!(v.names[&808].2, "settled");
    }

    #[test]
    fn a_retry_that_settles_as_before_is_no_event_line() {
        let trail = Trial {
            safe: true,
            names: vec!["NodeCount".into()],
            why: String::new(),
        };
        let mut o = OwnerDraw::default();
        assert!(o.result_is_new(230, &trail), "the first result");
        assert!(!o.result_is_new(230, &trail), "the same after a retry");
        assert!(o.result_is_new(240, &trail), "another code object");
        let grown = Trial {
            names: vec!["NodeCount".into(), "TrailX".into()],
            ..trail.clone()
        };
        assert!(o.result_is_new(230, &grown), "more variables");
        assert!(!o.result_is_new(230, &grown));
        assert!(o.result_is_new(230, &trail), "back to fewer is new too");
    }

    #[test]
    fn a_settled_code_is_tried_again_after_a_freeze_and_after_a_while() {
        let trail = Trial {
            safe: true,
            names: vec!["NodeCount".into()],
            why: String::new(),
        };
        let mut o = OwnerDraw {
            tick: 100,
            ..OwnerDraw::default()
        };
        o.trials.insert(230, trail.clone());
        o.settled_at.insert(230, 100);
        o.trials.insert(240, trail.clone());
        o.settled_at.insert(240, 100);
        let live: HashSet<u32> = [230].into();
        o.tick = 101;
        assert!(o.retries_due(&live).is_empty());
        // The upgrade screen (new gear): every live settled code again.
        o.frozen();
        assert_eq!(o.retries_due(&live), [230]);
        o.retry(230);
        assert!(!o.trials.contains_key(&230));
        let t = &o.trying[&230];
        assert!(t.again && t.merged == trail && t.done == 0);
        // Its result stands meanwhile, unsettled.
        assert_eq!(
            o.current(230, false).map(|(t, s)| (t.names.len(), s)),
            Some((1, false))
        );
        // The freeze is taken once; a while later, the rest (if live).
        assert!(o.retries_due(&live).is_empty());
        o.tick = 100 + RETRY_EVERY;
        assert!(o.retries_due(&live).is_empty(), "240 has no live instance");
        assert_eq!(o.retries_due(&[230, 240].into()), [240]);
    }

    #[test]
    fn trials_merge_to_the_union_of_the_clean_ones() {
        let t = |safe: bool, names: &[&str], why: &str| Trial {
            safe,
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            why: why.to_owned(),
        };
        let mut tr = Trying {
            done: 0,
            first: 0,
            next: 0,
            merged: t(false, &[], ""),
            again: false,
        };
        // A young trail: its code reads only three variables.
        tr.add(t(true, &["NodeCount", "trailAlpha0", "trailAlpha1"], ""));
        // An older one also reads its arrays; the first three keep their slots.
        tr.add(t(true, &["TrailX", "NodeCount", "TrailY"], ""));
        // A trial that failed on its model changes nothing.
        tr.add(t(false, &[], "reads TrailD, which the instance lacks"));
        assert_eq!(tr.done, 3);
        assert!(tr.merged.safe && tr.merged.why.is_empty());
        assert_eq!(
            tr.merged.names,
            [
                "NodeCount",
                "trailAlpha0",
                "trailAlpha1",
                "TrailX",
                "TrailY"
            ]
        );
        // Failed first, then clean: clean.
        let mut tr = Trying {
            done: 0,
            first: 0,
            next: 0,
            merged: t(false, &[], ""),
            again: false,
        };
        tr.add(t(false, &[], "bool argument is unset"));
        assert!(!tr.merged.safe && tr.merged.why == "bool argument is unset");
        tr.add(t(true, &["col"], ""));
        assert!(tr.merged.safe && tr.merged.names == ["col"] && tr.merged.why.is_empty());
    }

    #[test]
    fn a_keys_values_apply_whole_and_at_their_time() {
        let mut v = ViewerDraw::default();
        // Tick 100: two pieces (x and y points), the second arriving last.
        v.on_message(vars(100, vec![piece(7, 0, 2, 0, arr(0))]));
        v.advance([(7, 100)], 100);
        assert!(!v.ready(7, 2), "half a tick is not applied");
        v.on_message(vars(100, vec![piece(7, 1, 2, 1, arr(0))]));
        // Tick 116 is here, but the pose drawn is still that of 100.
        let d = ArrayDelta::between(0, &arr(0), &arr(1)).unwrap();
        v.on_message(vars(116, vec![KeyVars::whole(7, Vec::new(), vec![d])]));
        v.advance([(7, 100)], 100);
        assert!(v.ready(7, 2));
        assert_eq!(v.vals[&7][0], Some(StateValue::Array(arr(0))));
        v.advance([(7, 116)], 116);
        assert_eq!(v.vals[&7][0], Some(StateValue::Array(arr(1))));
        // Tick 133 lost a piece: it waits while it is the newest, and is
        // dropped once tick 150 is in; the values stay those of 116, both
        // arrays from one moment.
        v.on_message(vars(133, vec![piece(7, 1, 2, 1, arr(2))]));
        v.advance([(7, 140)], 140);
        assert_eq!(v.ticks, [2, 0, 0, 0]);
        v.on_message(vars(150, vec![piece(7, 1, 2, 1, arr(3))]));
        v.advance([(7, 140)], 140);
        assert_eq!(v.vals[&7][0], Some(StateValue::Array(arr(1))));
        assert_eq!(v.vals[&7][1], Some(StateValue::Array(arr(0))));
        assert_eq!(v.ticks, [2, 1, 0, 0]);
        // A change to an array this viewer does not hold (tick 150 lost):
        // the slot is emptied, the key not ready until a full value.
        let d = ArrayDelta::between(1, &arr(5), &arr(6)).unwrap();
        v.on_message(vars(166, vec![KeyVars::whole(7, Vec::new(), vec![d])]));
        v.on_message(vars(183, vec![KeyVars::whole(7, Vec::new(), Vec::new())]));
        v.advance([(7, 170)], 170);
        assert_eq!(v.vals[&7][1], None);
        assert!(!v.ready(7, 2));
        // A key not drawn for a while (running render time) is forgotten.
        v.on_message(vars(150, vec![piece(8, 0, 1, 0, arr(0))]));
        let mut t = 170;
        while t <= 170 + INCOMING_STALE_MS + 100 {
            t += 100;
            v.advance([], t);
        }
        assert!(!v.incoming.contains_key(&8));
    }

    /// A hold (a pause, an upgrade screen) longer than `INCOMING_STALE_MS`
    /// with more than `TICKS_KEPT` of a key's values waiting does not cost
    /// the key its values: the hold's time is not running render time.
    #[test]
    fn a_hold_does_not_cost_a_key_its_values() {
        let tick = |time_ms, after, vals: Vec<(u8, StateValue)>| MirrorDraw::Edits {
            peer: PeerId(1),
            part: 0,
            time_ms,
            keys: vec![(after, KeyVars::whole(7, vals, Vec::new()))],
        };
        let n = |x: f64| StateValue::Real(x);
        let mut v = ViewerDraw::default();
        v.on_message(tick(100, 0, vec![(0, n(4.0)), (1, n(40.0)), (2, n(9.0))]));
        v.advance([(7, 100)], 100);
        // 70 more sends, every 16 ms, the pose drawn still that of 100 when
        // the hold begins: the oldest over `TICKS_KEPT` go in order, the
        // rest wait.
        let pending = TICKS_KEPT as u32 + 6;
        let mut time = 100;
        for i in 0..pending {
            time += 16;
            v.on_message(tick(time, 16, vec![(1, n(41.0 + f64::from(i)))]));
        }
        assert_eq!(v.ticks, [7, 0, 0, 0], "the 6 over the cap applied in order");
        // The hold: 5 s with no frame drawn; the first frame after it does
        // not show the key yet (its new poses still on the way).
        let after_hold = time + 5000;
        v.advance([], after_hold);
        // The key's first send after the hold names its last one before it.
        v.on_message(tick(
            after_hold + 50,
            after_hold + 50 - time,
            vec![(1, n(99.0))],
        ));
        v.advance([(7, after_hold + 50)], after_hold + 66);
        assert_eq!(v.ticks[2], 0, "no key started over at the hold");
        assert_eq!(v.ticks[0], 1 + u64::from(pending) + 1);
        assert!(v.ready(7, 3));
        assert_eq!(v.vals[&7][1], Some(n(99.0)));
    }

    #[test]
    fn a_key_whose_send_was_lost_starts_over() {
        let tick = |time_ms, after, vals: Vec<(u8, StateValue)>| MirrorDraw::Edits {
            peer: PeerId(1),
            part: 0,
            time_ms,
            keys: vec![(after, KeyVars::whole(7, vals, Vec::new()))],
        };
        let n = |x: f64| StateValue::Real(x);
        let mut v = ViewerDraw::default();
        // A trail: node count (slot 0), points (slot 1), colour (slot 2).
        v.on_message(tick(100, 0, vec![(0, n(4.0)), (1, n(40.0)), (2, n(9.0))]));
        v.advance([(7, 100)], 100);
        assert!(v.ready(7, 3));
        // Tick 116 (count 5) never arrives; 133 changes only the points.
        v.on_message(tick(133, 17, vec![(1, n(50.0))]));
        v.advance([(7, 133)], 133);
        assert_eq!(v.ticks, [2, 0, 1, 0]);
        // Not drawn with the count of 100 and the points of 133.
        assert!(!v.ready(7, 3));
        assert_eq!(v.vals[&7][1], Some(n(50.0)));
        // Late, older than what is applied: dropped.
        v.on_message(tick(116, 16, vec![(0, n(5.0)), (1, n(45.0))]));
        v.advance([(7, 140)], 140);
        assert_eq!(v.ticks[3], 1);
        // The full send: every value of one tick again.
        v.on_message(tick(150, 17, vec![(0, n(5.0)), (1, n(55.0)), (2, n(9.0))]));
        v.advance([(7, 150)], 150);
        assert!(v.ready(7, 3));
        assert_eq!(v.ticks, [3, 0, 1, 1]);
    }

    #[test]
    fn missing_variables_are_read_from_the_runner_message() {
        let t = "ERROR in action number 1\nof Draw Event for object oDemoPainter:\nVariable oDemoPainter.shade(100752, -2147483648) not set before reading it.\n at gml_Object_oDemoBurst_Draw_0 (line 1)";
        assert_eq!(
            missing_var(t),
            Some(("oDemoPainter".into(), "shade".into()))
        );
        let other = "Variable oDemoHub.helperNear(100, -1) not set before reading it.";
        assert_eq!(missing_var(other).unwrap().0, "oDemoHub");
        assert_eq!(missing_var("DoAdd :2: illegal arguments"), None);
    }

    #[test]
    fn a_proxy_is_set_the_slots_that_changed_and_all_on_a_new_instance() {
        let names = |w: &[(String, StateValue)]| -> Vec<String> {
            w.iter().map(|(n, _)| n.clone()).collect()
        };
        let mut v = ViewerDraw::default();
        v.on_message(MirrorDraw::Names {
            peer: PeerId(1),
            object: 5,
            safe: true,
            names: vec!["a".into(), "b".into(), "c".into()],
            settled: true,
        });
        // The key's first draw, on proxy 900, sets all three slots.
        let all = vec![
            (0, StateValue::Real(1.0)),
            (1, StateValue::Real(2.0)),
            (2, StateValue::Array(arr(0))),
        ];
        v.on_message(vars(100, vec![KeyVars::whole(7, all, Vec::new())]));
        v.advance([(7, 100)], 100);
        assert_eq!(names(&v.take_writes(7, 900, 5)), ["a", "b", "c"]);
        assert!(v.take_writes(7, 900, 5).is_empty());
        // A value and an array change: those two slots, with the new values.
        let d = ArrayDelta::between(2, &arr(0), &arr(1)).unwrap();
        let tick = KeyVars::whole(7, vec![(1, StateValue::Real(5.0))], vec![d]);
        v.on_message(vars(116, vec![tick]));
        v.advance([(7, 116)], 116);
        assert_eq!(
            v.take_writes(7, 900, 5),
            vec![
                ("b".to_owned(), StateValue::Real(5.0)),
                ("c".to_owned(), StateValue::Array(arr(1)))
            ]
        );
        // Two ticks between two draws: the slots of both, each once, newest values.
        let first = KeyVars::whole(7, vec![(0, StateValue::Real(8.0))], Vec::new());
        let second = vec![(0, StateValue::Real(9.0)), (1, StateValue::Real(6.0))];
        v.on_message(vars(133, vec![first]));
        v.on_message(vars(150, vec![KeyVars::whole(7, second, Vec::new())]));
        v.advance([(7, 150)], 150);
        assert_eq!(
            v.take_writes(7, 900, 5),
            vec![
                ("a".to_owned(), StateValue::Real(9.0)),
                ("b".to_owned(), StateValue::Real(6.0))
            ]
        );
        // The key on a new instance: every value, though none came since.
        assert_eq!(names(&v.take_writes(7, 901, 5)), ["a", "b", "c"]);
        assert!(v.take_writes(7, 901, 5).is_empty());
        // A forgotten key that comes back starts with every value.
        v.forget(7);
        assert!(v.take_writes(7, 901, 5).is_empty(), "no values held");
        let again = vec![
            (0, StateValue::Real(1.0)),
            (1, StateValue::Real(2.0)),
            (2, StateValue::Array(arr(0))),
        ];
        v.on_message(vars(400, vec![KeyVars::whole(7, again, Vec::new())]));
        v.advance([(7, 400)], 400);
        assert_eq!(names(&v.take_writes(7, 901, 5)), ["a", "b", "c"]);
    }

    #[test]
    fn a_slot_set_holds_every_wire_slot() {
        let mut s = Slots::default();
        for slot in [0u8, 63, 64, 200, 255] {
            assert!(!s.contains(usize::from(slot)));
            s.insert(slot);
            assert!(s.contains(usize::from(slot)));
        }
        assert!(!s.contains(1) && !s.contains(256) && !s.contains(100_000));
    }
}
