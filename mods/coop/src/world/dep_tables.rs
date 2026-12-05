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

//! The dependencies' tables, both roles (pure). The host's records are by
//! instance, so a later instance at a gone one's address is not it.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use ndml_net::msg::NetId;
use ndml_sdk::Value;

use crate::hook_safety::CallDepth;
use crate::ids::{InstKey, KeyMap};

/// A maker's record of an enemy it made: (maker key, its object, its id).
pub type Maker = (usize, u16, Value);

/// Dependency bookkeeping (both roles).
#[derive(Debug, Default)]
pub struct Deps {
    /// Host: dependencies with their ids, ticked by the run step.
    host: KeyMap<i64, Value>,
    /// Host: the highest instance id when the run started (`None`: not read
    /// yet, no dependency is taken).
    pub watermark: Option<f64>,
    /// Host: objects judged (eligible or not by ancestry).
    pub eligible: HashMap<u16, bool>,
    /// Host: the non-enemy making an enemy now (a stack: creates nest).
    pub makers_pending: Vec<Maker>,
    /// Host: the enemies non-enemies made: their maker, and the frame.
    makers: KeyMap<i64, (Maker, u64)>,
    /// Host: instances the wave code made (world spawns): what they make is
    /// a world spawn too.
    world: KeyMap<i64>,
    /// Host: world spawns being made now (creates nest), and the ones made
    /// inside another's create, taken after it.
    pub(crate) world_depth: CallDepth,
    pub world_pending: Vec<(usize, u16, Value)>,
    /// Host: `oSpawner` (its family stays each game's own), once looked up.
    pub spawner_root: Option<u32>,
    pub spawner_looked_up: bool,
    /// Client: objects that arrived as dependencies.
    pub kinds: HashSet<u32>,
    /// Client: dependency copies (net id, id), ticked by the run step.
    pub client: Vec<(NetId, Value)>,
    /// Client: they are being ticked now (at the run step), so none rides
    /// its leader's last tick (`put_back::plan`).
    pub client_ticking: bool,
}

impl Deps {
    /// A new run.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Host: `inst` is a dependency, with id `id`.
    pub fn add_dependency(&mut self, inst: InstKey, id: Value) {
        self.host.insert(inst.addr, inst.stamp, id);
    }

    /// Host: whether `inst` is a dependency taken.
    #[must_use]
    pub fn is_dependency(&self, inst: InstKey) -> bool {
        self.host.get(inst.addr, inst.stamp).is_some()
    }

    /// Host: the dependencies and their ids, to tick.
    pub fn dependencies(&self) -> Vec<(InstKey, Value)> {
        self.host
            .iter()
            .map(|(addr, stamp, id)| (InstKey { addr, stamp }, id.clone()))
            .collect()
    }

    /// Host: the dependency `inst` is forgotten (a later one at its address
    /// stays).
    pub fn forget_dependency(&mut self, inst: InstKey) {
        self.host.remove(inst.addr, inst.stamp);
    }

    /// Host: the enemy `inst` was made by `maker` at `frame` (notes past 600
    /// frames go).
    pub fn note_maker(&mut self, inst: InstKey, maker: Maker, frame: u64) {
        self.makers
            .retain(|_, _, m| frame.saturating_sub(m.1) < 600);
        self.makers.insert(inst.addr, inst.stamp, (maker, frame));
    }

    /// Host: the non-enemy that made the enemy `inst`, if one did (taken).
    pub fn take_maker(&mut self, inst: InstKey) -> Option<Maker> {
        self.makers.remove(inst.addr, inst.stamp).map(|m| m.0)
    }

    /// Host: `inst` is a world spawn.
    pub fn note_world_spawn(&mut self, inst: InstKey) {
        self.world.insert(inst.addr, inst.stamp, ());
    }

    /// Host: the stamp of the world spawn noted at `addr`, if any.
    #[must_use]
    pub fn world_spawn_at(&self, addr: usize) -> Option<i64> {
        self.world.stamp(addr)
    }

    /// Host: whether `inst` is a world spawn.
    #[must_use]
    pub fn is_world_spawn(&self, inst: InstKey) -> bool {
        self.world.get(inst.addr, inst.stamp).is_some()
    }

    /// Host: the world spawn `inst` is gone (a later one at its address stays).
    pub fn world_spawn_gone(&mut self, inst: InstKey) {
        self.world.remove(inst.addr, inst.stamp);
    }

    /// Host: only the world spawns `keep` says yes to.
    pub fn keep_world_spawns(&mut self, mut keep: impl FnMut(InstKey) -> bool) {
        self.world
            .retain(|addr, stamp, ()| keep(InstKey { addr, stamp }));
    }

    /// Host: every world spawn now, to compare with after a world call.
    #[must_use]
    pub fn world_spawns(&self) -> HashSet<InstKey> {
        self.world
            .iter()
            .map(|(addr, stamp, ())| InstKey { addr, stamp })
            .collect()
    }

    /// Host: of `made` ((address, object) of what a world call made), the
    /// objects of those that are world spawns now and were not in `before`.
    #[must_use]
    pub fn fresh_world_spawns(&self, made: &[(usize, u32)], before: &HashSet<InstKey>) -> Vec<u32> {
        made.iter()
            .filter(|(addr, _)| {
                self.world
                    .stamp(*addr)
                    .is_some_and(|stamp| !before.contains(&InstKey { addr: *addr, stamp }))
            })
            .map(|m| m.1)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: usize = 0x6000;

    fn inst(stamp: i64) -> InstKey {
        InstKey { addr: AT, stamp }
    }

    /// A dependency gone silently is not the next instance at its address.
    #[test]
    fn a_dependency_gone_silently_is_not_the_next_instance_at_its_address() {
        let mut d = Deps::default();
        d.add_dependency(inst(10), Value::Real(10.0));
        assert!(d.is_dependency(inst(10)));
        assert!(!d.is_dependency(inst(20)), "the enemy born at its address");
        // Forgetting the older one leaves a newer one at the address.
        d.add_dependency(inst(20), Value::Real(20.0));
        d.forget_dependency(inst(10));
        assert!(d.is_dependency(inst(20)));
        assert_eq!(d.dependencies().len(), 1);
    }

    /// A maker's note belongs to its own enemy, not to a later one at its
    /// address.
    #[test]
    fn a_makers_note_is_its_own_enemys() {
        let mut d = Deps::default();
        let maker: Maker = (0x10, 7, Value::Real(5.0));
        d.note_maker(inst(10), maker, 100);
        assert_eq!(d.take_maker(inst(20)), None, "not the later enemy's");
        assert_eq!(d.take_maker(inst(10)).map(|m| m.1), Some(7));
        assert_eq!(d.take_maker(inst(10)), None, "taken once");
        // Notes older than 600 frames go at the next note.
        d.note_maker(inst(30), (0x10, 7, Value::Real(5.0)), 100);
        d.note_maker(
            InstKey { addr: 1, stamp: 1 },
            (0x11, 8, Value::Real(6.0)),
            700,
        );
        assert_eq!(d.take_maker(inst(30)), None);
    }

    /// A world spawn is its own instance, also among a world call's fresh ones.
    #[test]
    fn a_world_spawn_is_its_own_instance_not_its_address() {
        let mut d = Deps::default();
        d.note_world_spawn(inst(10));
        assert_eq!(d.world_spawn_at(AT), Some(10));
        assert!(d.is_world_spawn(inst(10)));
        assert!(!d.is_world_spawn(inst(20)), "a drone born at its address");
        d.world_spawn_gone(inst(20));
        assert!(d.is_world_spawn(inst(10)), "another's going leaves it");
        // A world call made a world spawn at the old one's address: fresh.
        let before = d.world_spawns();
        d.note_world_spawn(inst(30));
        assert_eq!(d.fresh_world_spawns(&[(AT, 412)], &before), vec![412]);
        // Made nothing new there: none.
        let before = d.world_spawns();
        assert!(d.fresh_world_spawns(&[(AT, 412)], &before).is_empty());
        d.keep_world_spawns(|i| i.stamp != 30);
        assert_eq!(d.world_spawn_at(AT), None);
    }
}
