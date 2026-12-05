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

//! Instance ids as numbers, and per-instance state kept by address and stamp.
//!
//! - The game hands a freed address to a later instance, often in the same
//!   frame.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use ndml_sdk::Value;

/// An instance id as a number (ids come back as refs or reals; small, so the casts are exact).
#[must_use]
pub fn id_number(v: &Value) -> Option<i64> {
    match v {
        Value::Ref(p) => Some((*p & 0xFFFF_FFFF) as i64),
        other => other.as_f64().filter(|n| n.is_finite()).map(|n| n as i64),
    }
}

/// An event observer's instance id (`ObservedEvent::id`) as [`id_number`] reads
/// the same instance's `id`: the low 32 bits, unsigned.
#[must_use]
pub fn observed_id(id: i32) -> i64 {
    i64::from(id.cast_unsigned())
}

/// One instance as a record names it: its address and its stamp (by default its
/// id).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstKey<S = i64> {
    pub addr: usize,
    pub stamp: S,
}

/// Per-instance entries by address, each with the stamp of the instance it is
/// for. An entry goes only through its own stamp, so an older instance's end
/// keeps a newer one's.
#[derive(Debug, Clone)]
pub struct KeyMap<S, V = ()> {
    map: HashMap<usize, (S, V)>,
}

impl<S, V> Default for KeyMap<S, V> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<S: Copy + PartialEq, V> KeyMap<S, V> {
    /// Records the entry of the instance `stamp` at `addr`. Returns the entry it
    /// replaces.
    pub fn insert(&mut self, addr: usize, stamp: S, v: V) -> Option<(S, V)> {
        self.map.insert(addr, (stamp, v))
    }

    /// The entry at `addr`, whoever's it is.
    #[must_use]
    pub fn at(&self, addr: usize) -> Option<(S, &V)> {
        self.map.get(&addr).map(|(s, v)| (*s, v))
    }

    /// The entry at `addr`, whoever's it is, to change.
    pub fn at_mut(&mut self, addr: usize) -> Option<(S, &mut V)> {
        self.map.get_mut(&addr).map(|(s, v)| (*s, v))
    }

    /// The stamp of the entry at `addr`.
    #[must_use]
    pub fn stamp(&self, addr: usize) -> Option<S> {
        self.map.get(&addr).map(|(s, _)| *s)
    }

    /// The entry of the instance `stamp` at `addr`.
    #[must_use]
    pub fn get(&self, addr: usize, stamp: S) -> Option<&V> {
        self.map
            .get(&addr)
            .filter(|(s, _)| *s == stamp)
            .map(|(_, v)| v)
    }

    /// Removes the instance `stamp`'s entry at `addr`, unless a later instance's
    /// is there.
    pub fn remove(&mut self, addr: usize, stamp: S) -> Option<V> {
        if self.map.get(&addr).is_some_and(|(s, _)| *s == stamp) {
            self.map.remove(&addr).map(|(_, v)| v)
        } else {
            None
        }
    }

    /// Removes the entry at `addr`, whoever's it is.
    pub fn take(&mut self, addr: usize) -> Option<(S, V)> {
        self.map.remove(&addr)
    }

    #[must_use]
    pub fn contains(&self, addr: usize) -> bool {
        self.map.contains_key(&addr)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Every entry: (address, stamp, value).
    pub fn iter(&self) -> impl Iterator<Item = (usize, S, &V)> {
        self.map.iter().map(|(a, (s, v))| (*a, *s, v))
    }

    /// Every entry taken out: (address, stamp, value).
    pub fn drain(&mut self) -> impl Iterator<Item = (usize, S, V)> + '_ {
        self.map.drain().map(|(a, (s, v))| (a, s, v))
    }

    /// Only the entries `keep` says yes to.
    pub fn retain(&mut self, mut keep: impl FnMut(usize, S, &mut V) -> bool) {
        self.map.retain(|a, (s, v)| keep(*a, *s, v));
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_as_numbers() {
        assert_eq!(id_number(&Value::Real(100_123.0)), Some(100_123));
        assert_eq!(id_number(&Value::Ref((1 << 32) | 0x4d)), Some(77));
    }

    /// An observed id is the number [`id_number`] reads from the same instance's
    /// `id`.
    #[test]
    fn an_observed_id_stamps_as_the_instances_id_reads() {
        for id in [0, 1, 100_000, 151_043, 2_000_000, i32::MAX] {
            let as_read = Value::Ref((0x0400_0001_u64 << 32) | u64::from(id.cast_unsigned()));
            assert_eq!(Some(observed_id(id)), id_number(&as_read), "id {id}");
            assert_eq!(
                Some(observed_id(id)),
                id_number(&Value::Real(f64::from(id))),
                "id {id} as a real"
            );
        }
    }

    /// An older instance's end leaves the entry of a newer one at the same
    /// address.
    #[test]
    fn an_older_instances_end_leaves_a_newer_ones_entry_at_its_address() {
        const K: usize = 0x5000;
        let mut m: KeyMap<u16> = KeyMap::default();
        assert_eq!(m.insert(K, 10, ()), None);
        assert_eq!(
            m.insert(K, 20, ()),
            Some((10, ())),
            "the older one's, replaced"
        );
        assert_eq!(m.remove(K, 10), None, "the older one's end");
        assert_eq!(m.stamp(K), Some(20), "K still gives 20");
        assert_eq!(m.remove(K, 20), Some(()));
        assert!(m.is_empty());
    }

    #[test]
    fn an_entry_answers_for_its_own_stamp_and_the_address_for_whoever_is_there() {
        let mut m: KeyMap<i64, u64> = KeyMap::default();
        m.insert(1, 100, 5);
        m.insert(2, 200, 6);
        assert_eq!(m.get(1, 100), Some(&5));
        assert_eq!(m.get(1, 101), None, "another instance at the address");
        assert_eq!(m.at(1), Some((100, &5)));
        if let Some((_, v)) = m.at_mut(2) {
            *v = 7;
        }
        m.retain(|_, s, v| s != 100 && *v == 7);
        assert_eq!(m.len(), 1);
        assert!(m.contains(2) && !m.contains(1));
        assert_eq!(m.take(2), Some((200, 7)));
        m.insert(3, 300, 1);
        assert_eq!(m.iter().count(), 1);
        assert_eq!(m.drain().collect::<Vec<_>>(), vec![(3, 300, 1)]);
        assert!(m.is_empty());
        m.insert(4, 400, 1);
        m.clear();
        assert!(m.is_empty());
        let k = InstKey {
            addr: 3,
            stamp: 300,
        };
        assert_eq!(
            k,
            InstKey {
                addr: 3,
                stamp: 300_i64
            }
        );
    }
}
