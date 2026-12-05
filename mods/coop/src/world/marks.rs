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

//! The world's reserved wire numbers: the pseudo built-in indices a state
//! carries past [`BUILTINS`] and the pseudo-call names a `WorldCall` carries
//! in place of a game script. Each index has one meaning.

#![forbid(unsafe_code)]

use ndml_net::msg::{NetId, StateValue};

use super::state::BUILTINS;

/// Pseudo built-in index on the wire: another instance ran this one's user
/// event 1 before its first state (a cargo engine on each car, which makes
/// the car's trails); the receiver runs the copy's user event 1 after set-up.
pub const EVENT1: u8 = 251;
/// Pseudo built-in index on the wire: one follower in a first state or a
/// shared shot's built-ins (`followers::encode`); may repeat.
pub const FOLLOWER: u8 = 252;
/// Pseudo built-in index on the wire: the host's instance's age (frames since
/// first seen) when a repair was read; the receiver applies the repair when
/// its copy is that old. Only in repairs.
pub const AGE: u8 = 253;
/// Pseudo built-in index on the wire: the instance that made this one when
/// that is not an enemy but is replicated as a dependency (the Star Eater's
/// controller). Only in a first state; the receiver makes the maker first and
/// writes nothing.
pub const MAKER: u8 = 254;
/// Pseudo built-in index on the wire: how the host's instance was born, in a
/// first state. `ORIGIN_COPY`: by `instance_copy`, so the copy's set-up
/// step must not run again.
pub const ORIGIN: u8 = 255;
/// [`ORIGIN`]: made by `instance_copy`.
const ORIGIN_COPY: i32 = 1;

/// Every reserved index, one per wire number.
pub const INDICES: [u8; 5] = [EVENT1, FOLLOWER, AGE, MAKER, ORIGIN];

// The indices are distinct and none is a built-in's.
const _: () = {
    let mut a = 0;
    while a < INDICES.len() {
        assert!(
            INDICES[a] as usize >= BUILTINS.len(),
            "a reserved index is a built-in's"
        );
        let mut b = a + 1;
        while b < INDICES.len() {
            assert!(INDICES[a] != INDICES[b], "two marks share one index");
            b += 1;
        }
        a += 1;
    }
};

/// The pseudo-call carrying one host phase change: net id, its count, the
/// phase, the timer.
pub const PHASE_CALL: &str = "ndml:phase";
/// The pseudo-call carrying the wave director's values.
pub const DIRECTOR_CALL: &str = "ndml:director";
/// The pseudo-call carrying the host's body list.
pub const BODIES_CALL: &str = "ndml:bodies";

/// Every pseudo-call name.
pub const CALLS: [&str; 3] = [PHASE_CALL, DIRECTOR_CALL, BODIES_CALL];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn starts_ndml(s: &str) -> bool {
    let (s, p) = (s.as_bytes(), b"ndml:");
    if s.len() <= p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if s[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

// The names are distinct and start `ndml:`, which no game script's name has.
const _: () = {
    let mut a = 0;
    while a < CALLS.len() {
        assert!(starts_ndml(CALLS[a]), "a pseudo-call name without ndml:");
        let mut b = a + 1;
        while b < CALLS.len() {
            assert!(!same(CALLS[a], CALLS[b]), "two pseudo-calls share a name");
            b += 1;
        }
        a += 1;
    }
};

/// The mark "another instance ran this one's user event 1".
#[must_use]
pub fn event1_mark() -> (u8, StateValue) {
    (EVENT1, StateValue::Whole(1))
}

/// One follower (`followers::encode`'s value).
#[must_use]
pub fn follower(v: StateValue) -> (u8, StateValue) {
    (FOLLOWER, v)
}

/// A repair's age, in frames.
#[must_use]
pub fn age(frames: u64) -> (u8, StateValue) {
    (
        AGE,
        StateValue::Whole(i32::try_from(frames).unwrap_or(i32::MAX)),
    )
}

/// The replicated maker's net id.
#[must_use]
pub fn maker(net: NetId) -> (u8, StateValue) {
    (MAKER, StateValue::Instance(net))
}

/// The mark "made by `instance_copy`".
#[must_use]
pub fn born_by_copy() -> (u8, StateValue) {
    (ORIGIN, StateValue::Whole(ORIGIN_COPY))
}

/// One reserved entry, decoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark<'a> {
    /// [`event1_mark`].
    MakerRanEvent1,
    /// [`follower`]: its value, for `followers::decode`.
    Follower(&'a StateValue),
    /// [`age`].
    Age(u64),
    /// [`maker`].
    Maker(NetId),
    /// [`born_by_copy`].
    BornByCopy,
}

fn is_number(v: &StateValue) -> bool {
    matches!(
        v,
        StateValue::Whole(_) | StateValue::Real(_) | StateValue::Real32(_) | StateValue::Int(_)
    )
}

/// A built-in entry as a mark, as written or after the wire. `None` for a
/// built-in's index, or a value that is none of its index's meanings.
#[must_use]
pub fn decode(i: u8, v: &StateValue) -> Option<Mark<'_>> {
    match i {
        EVENT1 => is_number(v).then_some(Mark::MakerRanEvent1),
        FOLLOWER => Some(Mark::Follower(v)),
        AGE => match v.clone().expanded() {
            StateValue::Real(n) if n >= 0.0 => Some(Mark::Age(n as u64)),
            StateValue::Int(n) => u64::try_from(n).ok().map(Mark::Age),
            _ => None,
        },
        MAKER => match v {
            StateValue::Instance(m) => Some(Mark::Maker(*m)),
            _ => None,
        },
        ORIGIN => matches!(
            v.clone().expanded(),
            StateValue::Real(n) if (n - f64::from(ORIGIN_COPY)).abs() < 0.5
        )
        .then_some(Mark::BornByCopy),
        _ => None,
    }
}

/// Every mark among a state's built-ins, in order.
pub fn marks(builtins: &[(u8, StateValue)]) -> impl Iterator<Item = Mark<'_>> {
    builtins.iter().filter_map(|(i, v)| decode(*i, v))
}

/// Whether a first state says another instance ran the host's instance's
/// user event 1 before it ([`event1_mark`]).
#[must_use]
pub fn maker_ran_event1(builtins: &[(u8, StateValue)]) -> bool {
    marks(builtins).any(|m| m == Mark::MakerRanEvent1)
}

/// The age a repair was read at ([`age`]), if it says.
#[must_use]
pub fn age_of(builtins: &[(u8, StateValue)]) -> Option<u64> {
    marks(builtins).find_map(|m| match m {
        Mark::Age(a) => Some(a),
        _ => None,
    })
}

/// The maker a first state of `own` names ([`maker`]), if any and not
/// itself.
#[must_use]
pub fn maker_of(builtins: &[(u8, StateValue)], own: NetId) -> Option<NetId> {
    marks(builtins).find_map(|m| match m {
        Mark::Maker(n) if n != own => Some(n),
        _ => None,
    })
}

/// Whether a first state says the host's instance was made by
/// `instance_copy` ([`born_by_copy`]).
#[must_use]
pub fn born_by_copy_in(builtins: &[(u8, StateValue)]) -> bool {
    marks(builtins).any(|m| m == Mark::BornByCopy)
}

/// The follower values among a state's built-ins ([`follower`]).
pub fn followers(builtins: &[(u8, StateValue)]) -> impl Iterator<Item = &StateValue> {
    marks(builtins).filter_map(|m| match m {
        Mark::Follower(v) => Some(v),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndml_net::msg::{InstanceStateIx, Message};

    /// What a reader takes from a state's built-ins.
    #[derive(Debug, PartialEq)]
    struct Read {
        event1: bool,
        followers: usize,
        age: Option<u64>,
        maker: Option<NetId>,
        copy: bool,
    }

    fn read(b: &[(u8, StateValue)], event1: fn(&[(u8, StateValue)]) -> bool) -> Read {
        Read {
            event1: event1(b),
            followers: followers(b).count(),
            age: age_of(b),
            maker: maker_of(b, 7),
            copy: born_by_copy_in(b),
        }
    }

    /// The entries as the receiver has them: compact, through the wire,
    /// expanded.
    fn through_the_wire(b: &[(u8, StateValue)]) -> Vec<(u8, StateValue)> {
        let msg = Message::InstanceStateIx(InstanceStateIx {
            net_id: 7,
            object: 762,
            seq: 0,
            part: 0,
            parts: 1,
            vars: Vec::new(),
            builtins: b.iter().map(|(i, v)| (*i, v.clone().compact())).collect(),
            alarms: Vec::new(),
        });
        let Ok(Message::InstanceStateIx(back)) = Message::decode(&msg.encode().unwrap()) else {
            panic!("not a state")
        };
        back.builtins
            .into_iter()
            .map(|(i, v)| (i, v.expanded()))
            .collect()
    }

    /// The mark and follower combinations a reader gets wrong, both ways.
    fn misread(event1: fn(&[(u8, StateValue)]) -> bool) -> Vec<String> {
        let glow = StateValue::Array(vec![
            StateValue::Int(700),
            StateValue::Struct(vec![("a".into(), StateValue::Real(1.5))]),
            StateValue::Array(Vec::new()),
            StateValue::Array(Vec::new()),
            StateValue::Array(Vec::new()),
        ]);
        let mut bad = Vec::new();
        for set in 0..16u8 {
            for n in 0..3 {
                let want = Read {
                    event1: set & 1 != 0,
                    followers: n,
                    age: (set & 2 != 0).then_some(240),
                    maker: (set & 4 != 0).then_some(17),
                    copy: set & 8 != 0,
                };
                let mut b = vec![(9, StateValue::Real(10.0)), (0, StateValue::Real(512.0))];
                if want.copy {
                    b.push(born_by_copy());
                }
                for _ in 0..n {
                    b.push(follower(glow.clone()));
                }
                if want.event1 {
                    b.push(event1_mark());
                }
                if let Some(m) = want.maker {
                    b.push(maker(m));
                }
                if let Some(a) = want.age {
                    b.push(age(a));
                }
                for (how, got) in [
                    ("as written", read(&b, event1)),
                    ("through the wire", read(&through_the_wire(&b), event1)),
                ] {
                    if got != want {
                        bad.push(format!("{how}: wrote {want:?}, read {got:?}"));
                    }
                }
            }
        }
        bad
    }

    /// A reader that takes any entry of the followers' index for the mark.
    fn event1_from_any_follower(b: &[(u8, StateValue)]) -> bool {
        b.iter().any(|(i, _)| *i == FOLLOWER)
    }

    #[test]
    fn every_mark_combination_reads_back_as_written() {
        let bad = misread(maker_ran_event1);
        assert!(bad.is_empty(), "{bad:#?}");
        // A reader that takes followers for the mark is caught.
        let loose = misread(event1_from_any_follower);
        let followers_read_as_the_mark = loose
            .iter()
            .filter(|l| l.contains("event1: false, followers: ") && !l.contains("followers: 0"))
            .count();
        assert_eq!(
            (loose.len(), followers_read_as_the_mark),
            (48, 32),
            "{loose:#?}"
        );
    }

    /// Each meaning has its own index, read by the index alone.
    #[test]
    fn the_event1_mark_and_a_follower_never_share_an_index() {
        assert_ne!(EVENT1, FOLLOWER);
        let one = StateValue::Whole(1);
        assert_eq!(decode(FOLLOWER, &one), Some(Mark::Follower(&one)));
        assert!(!maker_ran_event1(&[follower(one.clone())]));
        assert_eq!(followers(&[follower(one.clone())]).count(), 1);
        assert_eq!(decode(EVENT1, &one), Some(Mark::MakerRanEvent1));
        let list = StateValue::Array(Vec::new());
        assert_eq!(
            decode(EVENT1, &list),
            None,
            "no follower at the mark's index"
        );
        assert_eq!(followers(&[event1_mark()]).count(), 0);
    }

    #[test]
    fn a_reserved_index_with_a_value_of_no_meaning_is_no_mark() {
        assert_eq!(decode(MAKER, &StateValue::Real(3.0)), None);
        assert_eq!(decode(AGE, &StateValue::Real(-1.0)), None);
        assert_eq!(decode(ORIGIN, &StateValue::Whole(2)), None);
        assert_eq!(decode(9, &StateValue::Real(10.0)), None);
        let big = StateValue::Unsupported(255);
        assert_eq!(decode(FOLLOWER, &big), Some(Mark::Follower(&big)));
        assert_eq!(maker_of(&[maker(7)], 7), None, "a maker is never itself");
    }
}
