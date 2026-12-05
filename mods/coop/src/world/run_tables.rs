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

//! The world's own per-run tables, replaced whole at a run's start (pure).

#![forbid(unsafe_code)]

use std::collections::HashMap;

use ndml_net::msg::NetId;
use ndml_sdk::Value;

use crate::ids::{InstKey, KeyMap};

/// The world's own per-run tables (each area keeps its own), replaced whole
/// at a run's start.
#[derive(Debug, Default)]
pub struct RunTables {
    /// Host: damage reports that arrived while frozen (a deactivated enemy
    /// cannot take a hull write); they wait for the first running frame.
    pub held_reports: Vec<ndml_net::msg::DamageReport>,
    /// Host: status report entries held the same way (frozen, or the enemy
    /// deactivated), the newest per (peer, enemy).
    pub held_status: ndml_net::status::StatusHold,
    /// Client: enemies made here that no table took, by instance (maker
    /// object, frame made, made while frozen): named when they turn up as
    /// strays.
    pub untracked: KeyMap<i64, (Option<u32>, u64, bool)>,
    /// Client: copies dying the host's death.
    pub dying: Dying,
    /// Client: copies removed in the last 30 frames (key -> net id, frame),
    /// named in the stray log.
    pub removed: HashMap<usize, (NetId, u64)>,
}

/// Client: copies dying the host's death, by instance, with the frame.
/// Left alone by the Step hold and forgotten after 30 frames.
#[derive(Debug, Default)]
pub struct Dying(KeyMap<i64, u64>);

impl Dying {
    /// The copy `id` at `addr` dies the host's death at `frame`.
    pub fn note(&mut self, addr: usize, id: &Value, frame: u64) {
        if let Some(stamp) = crate::ids::id_number(id) {
            self.0.insert(addr, stamp, frame);
        }
    }

    /// The stamp of the dying copy noted at `addr`, if any.
    #[must_use]
    pub fn at(&self, addr: usize) -> Option<i64> {
        self.0.stamp(addr)
    }

    /// Whether `inst` is a dying copy.
    #[must_use]
    pub fn is(&self, inst: InstKey) -> bool {
        self.0.get(inst.addr, inst.stamp).is_some()
    }

    /// Entries older than 30 frames at `frame` go.
    pub fn expire(&mut self, frame: u64) {
        self.0.retain(|_, _, f| *f + 30 >= frame);
    }
}

#[cfg(test)]
mod tests {
    use ndml_sdk::Value;

    use super::{Dying, InstKey};

    /// A copy made at a dying copy's address is not dying.
    #[test]
    fn a_copy_made_at_a_dying_copys_address_is_not_dying() {
        const AT: usize = 0x9000;
        let mut d = Dying::default();
        d.note(AT, &Value::Real(150_000.0), 10);
        assert_eq!(d.at(AT), Some(150_000), "something is noted there");
        let new = InstKey {
            addr: AT,
            stamp: 150_100,
        };
        assert!(!d.is(new), "the new copy at the address");
        assert!(d.is(InstKey {
            addr: AT,
            stamp: 150_000
        }));
        // Forgotten 30 frames on.
        d.expire(40);
        assert!(d.at(AT).is_some());
        d.expire(41);
        assert_eq!(d.at(AT), None);
    }
}
