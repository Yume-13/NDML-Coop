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

//! Shared enemy shots: the game side of [`crate::world::shots`], a child of
//! `glue` for the hooks' state.
//!
//! * Creates: the host notes each family shot; a joining game makes the
//!   family's creates of anyone but the mod scratch.
//! * Controller End Step (after the frame's collisions): the host reads new
//!   shots and finds ended ones; a joining game removes scratch, applies the
//!   host's ends and makes the host's shots due at its shown time.
//! * Each function that can end a shot ([`sh::END_SITES`]) is bracketed:
//!   before it, a joining game vetoes the world's ends of shared shots and
//!   every site of scratch shots, and the host keeps a shot `destroyOutside`
//!   would end while it is in the joining view; after it, an end is
//!   attributed to the site's class.
//!
//! Ids are checked with `instance_exists` before calls on them; no lock is
//! held across a game call.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use ndml_net::interp::Vec2;
use ndml_net::msg::{Message, NetId, PeerId, StateValue, WorldView};
use ndml_net::shots::{
    AimSubject, AimThings, FiredShot, ShotFire, ShotGone, ShotSteer, ThingRef, cause, steer,
};
use ndml_sdk::{Call, Instance, ModContext, Value};

use super::super::classify::is_instance;
use super::super::names::builtin_var as bv;
use super::super::shots::{self as sh, Action, EndClass, Kind, Rect};
use super::super::state::{self, Stats};
use super::super::windup::{self, Lead};
use super::{ROLE_CLIENT, ROLE_HOST, ROLE_OFF, WorldHooks, hook_or_warn, object_of, read};
use crate::damage::glue::PlayerSide;
use crate::hook_safety::CallDepth;

/// The wire index of `x` and `y` in [`state::BUILTINS`] (the depth and the
/// rest are written by the state after the create).
const BUILTIN_X: u8 = 9;
const BUILTIN_Y: u8 = 10;
/// The beams' kind ([`sh::KINDS`] index).
const BEAM_KIND: u8 = 2;
/// `beamSFX` and `loopSFX` ([`WorldHooks::shot_beam_sound`]).
static SOUND_VARS: OnceLock<(Option<ndml_sdk::Variable>, Option<ndml_sdk::Variable>)> =
    OnceLock::new();

/// Both roles' tables (inside the world's lock).
#[derive(Debug, Default)]
pub(super) struct ShotsState {
    pub(super) host: sh::HostShots,
    pub(super) client: sh::ClientShots,
    /// Object -> its kind ([`sh::KINDS`]), or none (cached).
    family: HashMap<u32, Option<u8>>,
    /// Object -> a beam-kind object the host owns whoever makes it, noted.
    host_beam: HashMap<u32, bool>,
    /// Object -> an area (`oEnemyAoE`), cached.
    area_of: HashMap<u32, bool>,
    /// Object -> its instances can be wind-ups ([`windup::eligible`]),
    /// cached.
    windup_of: HashMap<u32, bool>,
    /// Object -> an announcer ([`windup::ANNOUNCERS`], by ancestry), cached.
    announcer_of: HashMap<u32, bool>,
    /// Wind-ups come one at a time ([`windup::Overlaps`]): what each maker
    /// made last, and the objects found continuous by enemy type.
    overlaps: windup::Overlaps,
    /// This frame's makes of wind-up objects by candidate makers (maker,
    /// its object, the object), and the instances that made an enemy shot
    /// this frame: what comes with its maker's attacks
    /// ([`windup::Overlaps::note_attack`]), learned at the End Step.
    attack_notes: Vec<(usize, u32, u32)>,
    shot_makers: HashSet<usize>,
    /// Inside a site that runs: host, a world site of a shared shot (what
    /// it makes is shared); joining game, a player site (what it makes
    /// there is this game's own).
    world_site: CallDepth,
    player_site: CallDepth,
    /// Host: `StateNames` to send ahead of this frame's births.
    names_out: Vec<Message>,
    /// The host is there (a joining game vetoes world ends only then).
    linked: bool,
    /// The partners' avatars by key, and the frame they were found in.
    avatars: Option<(u64, Arc<HashSet<usize>>)>,
    /// What enemies and shared shots chase where it is a player's thing
    /// (`aim.rs`): host, what it said; joining game, what it was told.
    pub(super) aims_host: crate::world::aim::HostAims,
    pub(super) aims_client: crate::world::aim::ClientAims,
}

impl ShotsState {
    /// Forget the tables and the aims; the caches stay.
    pub(super) fn clear(&mut self) {
        self.host.clear();
        self.client.clear();
        self.names_out.clear();
        self.avatars = None;
        self.overlaps.clear();
        self.attack_notes.clear();
        self.shot_makers.clear();
        self.aims_host.clear();
        self.aims_client.clear();
    }
}

/// What a site's after-hook needs.
#[derive(Debug)]
pub(super) struct SiteNote {
    key: usize,
    id: Value,
    object: u32,
    cause: u8,
    /// The site counter it raised (1: world, host; 2: player, joining).
    depth: u8,
}

/// Where the shared shots' extra state lives on the hooks.
#[derive(Debug, Default)]
pub(super) struct ShotHooks {
    /// Client: the mod is making a shot now (its create is let through).
    pub(super) making: std::sync::atomic::AtomicBool,
    /// The instances whose Destroy event runs now, innermost last (both
    /// roles): a shared shot among them is ending (`windup::Maker::ending`).
    pub(super) ending: std::sync::Mutex<Vec<usize>>,
    /// The mirror's player-side rule (black holes).
    pub(super) side: OnceLock<PlayerSide>,
    /// The mirror's lookups for a player's thing (what enemies chase).
    pub(super) things: OnceLock<ThingLinks>,
}

/// A player's thing by the mirror's key: this game's own mirrored instance
/// to its [`ThingRef`] (owner side), and a partner's [`ThingRef`] to the
/// proxy drawn for it here (viewer side). Read-only lookups.
pub struct ThingLinks {
    /// This game's own mirrored instance to its [`ThingRef`].
    pub key_of: Box<ThingKeyFn>,
    /// A partner's [`ThingRef`] to the proxy drawn for it here.
    pub proxy: Box<dyn Fn(ThingRef) -> Option<Value> + Send + Sync>,
    /// The proxies drawn here for the partner's instances of these objects
    /// (the owner's object indices).
    pub proxies_of: Box<ProxiesOfFn>,
}

/// [`ThingLinks::proxies_of`].
pub type ProxiesOfFn = dyn Fn(&[u16]) -> Vec<crate::mirror::DrawnProxy> + Send + Sync;

/// [`ThingLinks::key_of`].
pub type ThingKeyFn = dyn Fn(&Instance<'_>) -> Option<ThingRef> + Send + Sync;

impl std::fmt::Debug for ThingLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThingLinks")
    }
}

impl WorldHooks {
    /// The transfer's reflection builtins are there.
    pub(super) fn shots_on(&self) -> bool {
        self.h.reflect.is_some()
    }

    /// The mirror's player-side rule, set once at start (`lib.rs`).
    pub fn set_shot_side(&self, f: PlayerSide) {
        let _ = self.shot.side.set(f);
    }

    /// The mirror's lookups for a player's thing, set once at start.
    pub fn set_thing_links(&self, l: ThingLinks) {
        let _ = self.shot.things.set(l);
    }

    /// The kind of `obj` ([`sh::KINDS`]): a child of `oEnemyProjectile`,
    /// `oEnemyBlast` or `oEnemyBeam`, or none (cached).
    fn shot_kind(&self, call: &Call<'_>, obj: u32) -> Option<u8> {
        let roots = {
            let st = self.lock();
            if let Some(k) = st.shots.family.get(&obj) {
                return *k;
            }
            st.objects.as_ref().map(|o| o.shots.clone())?
        };
        let charges = self
            .lock()
            .objects
            .as_ref()
            .map_or_default(|o| o.charges.clone());
        let kind = roots
            .iter()
            .position(|&r| self.ancestor(call, obj, Some(r)))
            .and_then(|i| u8::try_from(i).ok())
            .or_else(|| {
                // A charge-up: counted with the beams it warns of.
                charges
                    .iter()
                    .any(|&r| self.ancestor(call, obj, Some(r)))
                    .then_some(BEAM_KIND)
            });
        self.lock().shots.family.insert(obj, kind);
        kind
    }

    /// Whether `obj` (of kind `kind`) is a beam, chain lightning, charge-up
    /// or area the host owns whoever makes it: every beam-kind object (an
    /// area, `oEnemyAoE`, included). Noted in `host_beam`.
    fn host_beam(&self, obj: u32, kind: u8) -> bool {
        if kind != BEAM_KIND {
            return false;
        }
        self.lock().shots.host_beam.insert(obj, true);
        true
    }

    /// Sounds (`crate::sound`, read-only): whether instances of `obj` are
    /// the host's world on a joining game: an `oSolid` child (enemy, part,
    /// segment, asteroid, mine, missile: each a replicated copy there), or
    /// an enemy shot, beam, charge-up or area while shared shots are on.
    /// `None` while this thread holds the world lock (the caller keeps the
    /// answers it had).
    #[must_use]
    pub fn sound_world_object(&self, call: &Call<'_>, obj: u32) -> Option<bool> {
        if crate::game::held_at("world").is_some() {
            return None;
        }
        Some(match self.class_of(call, obj) {
            Some(super::Class::Enemy { .. }) => true,
            Some(_) => match self.shot_kind(call, obj) {
                Some(BEAM_KIND) => self.host_beam(obj, BEAM_KIND),
                Some(_) => self.shots_on(),
                None => false,
            },
            None => false,
        })
    }

    /// Whether instances of `obj` can be wind-ups ([`windup::eligible`]).
    /// Cached.
    pub(super) fn windup_object(&self, call: &Call<'_>, obj: u32) -> bool {
        if let Some(&b) = self.lock().shots.windup_of.get(&obj) {
            return b;
        }
        let (roots, effect, pooled) = {
            let st = self.lock();
            let Some(o) = st.objects.as_ref() else {
                return false;
            };
            (o.local_roots.clone(), o.effect, o.pooled)
        };
        let facts = windup::ObjectFacts {
            other: matches!(self.class_of(call, obj), Some(super::Class::Other)),
            player_family: self.player_family(call, obj),
            local_root: roots
                .iter()
                .any(|&r| Some(r) != effect && self.ancestor(call, obj, Some(r))),
            pooled: self.ancestor(call, obj, pooled),
            dependency: self.is_dep_kind(obj),
        };
        let b = windup::eligible(facts);
        self.lock().shots.windup_of.insert(obj, b);
        b
    }

    /// Whether `obj` is an announcer ([`windup::ANNOUNCERS`] or a child of
    /// one). Cached.
    fn announcer_object(&self, call: &Call<'_>, obj: u32) -> bool {
        let roots = {
            let st = self.lock();
            if let Some(&b) = st.shots.announcer_of.get(&obj) {
                return b;
            }
            st.objects.as_ref().map_or_default(|o| o.announcers.clone())
        };
        let b = roots.iter().any(|&a| self.ancestor(call, obj, Some(a)));
        self.lock().shots.announcer_of.insert(obj, b);
        b
    }

    /// Whether `obj` is an area (`oEnemyAoE`). Cached.
    fn area_object(&self, call: &Call<'_>, obj: u32) -> bool {
        let area = {
            let st = self.lock();
            if let Some(&b) = st.shots.area_of.get(&obj) {
                return b;
            }
            st.objects.as_ref().and_then(|o| o.area)
        };
        let b = area.is_some_and(|a| self.ancestor(call, obj, Some(a)));
        self.lock().shots.area_of.insert(obj, b);
        b
    }

    /// Before a create of an enemy shot: the note to record after it, or
    /// `None` (not a shared shot).
    pub(super) fn shot_create(
        &self,
        call: &Call<'_>,
        role: u8,
        obj: u32,
    ) -> Option<super::PartNote> {
        if !self.shots_on() || role == ROLE_OFF {
            return None;
        }
        let kind = self.shot_kind(call, obj)?;
        // Its maker fires this frame (what comes with its attacks).
        if let Some(me) = call.instance() {
            self.lock().shots.shot_makers.insert(me.key());
        }
        let host_beam = self.host_beam(obj, kind);
        // An enemy's blast in its life: the host's, as the wind-ups that
        // announce it are (`windup.rs`).
        let host_blast =
            kind == windup::BLAST_KIND && windup::blast_shared(kind, self.windup_maker(call, role));
        if kind != 0 && !host_beam && !host_blast && !self.attack_shared(call, role) {
            // A blast in an enemy's death: each game's own (its copy
            // makes it too).
            return None;
        }
        // The mod's own make: once (what the shot's own Create makes is
        // scratch like any other).
        let scratch = role == ROLE_CLIENT && !self.shot.making.swap(false, Ordering::Relaxed);
        Some(super::PartNote::SharedShot { scratch })
    }

    /// Whether a blast or beam made now is shared: what a shared shot makes,
    /// and on the host what a world site of a shared shot makes. On a
    /// joining screen: the mod's own make, and what a made shot makes
    /// (scratch: the host's comes), except inside a site of its own player's.
    fn attack_shared(&self, call: &Call<'_>, role: u8) -> bool {
        let maker = call.instance().map(|i| i.key());
        let making = self.shot.making.load(Ordering::Relaxed);
        attack_shared_by(role, &self.lock().shots, making, maker)
    }

    /// The wind-up rule's facts about a create's maker (`self`)
    /// ([`windup::Maker`]).
    pub(super) fn windup_maker(&self, call: &Call<'_>, role: u8) -> windup::Maker {
        let Some(me) = call.instance() else {
            return windup::Maker::default();
        };
        let key = me.key();
        let hull_out = self
            .h
            .hull
            .and_then(|v| me.get_f64(v))
            .is_some_and(|h| h <= 0.0);
        let obj = object_of(&me);
        let in_destroy = self
            .shot
            .ending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key);
        let (enemy, set_up, dying, shared, candidate, own_site, partner_kill) = {
            let st = self.lock();
            if role == ROLE_HOST {
                (
                    st.host.net_id(key).is_some(),
                    false,
                    false,
                    st.shots.host.shared(key),
                    false,
                    false,
                    // The joining player's report took its hull out: that
                    // player's kill.
                    st.host.damager_at(key).is_some(),
                )
            } else {
                (
                    st.client.net_id(key).is_some(),
                    st.client.is_fresh(key) || st.building == Some(key),
                    st.copy_deaths.inside(),
                    st.shots.client.shared(key).is_some(),
                    st.shots.client.windup_keys.contains(&key),
                    st.shots.player_site.inside(),
                    false,
                )
            }
        };
        // The damage layer's own lock: asked with the world's free.
        let dmg_dying = enemy && self.dmg.is_dying(key);
        // Its Destroy event running is an end too ([`windup::Maker::dying`]):
        // a missile's or mine's timer ends it with its hull up, and the copy
        // runs that event at the host's word as well.
        let dying = dying || hull_out || dmg_dying || (enemy && in_destroy);
        // Joining game: its own player's predicted kill.
        let predicted = role == ROLE_CLIENT && dmg_dying;
        // A joining game's copy dying the host's death runs its Destroy
        // event alone (`die_like_host`): what it makes there is that event's.
        let end_unseen = dying
            && windup::end_unseen(
                in_destroy || (role == ROLE_CLIENT && self.lock().copy_deaths.inside()),
                partner_kill || predicted,
            );
        // A shared wind-up, not a shared shot or charge-up (what those make
        // stays as it was: each game's own from its own instance).
        let shot = obj.and_then(|o| self.shot_kind(call, o)).is_some();
        let windup =
            candidate || (shared && !shot && obj.is_some_and(|o| self.windup_object(call, o)));
        // A shared shot's ending ([`windup::ending`]), and a shared non-shot
        // that follows nothing and is no announcer (that ending's lineage).
        let ending = windup::ending(shared && shot, in_destroy, own_site);
        let lineage = shared && windup && !candidate;
        let kin = windup::kin(
            lineage,
            lineage && self.maker_follows(call, role, &me),
            lineage && obj.is_some_and(|o| self.announcer_object(call, o)),
        );
        windup::Maker {
            enemy,
            set_up,
            dying,
            windup,
            ending,
            kin,
            end_unseen,
        }
    }

    /// Before a create of a non-shot object: a wind-up candidate
    /// ([`windup::candidate`]): the host notes it (shared when it follows
    /// at the frame's end), a joining game's copy's own is noted as scratch
    /// (removed at the frame's end when it follows). `None`: not one.
    pub(super) fn windup_create(
        &self,
        call: &Call<'_>,
        role: u8,
        obj: u32,
    ) -> Option<super::PartNote> {
        if !self.shots_on() || role == ROLE_OFF {
            return None;
        }
        // The mod's own make of a host's wind-up: once.
        if role == ROLE_CLIENT && self.shot.making.swap(false, Ordering::Relaxed) {
            return None;
        }
        if !self.windup_object(call, obj) || self.is_dep_kind(obj) {
            return None;
        }
        let me = call.instance()?;
        let (mk, maker_obj) = (me.key(), object_of(&me)?);
        let m = self.windup_maker(call, role);
        if !windup::candidate(m) {
            return None;
        }
        // The host's wherever it is: an ending's lineage, or an announcer.
        let free = windup::host_wherever(m, self.announcer_object(call, obj));
        {
            let mut st = self.lock();
            if !free {
                st.shots.attack_notes.push((mk, maker_obj, obj));
            }
            if !free && st.shots.overlaps.own(maker_obj, obj) {
                return None;
            }
        }
        Some(super::PartNote::Windup {
            scratch: role == ROLE_CLIENT,
            free,
            announced: free && !windup::free(m),
        })
    }

    /// A wind-up candidate made: noted in [`windup::Overlaps`], which tells
    /// a continuous effect from a wind-up.
    fn windup_overlap(&self, call: &Call<'_>, obj: u32) {
        let Some(me) = call.instance() else { return };
        let (mk, Some(maker_obj)) = (me.key(), object_of(&me)) else {
            return;
        };
        let (now, was) = {
            let mut st = self.lock();
            let frame = st.frame;
            let was = st.shots.overlaps.continuous(maker_obj, obj);
            let now = st.shots.overlaps.note(mk, maker_obj, obj, frame);
            (now, was)
        };
        if now && !was {
            log::info!(
                "co-op wind-ups: {} made by {} comes continuously (made again within half a second): each game's own once its makes show it does not come with its attacks",
                self.object_name(call, obj),
                self.object_name(call, maker_obj)
            );
        }
    }

    /// At the End Step: this frame's makes of wind-up objects, each with
    /// whether its maker made an enemy shot this frame
    /// ([`windup::Overlaps::note_attack`]). Each game learns from its own
    /// creates.
    fn windup_attack_learn(&self, call: &Call<'_>) {
        let learned: Vec<(u32, u32, bool, (u32, u32))> = {
            let mut guard = self.lock();
            let st = &mut guard.shots;
            let notes = std::mem::take(&mut st.attack_notes);
            let makers = std::mem::take(&mut st.shot_makers);
            notes
                .into_iter()
                .filter_map(|(mk, maker_obj, obj)| {
                    let was = st.overlaps.attack_bound(maker_obj, obj);
                    let now = st
                        .overlaps
                        .note_attack(maker_obj, obj, makers.contains(&mk));
                    (now != was).then(|| {
                        (
                            maker_obj,
                            obj,
                            now,
                            st.overlaps.attack_counts(maker_obj, obj),
                        )
                    })
                })
                .collect()
        };
        for (maker_obj, obj, now, (with, all)) in learned {
            let (o, m) = (
                self.object_name(call, obj),
                self.object_name(call, maker_obj),
            );
            if now {
                log::info!(
                    "co-op wind-ups: {o} made by {m} comes with its attacks ({with} of {all} made in the frames it fires in): the host's, also when it repeats"
                );
            } else {
                log::info!(
                    "co-op wind-ups: {o} made by {m} no longer comes with its attacks ({with} of {all} made in the frames it fires in)"
                );
            }
        }
    }

    /// After that create: the host's birth (read a frame later, its maker's
    /// `with` block and first step having shaped it, at its birth's time);
    /// a joining game's candidate.
    pub(super) fn windup_created(
        &self,
        call: &Call<'_>,
        scratch: bool,
        free: bool,
        #[allow(unused_variables)] announced: bool,
    ) {
        let Some(id) = call.result().filter(is_instance) else {
            return;
        };
        let mut found = None;
        let _ = call.with(&id, |inst, _| found = Some((inst.key(), object_of(&inst))));
        let Some((key, Some(obj))) = found else {
            return;
        };
        let maker = call.instance().map(|i| i.key());
        let role = self.role();
        self.windup_overlap(call, obj);
        let mut st = self.lock();
        if role == ROLE_HOST {
            let frame = st.frame;
            let target = maker.and_then(|k| {
                st.host
                    .assignment(k)
                    .or_else(|| st.shots.host.target_of(k).flatten())
            });
            let born_ms = st.repl.now_ms.max(1);
            st.shots.host.born.push(sh::Born {
                key,
                value: id,
                object: obj,
                frame,
                target,
                wait: 1,
                born_ms,
                windup: true,
                sid: None,
            });
            if free {
                st.shots.host.free.insert(key);
            }
        } else if scratch {
            st.shots.client.windups.push((key, id));
            st.shots.client.windup_keys.insert(key);
            if free {
                st.shots.client.windups_free.insert(key);
            }
        }
    }

    /// Whether the instance `id` is drawn on an enemy: its `leader` or
    /// `shooter` names a replicated enemy (a copy) or a shared attack or
    /// wind-up ([`windup::follows`]).
    fn windup_follows(&self, call: &Call<'_>, role: u8, id: &Value) -> bool {
        let mut vals = Vec::new();
        let _ = call.with(id, |inst, _| {
            for v in [self.h.leader, self.h.shooter].into_iter().flatten() {
                vals.push(inst.get_value(v));
            }
        });
        self.leads_follow(call, role, vals)
    }

    /// Whether a create's maker (`self`) is drawn on an enemy or a shared
    /// attack ([`Self::windup_follows`] for an instance in hand).
    fn maker_follows(&self, call: &Call<'_>, role: u8, me: &ndml_sdk::Instance<'_>) -> bool {
        let vals = [self.h.leader, self.h.shooter]
            .into_iter()
            .flatten()
            .map(|v| me.get_value(v))
            .collect();
        self.leads_follow(call, role, vals)
    }

    /// [`windup::follows`] for the values of `leader` and `shooter`.
    fn leads_follow(&self, call: &Call<'_>, role: u8, vals: Vec<Option<Value>>) -> bool {
        let leads: Vec<Lead> = vals
            .into_iter()
            .map(|v| {
                let Some(v) = v.filter(is_instance) else {
                    return Lead::Nothing;
                };
                let mut key = None;
                let _ = call.with(&v, |i, _| key = Some(i.key()));
                let Some(k) = key else {
                    return Lead::Nothing;
                };
                let st = self.lock();
                let (enemy, shared) = if role == ROLE_HOST {
                    (st.host.net_id(k).is_some(), st.shots.host.shared(k))
                } else {
                    let c = &st.shots.client;
                    (
                        st.client.net_id(k).is_some(),
                        c.shared(k).is_some()
                            || c.windup_keys.contains(&k)
                            || c.scratch_keys.contains(&k),
                    )
                };
                if enemy {
                    Lead::Enemy
                } else if shared {
                    Lead::Shared
                } else {
                    Lead::Other
                }
            })
            .collect();
        windup::follows(&leads)
    }

    /// Host, at the end of a wind-up candidate's birth frame: kept only
    /// when [`windup::kept`] says so and it is no dependency (one an enemy's
    /// variable names is the generic transfer's).
    fn windups_host_check(&self, call: &Call<'_>) {
        let check: Vec<(usize, Value, bool)> = {
            let mut st = self.lock();
            let frame = st.frame;
            let free = std::mem::take(&mut st.shots.host.free);
            st.shots
                .host
                .born
                .iter()
                .filter(|b| b.windup && b.frame == frame)
                .map(|b| (b.key, b.value.clone(), free.contains(&b.key)))
                .collect()
        };
        if check.is_empty() {
            return;
        }
        let drop: HashSet<usize> = check
            .into_iter()
            .filter(|(key, id, free)| {
                (!free && self.lock().host.net_id(*key).is_some())
                    || (self.exists(call, id) && !self.windup_kept(call, ROLE_HOST, id, *free))
            })
            .map(|(k, _, _)| k)
            .collect();
        if drop.is_empty() {
            return;
        }
        let mut st = self.lock();
        st.shots
            .host
            .born
            .retain(|b| !(b.windup && drop.contains(&b.key)));
    }

    /// Whether a wind-up candidate stays one at the end of its birth frame
    /// ([`windup::kept`]).
    fn windup_kept(&self, call: &Call<'_>, role: u8, id: &Value, free: bool) -> bool {
        if self.mirror_player_side(call, id) {
            return windup::kept(free, false, true);
        }
        windup::kept(free, free || self.windup_follows(call, role, id), false)
    }

    /// Joining game, at the frame's end: the copies' own wind-ups that
    /// [`windup::kept`] keeps are scratch (the host's come), removed silently
    /// before anything draws them; the rest are left alone. All are checked
    /// before any goes (a ring's `leader` can be its warning).
    fn windups_scratch_clear(&self, call: &Call<'_>) {
        let (windups, free) = {
            let mut st = self.lock();
            (
                std::mem::take(&mut st.shots.client.windups),
                std::mem::take(&mut st.shots.client.windups_free),
            )
        };
        if windups.is_empty() {
            self.lock().shots.client.windup_keys.clear();
            return;
        }
        let scratch: Vec<Value> = windups
            .into_iter()
            .filter(|(key, id)| {
                self.exists(call, id) && self.windup_kept(call, ROLE_CLIENT, id, free.contains(key))
            })
            .map(|(_, id)| id)
            .collect();
        for id in scratch {
            self.destroy_silently(call, &id);
        }
        let mut st = self.lock();
        st.shots.client.windup_keys.clear();
    }

    /// Joining game, after the frame's makes: each made birth's references
    /// to another shared birth, once that one is made here.
    fn shots_client_links(&self, call: &Call<'_>) {
        let Some(refl) = self.h.reflect else { return };
        let due = {
            let mut st = self.lock();
            let frame = st.frame;
            st.shots.client.take_links(frame)
        };
        for (link, target) in due {
            if !self.exists(call, &link.holder) {
                continue;
            }
            let named = self.gen_named_vars(link.object, &[(link.var, StateValue::Undefined)]);
            let Some((name, _)) = named.first() else {
                continue;
            };
            let _ = state::set_var(call, &refl, &link.holder, name, &target);
        }
    }

    /// After that create: the host notes the shot (read at the End Step); a
    /// joining game notes scratch.
    pub(super) fn shot_created(&self, call: &Call<'_>, scratch: bool) {
        let Some(id) = call.result().filter(is_instance) else {
            return;
        };
        let mut found = None;
        let _ = call.with(&id, |inst, _| found = Some((inst.key(), object_of(&inst))));
        let Some((key, Some(obj))) = found else {
            return;
        };
        let role = self.role();
        // The maker (`self` of the create): an enemy's assignment, or a
        // shared shot's own player (a split shot's children).
        let maker = call.instance().map(|i| i.key());
        let mut st = self.lock();
        if role == ROLE_HOST {
            let frame = st.frame;
            let target = maker.and_then(|k| {
                st.host
                    .assignment(k)
                    .or_else(|| st.shots.host.target_of(k).flatten())
            });
            let wait = u8::from(st.shots.host_beam.get(&obj).copied().unwrap_or(false));
            let born_ms = if wait > 0 { st.repl.now_ms.max(1) } else { 0 };
            st.shots.host.born.push(sh::Born {
                key,
                value: id,
                object: obj,
                frame,
                target,
                wait,
                born_ms,
                windup: false,
                sid: None,
            });
        } else if role == ROLE_CLIENT && scratch {
            st.shots.client.scratch.push((key, id));
            st.shots.client.scratch_keys.insert(key);
        }
    }

    /// Before a site: the site's action on the shot it touches (`self` or
    /// `other`).
    fn shot_site_before(
        &self,
        call: &mut Call<'_>,
        name: &'static str,
        class: EndClass,
    ) -> Option<SiteNote> {
        let role = self.role();
        // A replicated enemy copy does not end itself by this game's view:
        // the host's ends it by the host's, and its despawn comes here.
        if name == sh::DESTROY_OUTSIDE && self.skip_view_death(call) {
            let _ = call.set_return(Value::Bool(false));
            return None;
        }
        if role == ROLE_OFF || !self.shots_on() {
            return None;
        }
        let me = call.instance();
        let other = call.other();
        let found = self.shot_at(role, me.as_ref(), other.as_ref());
        let site = found.map(|(key, id, object, kind)| {
            let class = match class {
                EndClass::ByRule => {
                    // The site's other party (not the shot) decides.
                    let party = [me.as_ref(), other.as_ref()]
                        .into_iter()
                        .flatten()
                        .find(|i| i.key() != key);
                    let player = match (party, self.shot.side.get()) {
                        (Some(p), Some(side)) => (side.0)(call, p),
                        _ => false,
                    };
                    if player {
                        EndClass::Player
                    } else {
                        EndClass::World
                    }
                }
                c => c,
            };
            (key, id, object, kind, class)
        });
        let outside = name == sh::DESTROY_OUTSIDE;
        if let Some((key, _, _, kind, class)) = &site {
            let veto = if role == ROLE_CLIENT {
                let own_party = *class == EndClass::World
                    && self.own_attack_party(call, *key, me.as_ref(), other.as_ref());
                let linked = self.lock().shots.linked;
                sh::client_action(*class, *kind, linked, own_party) == Action::Veto
            } else {
                false
            };
            if veto {
                call.skip_original();
                if outside {
                    let _ = call.set_return(Value::Bool(false));
                }
                return None;
            }
            if role == ROLE_HOST && outside && self.shot_keep_for_view(call, me.as_ref()) {
                call.skip_original();
                let _ = call.set_return(Value::Bool(false));
                return None;
            }
        }
        let (key, id, object, kind, class) = site?;
        let depth = match (role, class, kind) {
            (ROLE_HOST, EndClass::World, _) => 1,
            (ROLE_CLIENT, EndClass::Player, Kind::Shared) => 2,
            _ => 0,
        };
        {
            let st = self.lock();
            match depth {
                1 => {
                    st.shots
                        .world_site
                        .enter("the host's world-site depth (shots)");
                }
                2 => {
                    st.shots
                        .player_site
                        .enter("the joining game's player-site depth (shots)");
                }
                _ => {}
            }
        }
        Some(SiteNote {
            key,
            id,
            object,
            cause: sh::cause_of(class),
            depth,
        })
    }

    /// Joining game, at a world site of a shared shot: whether its other
    /// party is an enemy attack that is not scratch. Two attacks meet on
    /// both screens alike.
    fn own_attack_party(
        &self,
        call: &Call<'_>,
        shot: usize,
        me: Option<&Instance<'_>>,
        other: Option<&Instance<'_>>,
    ) -> bool {
        let Some(party) = [me, other].into_iter().flatten().find(|i| i.key() != shot) else {
            return false;
        };
        let Some(obj) = object_of(party) else {
            return false;
        };
        let key = party.key();
        {
            let st = self.lock();
            if st.shots.client.scratch_keys.contains(&key) {
                return false;
            }
        }
        self.shot_kind(call, obj).is_some()
    }

    /// A joining game removes a shot, scratch or the host's ended one:
    /// silently, except a beam-kind object the host owns, whose Destroy
    /// event runs (it stops the beam's sound loop; an area shows its end).
    /// A scratch area goes silently (its Destroy can make more of its kind).
    fn shot_remove(&self, call: &Call<'_>, id: &Value, scratch: bool) {
        let mut obj = None;
        let _ = call.with(id, |inst, _| obj = object_of(&inst));
        let beam = obj.is_some_and(|o| {
            self.lock()
                .shots
                .host_beam
                .get(&o)
                .copied()
                .unwrap_or(false)
                && !(scratch && self.area_object(call, o))
        });
        match self.h.destroy {
            Some(b) if beam => {
                let _ = call.call_builtin(b, &[id.clone(), Value::Bool(true)]);
            }
            _ => self.destroy_silently(call, id),
        }
    }

    /// Client: a host beam just made here whose loop plays on the host
    /// (`beamSFX` and `loopSFX` set) runs its user event 0, so the beam
    /// sounds here and `loopSFX` is this game's own loop.
    fn shot_beam_sound(&self, call: &Call<'_>, id: &Value) {
        let (Some(eu), Some(vars)) = (self.h.event_user, SOUND_VARS.get()) else {
            return;
        };
        let (Some(beam_sfx), Some(loop_sfx)) = *vars else {
            return;
        };
        let _ = call.with(id, |inst, _| {
            let set = |v| {
                inst.get_value(v)
                    .is_some_and(|x| !matches!(x, Value::Undefined))
            };
            if set(beam_sfx) && set(loop_sfx) {
                let _ = inst.call_builtin(eu, &[0.0.into()]);
            }
        });
    }

    /// Before a collision with an enemy beam on a joining game: a scratch
    /// beam does nothing here.
    fn scratch_beam_veto(&self, call: &mut Call<'_>) {
        if self.role() != ROLE_CLIENT || !self.shots_on() {
            return;
        }
        let keys = [call.instance(), call.other()].map(|i| i.map(|i| i.key()));
        let scratch = {
            let st = self.lock();
            keys.iter()
                .flatten()
                .any(|k| st.shots.client.scratch_keys.contains(k))
        };
        if scratch {
            call.skip_original();
        }
    }

    /// Whether a shot (captured into `stats`) holds a live reference to
    /// another enemy attack that has no twin in the other game: such a shot
    /// stays each game's own. Its own id does not count.
    fn shot_follows_local(&self, call: &Call<'_>, key: usize, stats: &Stats) -> bool {
        stats.not_replicated.iter().any(|(k, obj, _)| {
            *k != key
                && matches!(
                    self.class_of(call, u32::from(*obj)),
                    Some(super::Class::EnemyShot)
                )
        })
    }

    /// The shared or scratch shot among a site's `self` and `other`.
    fn shot_at(
        &self,
        role: u8,
        me: Option<&ndml_sdk::Instance<'_>>,
        other: Option<&ndml_sdk::Instance<'_>>,
    ) -> Option<(usize, Value, u32, Kind)> {
        let st = self.lock();
        [me, other].into_iter().flatten().find_map(|i| {
            let key = i.key();
            if role == ROLE_HOST {
                if let Some((_, s)) = st.shots.host.live.at(key) {
                    return Some((key, s.value.clone(), s.object, Kind::Shared));
                }
                st.shots
                    .host
                    .born
                    .iter()
                    .find(|b| b.key == key)
                    .map(|b| (key, b.value.clone(), b.object, Kind::Shared))
            } else if let Some(m) = st.shots.client.shared(key) {
                Some((key, m.value.clone(), m.object, Kind::Shared))
            } else {
                st.shots
                    .client
                    .scratch
                    .iter()
                    .find(|s| s.0 == key)
                    .map(|s| (key, s.1.clone(), 0, Kind::Scratch))
            }
        })
    }

    /// Host, before `destroyOutside` on a shared shot: keep it while it is
    /// inside the joining view (the function's margin plus one step).
    fn shot_keep_for_view(&self, call: &Call<'_>, me: Option<&ndml_sdk::Instance<'_>>) -> bool {
        let Some(me) = me else { return false };
        let (Some(x), Some(y)) = (read(me, bv::X), read(me, bv::Y)) else {
            return false;
        };
        let step = read(me, bv::SPEED).map_or(0.0, f64::from);
        let margin = call
            .arg_value(0)
            .and_then(|v| v.as_f64())
            .unwrap_or(sh::OUTSIDE_MARGIN);
        let view = self.lock().shots.host.view_at(Instant::now());
        sh::keep_for_view(view, f64::from(x), f64::from(y), margin, step)
    }

    /// After a site: the shot it touched gone (or changed into another
    /// object) is an end of the site's class.
    fn shot_site_after(&self, call: &Call<'_>, note: Option<SiteNote>) {
        let Some(n) = note else { return };
        {
            let st = self.lock();
            match n.depth {
                1 => {
                    st.shots.world_site.leave();
                }
                2 => {
                    st.shots.player_site.leave();
                }
                _ => {}
            }
        }
        let mut obj = None;
        let gone = !self.exists(call, &n.id);
        if !gone {
            let _ = call.with(&n.id, |inst, _| obj = object_of(&inst));
        }
        let changed = !gone && n.object != 0 && obj.is_some_and(|o| o != n.object);
        if !(gone || changed) {
            return;
        }
        let c = if changed { cause::CHANGED } else { n.cause };
        self.shot_ended(n.key, None, Some(c));
    }

    /// After a player's sweeping site ([`EndClass::PlayerSweep`]): every
    /// shared shot gone now is that player's end.
    fn shot_sweep_after(&self, call: &Call<'_>) {
        let role = self.role();
        let live: Vec<(usize, Option<u32>, Value)> = {
            let st = self.lock();
            if role == ROLE_HOST {
                st.shots
                    .host
                    .live
                    .iter()
                    .map(|(k, sid, s)| (k, Some(sid), s.value.clone()))
                    .collect()
            } else {
                st.shots
                    .client
                    .made
                    .values()
                    .filter(|m| m.gone_at.is_none())
                    .map(|m| (m.key, Some(m.id), m.value.clone()))
                    .collect()
            }
        };
        for (key, sid, id) in live {
            if !self.exists(call, &id) {
                self.shot_ended(key, sid, Some(cause::PLAYER));
            }
        }
    }

    /// The shot at `key` ended here with `cause` (`None`: no known site).
    /// `sid` names the shot when the caller holds its id.
    fn shot_ended(&self, key: usize, sid: Option<u32>, c: Option<u8>) {
        let role = self.role();
        let mut st = self.lock();
        if role == ROLE_HOST {
            let now = st.repl.now_ms;
            let c = c.unwrap_or(cause::UNKNOWN);
            let ended = st.shots.host.end(key, sid, now, c);
            if let Some(id) = ended {
                st.shots.aims_host.forget(AimSubject::Shot(id));
            }
            if ended.is_none() {
                // Never read: it ended in its birth frame.
                st.shots.host.born.retain(|b| b.key != key);
            }
        } else {
            let shown = st.repl.shown_ms.unwrap_or(0);
            let host_now = st.repl.host_now_ms.unwrap_or(shown);
            let id = sid.or_else(|| st.shots.client.by_key.stamp(key));
            if let Some(id) = id {
                st.shots.client.gone_here(id, shown, host_now, c);
            }
        }
    }

    /// Run step, before the role's frame: take the shots' messages out of
    /// the inbox.
    pub(super) fn shots_inbox(&self, call: &Call<'_>, inbox: &mut Vec<Message>, role: u8) {
        if !self.shots_on() {
            return;
        }
        let view_hash = sh::view_names_hash();
        let mut remove = Vec::new();
        let mut resynced = None;
        {
            let mut st = self.lock();
            inbox.retain(|m| match m {
                Message::ShotFire(f) if role == ROLE_CLIENT => {
                    for s in &f.shots {
                        st.shots.client.fire(s.clone());
                    }
                    false
                }
                Message::ShotGone(g) if role == ROLE_CLIENT => {
                    for e in &g.ends {
                        st.shots.client.host_end(*e);
                    }
                    false
                }
                Message::ShotGone(g) if role == ROLE_HOST => {
                    for e in &g.ends {
                        if let Some(v) = st.shots.host.report(*e) {
                            remove.push(v);
                        }
                    }
                    false
                }
                Message::WorldInputs(v) if v.names == view_hash => {
                    if role == ROLE_HOST
                        && let &[x, y, w, h] = v.values.as_slice()
                    {
                        st.shots.host.view = Some((Rect { x, y, w, h }, Instant::now()));
                    }
                    false
                }
                Message::ShotSteer(c) if role == ROLE_CLIENT => {
                    for ch in &c.changes {
                        st.shots.client.steer_change(*ch);
                    }
                    false
                }
                Message::AimThings(a) if role == ROLE_CLIENT => {
                    for c in &a.changes {
                        st.shots.aims_client.change(*c);
                    }
                    false
                }
                Message::ShotFire(_)
                | Message::ShotGone(_)
                | Message::ShotState(_)
                | Message::ShotSteer(_)
                | Message::AimThings(_) => false,
                // In the inbox's order: what came before it is gone with
                // the copies, what follows is the host's new state. Kept
                // for the world.
                Message::WorldResync { .. } if role == ROLE_CLIENT => {
                    let stale = st.shots.client.resync();
                    resynced = Some(stale.len());
                    remove.extend(stale);
                    true
                }
                _ => true,
            });
        }
        if let Some(n) = resynced {
            log::info!("co-op shots: resync; {n} shot copies made before it removed");
        }
        // A frozen copy too (activated first, then removed).
        for v in remove {
            self.destroy_silently(call, &v);
        }
    }

    /// Host, the partner back (a resync): every live shared shot goes again
    /// at the next running read ([`sh::HostShots::resync`]); the name tables
    /// start again with the generic transfer's.
    pub(super) fn shots_resync(&self) {
        if !self.shots_on() {
            return;
        }
        let n = {
            let mut st = self.lock();
            let frame = st.frame;
            st.shots.names_out.clear();
            st.shots.host.resync(frame)
        };
        log::info!("co-op shots: resync; {n} live shared shots sent again when play goes on");
    }

    /// Run step, after the role's frame: what to send, and the link.
    pub(super) fn shots_run_step(
        &self,
        role: u8,
        view: Option<crate::render::View>,
        linked: bool,
    ) -> Vec<Message> {
        if !self.shots_on() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut st = self.lock();
        st.shots.linked = linked;
        let frame = st.frame;
        if role == ROLE_HOST {
            out.append(&mut st.shots.names_out);
            let fires = std::mem::take(&mut st.shots.host.fires);
            let (parts, _) = ShotFire::split(fires);
            out.extend(parts.into_iter().map(Message::ShotFire));
            let ends = std::mem::take(&mut st.shots.host.ends);
            out.extend(ShotGone::split(&ends).into_iter().map(Message::ShotGone));
            let steers = std::mem::take(&mut st.shots.host.steers);
            out.extend(
                ShotSteer::split(&steers)
                    .into_iter()
                    .map(Message::ShotSteer),
            );
            let aims = std::mem::take(&mut st.shots.aims_host.out);
            out.extend(AimThings::split(&aims).into_iter().map(Message::AimThings));
        } else if role == ROLE_CLIENT {
            let ends = std::mem::take(&mut st.shots.client.reports);
            out.extend(ShotGone::split(&ends).into_iter().map(Message::ShotGone));
            if let Some(v) = view
                && frame.saturating_sub(st.shots.client.view_sent) >= sh::VIEW_EVERY
            {
                st.shots.client.view_sent = frame;
                out.push(Message::WorldInputs(WorldView {
                    time_ms: st.repl.now_ms,
                    names: sh::view_names_hash(),
                    values: vec![v.x, v.y, v.w, v.h],
                }));
            }
        }
        out
    }

    /// After the controller's End Step: the frame's shot work (see the
    /// module docs).
    pub(super) fn shots_end_step(&self, call: &Call<'_>) {
        if !self.shots_on() {
            return;
        }
        // No Destroy event runs around the controller's End Step: a key an
        // abandoned event (a contained error) left on the stack goes.
        self.shot
            .ending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let role = self.role();
        if role == ROLE_OFF || self.lock().frozen {
            return;
        }
        self.windup_attack_learn(call);
        if role == ROLE_HOST {
            self.shots_host_read(call);
            self.shots_host_sweep(call);
            self.shots_host_steer(call);
        } else {
            // The copies' own wind-ups first: one can follow a scratch
            // charge-up, which must still be there to say so.
            self.windups_scratch_clear(call);
            self.shots_scratch_clear(call);
            self.shots_client_sweep(call);
            self.shots_client_ends(call);
            self.shots_client_make(call);
            self.shots_client_links(call);
            // What the ends' Destroy events and the makes' Create events
            // made is scratch too: removed before anything draws it.
            self.windups_scratch_clear(call);
            self.shots_scratch_clear(call);
        }
    }

    /// Host: read the shots born since the last read (within the budget).
    fn shots_host_read(&self, call: &Call<'_>) {
        let Some(r) = self.h.reflect else { return };
        self.windups_host_check(call);
        let (born, frame, now) = {
            let mut st = self.lock();
            let take = st.shots.host.born.len().min(sh::READS_PER_FRAME);
            let mut born: Vec<_> = st.shots.host.born.drain(..take).collect();
            // A host beam waits one read (its first alarm shapes it).
            let mut later = Vec::new();
            born.retain_mut(|b| {
                if b.wait == 0 {
                    return true;
                }
                b.wait -= 1;
                later.push(b.clone());
                false
            });
            if !later.is_empty() {
                let rest = std::mem::take(&mut st.shots.host.born);
                st.shots.host.born = later;
                st.shots.host.born.extend(rest);
            }
            // Ids for the whole batch first, so that one read before another
            // can name it ([`FiredShot::links`]: a warning and its ring).
            for b in &mut born {
                let sid = match b.sid {
                    Some(s) => s,
                    None => st.shots.host.next_id(),
                };
                b.sid = Some(sid);
                st.shots.host.reading.insert(b.key, sid);
            }
            (born, st.frame, st.repl.now_ms)
        };
        for b in born {
            let at = if b.born_ms > 0 { b.born_ms } else { now };
            self.shot_send(call, &r, b, (frame, at), true);
        }
        self.lock().shots.host.reading.clear();
    }

    /// Host: read one shot (or an attack a shot follows, `promote` false:
    /// shared from now on, [`FiredShot::replaces`]) and queue its birth.
    /// `promote`: an enemy attack it follows with no twin by id is shared
    /// first (one level down, no further).
    #[allow(clippy::too_many_lines)] // one shot's capture, references, birth and live entry
    fn shot_send(
        &self,
        call: &Call<'_>,
        r: &state::Reflect,
        b: sh::Born,
        (_, now): (u64, u32),
        promote: bool,
    ) {
        let (key, id, obj) = (b.key, b.value, b.object);
        if !self.exists(call, &id) {
            return;
        }
        let net_of = |k: usize, v: &Value| self.lock().host.net_id_for(k, v);
        let mut stats = Stats::default();
        let c = state::capture(call, r, &id, &net_of, &mut stats);
        let Ok(object) = u16::try_from(obj) else {
            return;
        };
        // References to an attack the joining game has no copy of by id
        // (a ball each game makes itself): by place.
        let (place_names, places) = self.shot_places(call, r, (key, &id, object), &c.vars, promote);
        if places.is_none() && self.shot_follows_local(call, key, &stats) {
            return;
        }
        let (places, place_fills) = places.unwrap_or_default();
        let (link_names, links) = self.shot_links(call, r, &id, object, &c.vars);
        // What its maker's code dressed it with (`followers_glue`).
        let (followers, followers_world) = self.shot_followers(call, &id, &c.vars);
        let (names, vars) = self.gen_index_vars(object, &c.vars);
        let builtins = c
            .builtins
            .into_iter()
            .map(|(i, v)| (i, v.compact()))
            .collect();
        // Its player: the maker's, else the nearest at its place now.
        let pos = shot_pos(call, &id);
        let steer = self.shot_steer_here(call, &id);
        let mut st = self.lock();
        let target = if let Some(p) = b.target {
            Some(p)
        } else {
            pos.and_then(|p| st.host.nearest_player(p))
        };
        let sid = b.sid.unwrap_or_else(|| st.shots.host.next_id());
        st.shots.names_out.extend(names);
        st.shots.names_out.extend(place_names);
        st.shots.names_out.extend(link_names);
        let mut fired = FiredShot {
            id: sid,
            object,
            time_ms: now,
            vars,
            builtins,
            alarms: c.alarms,
            target,
            steer,
            places,
            place_fills,
            replaces: !promote,
            links,
        };
        super::followers::dress(&mut fired, &followers, followers_world, &mut st.followers);
        st.shots.host.fires.push(fired);
        st.shots.host.go_live(
            key,
            sh::HostShot {
                id: sid,
                value: id.clone(),
                object: obj,
                target,
                steer,
            },
            now,
        );
        drop(st);
        // Aimed at the other player now, not at the next re-pick.
        self.shot_aim_now(call, &id, target, steer == steer::PLAYER);
    }

    /// Host: a shot's references to enemy attacks with no net id, as place
    /// references ([`FiredShot::places`]), the `StateNames` their indices
    /// need, and each attack's numbers and strings
    /// ([`FiredShot::place_fills`]). `None` when one has no place: the shot
    /// then follows something only this game has.
    fn shot_places(
        &self,
        call: &Call<'_>,
        refl: &state::Reflect,
        (own, id, object): (usize, &Value, u16),
        vars: &[(String, StateValue)],
        promote: bool,
    ) -> (Vec<Message>, Option<Places>) {
        let mut names = Vec::new();
        let mut out = Vec::new();
        let mut fills = Vec::new();
        for (name, v) in vars {
            let obj = match v {
                StateValue::Unresolved(o) | StateValue::Singleton(o) if *o != 0 => *o,
                _ => continue,
            };
            if !matches!(
                self.class_of(call, u32::from(obj)),
                Some(super::Class::EnemyShot)
            ) {
                continue;
            }
            let Some(target) = state::get_var(call, refl, id, name).filter(is_instance) else {
                return (names, None);
            };
            let Some(p) = shot_pos(call, &target) else {
                return (names, None);
            };
            if promote {
                self.shot_promote(call, refl, own, &target);
            }
            let (n, ix) = self.gen_index_vars(object, &[(name.clone(), StateValue::Undefined)]);
            names.extend(n);
            let Some((i, _)) = ix.first() else {
                continue;
            };
            let Ok(place) = u8::try_from(out.len()) else {
                continue;
            };
            out.push((*i, obj, p.x, p.y));
            // The attack's own numbers and strings, for a receiver's instance
            // that lacks some.
            let net_of = |k: usize, v: &Value| self.lock().host.net_id_for(k, v);
            let mut stats = Stats::default();
            let simple: Vec<(String, StateValue)> =
                state::capture(call, refl, &target, &net_of, &mut stats)
                    .vars
                    .into_iter()
                    .filter(|(_, v)| {
                        matches!(
                            v,
                            StateValue::Real(_)
                                | StateValue::Int(_)
                                | StateValue::Bool(_)
                                | StateValue::Str(_)
                        )
                    })
                    .collect();
            let (n, ix) = self.gen_index_vars(obj, &simple);
            names.extend(n);
            fills.extend(ix.into_iter().map(|(i, v)| (place, i, v)));
        }
        (names, Some((out, fills)))
    }

    /// Host: a birth's references to another shared birth or wind-up (an
    /// instance with no net id that is not an enemy attack: those go by
    /// place), as links by shot id ([`FiredShot::links`]), and the
    /// `StateNames` their indices need. A birth not read yet gets its id
    /// now ([`sh::HostShots::sid_for`]).
    fn shot_links(
        &self,
        call: &Call<'_>,
        refl: &state::Reflect,
        id: &Value,
        object: u16,
        vars: &[(String, StateValue)],
    ) -> (Vec<Message>, Vec<(u16, u32)>) {
        let mut names = Vec::new();
        let mut out = Vec::new();
        for (name, v) in vars {
            let obj = match v {
                StateValue::Unresolved(o) | StateValue::Singleton(o) if *o != 0 => *o,
                _ => continue,
            };
            if matches!(
                self.class_of(call, u32::from(obj)),
                Some(super::Class::EnemyShot)
            ) {
                continue;
            }
            let Some(target) = state::get_var(call, refl, id, name).filter(is_instance) else {
                continue;
            };
            let mut key = None;
            let _ = call.with(&target, |inst, _| key = Some(inst.key()));
            let Some(key) = key else { continue };
            let Some(sid) = self.lock().shots.host.sid_for(key) else {
                continue;
            };
            let (n, ix) = self.gen_index_vars(object, &[(name.clone(), StateValue::Undefined)]);
            names.extend(n);
            if let Some((i, _)) = ix.first() {
                out.push((*i, sid));
            }
        }
        (names, out)
    }

    /// Host: an enemy attack a shared shot follows (each game's own until
    /// now, a Dreadnought's ball) is shared from now on, its birth queued
    /// ahead of the shot's ([`FiredShot::replaces`]).
    fn shot_promote(&self, call: &Call<'_>, refl: &state::Reflect, own: usize, target: &Value) {
        let mut found = None;
        let _ = call.with(target, |inst, _| {
            found = Some((inst.key(), object_of(&inst)));
        });
        let Some((key, Some(obj))) = found else {
            return;
        };
        let (frame, now) = {
            let st = self.lock();
            if key == own
                || st.shots.host.shared(key)
                || st.shots.host.born.iter().any(|b| b.key == key)
            {
                return;
            }
            (st.frame, st.repl.now_ms)
        };
        let born = sh::Born {
            key,
            value: target.clone(),
            object: obj,
            frame,
            target: None,
            wait: 0,
            born_ms: 0,
            windup: false,
            sid: None,
        };
        self.shot_send(call, refl, born, (frame, now), false);
    }

    /// A shot's `rotSpeed` (0: flies straight).
    fn shot_turn(&self, call: &Call<'_>, id: &Value) -> f64 {
        self.h
            .rot_speed
            .and_then(|v| {
                let mut t = None;
                let _ = call.with(id, |inst, _| t = inst.get_f64(v));
                t
            })
            .unwrap_or(0.0)
    }

    /// Point a shared shot after a player at that player now: their avatar
    /// when they are not this game's, else this game's ship unless the
    /// game's own choice is already a player's thing (cloak, decoys,
    /// constructs). `after`: the shot is after a player. One that steers at
    /// something of the world keeps it.
    pub(super) fn shot_aim_now(
        &self,
        call: &Call<'_>,
        id: &Value,
        target: Option<PeerId>,
        after: bool,
    ) {
        let Some(p) = target.filter(|_| after) else {
            return;
        };
        if Some(p) != self.lock().me {
            let _ = call.with(id, |inst, _| self.force_at(&inst, p));
            return;
        }
        if self.shot_steer_here(call, id) == steer::PLAYER {
            return;
        }
        let Some((ship, x, y)) = self.own_ship(call) else {
            return;
        };
        let h = &self.h;
        let _ = call.with(id, |inst, _| {
            if let Some(v) = h.target
                && inst.set(v, ship.clone()).is_ok()
            {
                for (v, val) in [(h.target_x, x), (h.target_y, y)] {
                    if let Some(v) = v {
                        let _ = inst.set_f64(v, f64::from(val));
                    }
                }
            }
        });
    }

    /// Host, after `chooseTarget` for an enemy or a shared shot: tells the
    /// joining games ([`AimThings`]) when it chases a thing of this game's
    /// player other than the ship. For a subject assigned to a partner,
    /// `pick` is that partner's thing (`decoy_glue`); `None` is its avatar.
    pub(super) fn aim_host(&self, call: &Call<'_>, me: &Instance<'_>, pick: Option<ThingRef>) {
        let Some(links) = self.shot.things.get() else {
            return;
        };
        let key = me.key();
        let (subject, remote, now) = {
            let st = self.lock();
            let subject = st
                .host
                .net_id(key)
                .map(AimSubject::Enemy)
                .or_else(|| st.shots.host.live.stamp(key).map(AimSubject::Shot));
            let Some(subject) = subject else { return };
            let remote = st
                .host
                .assignment(key)
                .or_else(|| st.shots.host.target_of(key).flatten())
                .is_some_and(|p| Some(p) != st.me);
            (subject, remote, st.repl.now_ms)
        };
        let mut thing = None;
        if !remote
            && let Some(v) = self.h.target
            && let Some(t) = me.get_value(v).filter(is_instance)
        {
            let _ = call.with(&t, |inst, _| thing = (links.key_of)(&inst));
        }
        let me_peer = self.lock().me;
        let thing = if remote {
            pick
        } else {
            thing.filter(|t| Some(t.owner) == me_peer)
        };
        self.lock().shots.aims_host.note(subject, thing, now);
    }

    /// Host: the subject at `key` is back on its player's avatar (its thing
    /// went), said to the joining games.
    pub(super) fn aim_released(&self, key: usize) {
        let (subject, now) = {
            let st = self.lock();
            let subject = st
                .host
                .net_id(key)
                .map(AimSubject::Enemy)
                .or_else(|| st.shots.host.live.stamp(key).map(AimSubject::Shot));
            (subject, st.repl.now_ms)
        };
        if let Some(subject) = subject {
            self.lock().shots.aims_host.note(subject, None, now);
        }
    }

    /// Joining game, after `chooseTarget` for a copy or a made shot: when the
    /// host said it chases a partner's thing, point it at the proxy drawn
    /// for that thing here (its place; a proxy does not move by speed).
    /// Returns whether it did (then the usual rules are left out).
    pub(super) fn aim_client(&self, call: &Call<'_>, me: &Instance<'_>) -> bool {
        let Some(links) = self.shot.things.get() else {
            return false;
        };
        let key = me.key();
        let (thing, mine) = {
            let st = self.lock();
            let subject = st
                .client
                .net_id(key)
                .map(AimSubject::Enemy)
                .or_else(|| st.shots.client.by_key.stamp(key).map(AimSubject::Shot));
            let Some(subject) = subject else {
                return false;
            };
            let shown = st.repl.shown_ms.unwrap_or(0);
            let thing = st.shots.aims_client.at(subject, shown);
            (thing, st.me)
        };
        let Some(thing) = thing else {
            return false;
        };
        // This game's own thing (the host picked this player's decoy, egg
        // or construct): its own instance here.
        if Some(thing.owner) == mine {
            let Some((own, x, y)) = self.decoy_own(call, thing) else {
                return false;
            };
            let h = &self.h;
            let Some(v) = h.target else { return false };
            if me.set(v, own).is_err() {
                return false;
            }
            for (v, val) in [
                (h.target_x, f64::from(x)),
                (h.target_y, f64::from(y)),
                (h.target_hs, 0.0),
                (h.target_vs, 0.0),
            ] {
                if let Some(v) = v {
                    let _ = me.set_f64(v, val);
                }
            }
            return true;
        }
        let Some(proxy) = (links.proxy)(thing) else {
            return false;
        };
        let mut at = None;
        let _ = call.with(&proxy, |inst, _| {
            if let (Some(x), Some(y)) = (read(&inst, bv::X), read(&inst, bv::Y)) {
                at = Some((x, y));
            }
        });
        let Some((x, y)) = at else {
            return false;
        };
        let h = &self.h;
        let Some(v) = h.target else { return false };
        if me.set(v, proxy).is_err() {
            return false;
        }
        for (v, val) in [
            (h.target_x, f64::from(x)),
            (h.target_y, f64::from(y)),
            (h.target_hs, 0.0),
            (h.target_vs, 0.0),
        ] {
            if let Some(v) = v {
                let _ = me.set_f64(v, val);
            }
        }
        true
    }

    /// Whether a shot's `target` names a player-side instance here (a ship,
    /// an avatar, a construct, a decoy), so the shot is after a player.
    pub(super) fn shot_after_player(&self, call: &Call<'_>, id: &Value) -> bool {
        self.shot_steer_here(call, id) == steer::PLAYER
    }

    /// What a shot steers at here ([`steer`]): a player's thing, something
    /// of the world, or not known (no target).
    fn shot_steer_here(&self, call: &Call<'_>, id: &Value) -> u8 {
        let (Some(v), Some(side)) = (self.h.target, self.shot.side.get()) else {
            return steer::UNKNOWN;
        };
        let mut t = None;
        let _ = call.with(id, |inst, _| t = inst.get_value(v));
        let Some(t) = t.filter(is_instance) else {
            return steer::UNKNOWN;
        };
        let avatars = self.avatar_keys(call);
        let mut found = false;
        let mut player = false;
        let _ = call.with(&t, |inst, _| {
            found = true;
            // A partner's avatar is that player here (the mirror's rule does
            // not count it as a player's thing).
            player |= avatars.contains(&inst.key()) || (side.0)(call, &inst);
        });
        match (found, player) {
            (_, true) => steer::PLAYER,
            (true, false) => steer::WORLD,
            (false, false) => steer::UNKNOWN,
        }
    }

    /// The partners' avatars here (their ship entities' instances), by key;
    /// found once a frame.
    fn avatar_keys(&self, call: &Call<'_>) -> Arc<HashSet<usize>> {
        let (frame, ships) = {
            let st = self.lock();
            if let Some((f, k)) = &st.shots.avatars
                && *f == st.frame
            {
                return Arc::clone(k);
            }
            let ships: Vec<Value> = st
                .ents
                .written()
                .into_iter()
                .filter(|(k, _, _)| *k == super::EntityKey::ship(k.owner))
                .map(|(_, v, _)| v)
                .collect();
            (st.frame, ships)
        };
        let mut keys = HashSet::new();
        for v in ships {
            let _ = call.with(&v, |i, _| {
                keys.insert(i.key());
            });
        }
        let keys = Arc::new(keys);
        self.lock().shots.avatars = Some((frame, Arc::clone(&keys)));
        keys
    }

    /// This game's ship: the `oPlayer` instance nearest the local ship's
    /// place (id, x, y).
    fn own_ship(&self, call: &Call<'_>) -> Option<(Value, f32, f32)> {
        let (player, at) = {
            let st = self.lock();
            (st.objects.as_ref().and_then(|o| o.player)?, st.local.pos)
        };
        let mut best: Option<(Value, f32, f32, f32)> = None;
        let _ = call.with(&Value::object(player), |inst, _| {
            let (Some(x), Some(y)) = (read(&inst, bv::X), read(&inst, bv::Y)) else {
                return;
            };
            let Ok(id) = inst.builtin_value("id") else {
                return;
            };
            let d = (x - at.x).hypot(y - at.y);
            if best.as_ref().is_none_or(|b| d < b.3) {
                best = Some((id, x, y, d));
            }
        });
        best.map(|(id, x, y, _)| (id, x, y))
    }

    /// Host: what each turning shared shot steers at now; a change goes to
    /// the joining games ([`ShotSteer`]). One steering at an enemy attack
    /// that is not shared (a Dreadnought's ball its orb feeders steer at)
    /// shares that attack now ([`Self::shot_promote`]): the joining game has
    /// no such attack of its own.
    fn shots_host_steer(&self, call: &Call<'_>) {
        let live: Vec<(usize, Value)> = self
            .lock()
            .shots
            .host
            .live
            .iter()
            .map(|(k, _, s)| (k, s.value.clone()))
            .collect();
        for (key, id) in live {
            if self.shot_turn(call, &id) <= 0.0 {
                continue;
            }
            let s = self.shot_steer_here(call, &id);
            if s == steer::WORLD {
                self.shot_promote_steered(call, key, &id);
            }
            let mut st = self.lock();
            let now = st.repl.now_ms;
            st.shots.host.steer_now(key, now, s);
        }
    }

    /// Host: the enemy attack a shared shot steers at (its `target`), shared
    /// from now on when it is not yet ([`Self::shots_host_steer`]).
    fn shot_promote_steered(&self, call: &Call<'_>, own: usize, id: &Value) {
        let (Some(refl), Some(v)) = (self.h.reflect, self.h.target) else {
            return;
        };
        let mut t = None;
        let _ = call.with(id, |inst, _| t = inst.get_value(v));
        let Some(t) = t.filter(is_instance) else {
            return;
        };
        let mut obj = None;
        let _ = call.with(&t, |inst, _| obj = object_of(&inst));
        let Some(obj) = obj else { return };
        if matches!(self.class_of(call, obj), Some(super::Class::EnemyShot)) {
            self.shot_promote(call, &refl, own, &t);
        }
    }

    /// Host: shared shots gone without a site's word (an unknown path), or
    /// changed into another object.
    fn shots_host_sweep(&self, call: &Call<'_>) {
        let live: Vec<(usize, u32, Value, u32)> = self
            .lock()
            .shots
            .host
            .live
            .iter()
            .map(|(k, sid, s)| (k, sid, s.value.clone(), s.object))
            .collect();
        for (key, sid, id, obj) in live {
            match self.shot_presence(call, &id, obj) {
                Here::Same | Here::Asleep => {}
                Here::Changed => self.shot_ended(key, Some(sid), Some(cause::CHANGED)),
                Here::Gone => self.shot_ended(key, Some(sid), None),
            }
        }
    }

    /// Where a tracked shot is now.
    fn shot_presence(&self, call: &Call<'_>, id: &Value, obj: u32) -> Here {
        if self.exists(call, id) {
            let mut now = None;
            let _ = call.with(id, |inst, _| now = object_of(&inst));
            return if now.is_some_and(|o| o != obj) {
                Here::Changed
            } else {
                Here::Same
            };
        }
        match self.presence(call, id) {
            super::Presence::Asleep => {
                // A freeze deactivated it and the resume brought back only
                // the region around this game's view: a shared shot lives
                // while it is in either player's view, so it runs again.
                self.set_asleep(call, id, false);
                Here::Asleep
            }
            _ => Here::Gone,
        }
    }

    /// Client: scratch shots go.
    fn shots_scratch_clear(&self, call: &Call<'_>) {
        let scratch = {
            let mut st = self.lock();
            st.shots.client.scratch_keys.clear();
            std::mem::take(&mut st.shots.client.scratch)
        };
        for (_, id) in scratch {
            if !self.exists(call, &id) {
                continue;
            }
            self.shot_remove(call, &id, true);
        }
    }

    /// Client: made shots gone with no site's word (an unknown path), or
    /// changed into another object (the local player's reflect: reported).
    fn shots_client_sweep(&self, call: &Call<'_>) {
        let made: Vec<(usize, u32, Value, u32)> = {
            let st = self.lock();
            st.shots
                .client
                .made
                .values()
                .filter(|m| m.gone_at.is_none())
                .map(|m| (m.key, m.id, m.value.clone(), m.object))
                .collect()
        };
        for (key, sid, id, obj) in made {
            match self.shot_presence(call, &id, obj) {
                Here::Same | Here::Asleep => {}
                Here::Changed => self.shot_ended(key, Some(sid), Some(cause::CHANGED)),
                Here::Gone => self.shot_ended(key, Some(sid), None),
            }
        }
    }

    /// Client: the host's ends due at the shown time.
    fn shots_client_ends(&self, call: &Call<'_>) {
        let remove = {
            let mut st = self.lock();
            let Some(shown) = st.repl.shown_ms else {
                return;
            };
            st.shots.client.apply_steers(shown);
            let due = st.shots.client.take_ends(shown);
            due.into_iter()
                .map(|(id, _, _)| st.shots.client.apply_end(id))
                .collect::<Vec<_>>()
        };
        for v in remove.into_iter().flatten() {
            self.shot_remove(call, &v, false);
        }
    }

    /// Client: make the host's shots due at the shown time.
    fn shots_client_make(&self, call: &Call<'_>) {
        let due = {
            let mut st = self.lock();
            let Some(shown) = st.repl.shown_ms else {
                return;
            };
            st.shots.client.take_due(shown)
        };
        for d in due {
            let waits = d.waited < sh::WAIT_FRAMES && {
                let st = self.lock();
                d.shot.vars.iter().any(|(_, v)| {
                    names_pending(v, &|n| {
                        st.client.id_of(n).is_none() && st.client.is_pending(n)
                    })
                })
            };
            if waits {
                self.lock().shots.client.wait(d);
                continue;
            }
            self.shot_make(call, &d);
        }
    }

    /// Client: make one shot and give it the host's state. A reference to an
    /// enemy whose copy is not here is `noone` (a death shot's maker is gone
    /// on the host too). A shot of an object this game lacks is not made.
    fn shot_make(&self, call: &Call<'_>, due: &sh::Due) {
        let (Some(refl), Some(create)) = (self.h.reflect, self.h.instance_create) else {
            return;
        };
        let shot = &due.shot;
        if !self.object_here(call, u32::from(shot.object)) {
            return;
        }
        let mut noone = 0u64;
        let vars: Vec<(String, StateValue)> = {
            let named = self.gen_named_vars(shot.object, &shot.vars);
            let st = self.lock();
            named
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        missing_to_noone(v, &|n| st.client.id_of(n).is_some(), &mut noone),
                    )
                })
                .collect()
        };
        let builtins: Vec<(u8, StateValue)> = shot
            .builtins
            .iter()
            .map(|(i, v)| (*i, v.clone().expanded()))
            .collect();
        let num = |ix: u8| {
            builtins.iter().find_map(|(i, v)| match v {
                StateValue::Real(n) if *i == ix => Some(*n),
                _ => None,
            })
        };
        let (Some(px), Some(py)) = (num(BUILTIN_X), num(BUILTIN_Y)) else {
            return;
        };
        if shot.replaces {
            self.shot_replace_own(call, &refl, u32::from(shot.object), (px, py), &vars);
        }
        self.shot.making.store(true, Ordering::Relaxed);
        let made = call
            .call_script(
                create,
                &[px.into(), py.into(), Value::object(u32::from(shot.object))],
            )
            .ok()
            .filter(is_instance);
        self.shot.making.store(false, Ordering::Relaxed);
        let Some(id) = made else {
            return;
        };
        let mut key = None;
        let _ = call.with(&id, |inst, _| key = Some(inst.key()));
        let Some(key) = key else {
            return;
        };
        let id_of = |n: NetId| self.lock().client.id_of(n);
        let mut stats = Stats::default();
        state::apply(
            call,
            &refl,
            &id,
            &vars,
            &builtins,
            Some(&shot.alarms),
            &id_of,
            &mut stats,
        );
        self.lock().shots.client.made_for(
            shot.id,
            key,
            id.clone(),
            u32::from(shot.object),
            shot.target,
            shot.steer,
        );
        self.shot_place_refs(call, &refl, &id, shot);
        self.shot_links_wait(&id, shot);
        // What its maker's code dressed it with on the host (a burn's
        // graphic, which its Step drives through `follower`).
        let dressed = state::Captured {
            builtins,
            ..state::Captured::default()
        };
        self.followers_make(call, &id, 0, &dressed);
        self.shot_beam_sound(call, &id);
        // Its `target` came from the host's game: after a player on the
        // host, aimed at its player here now.
        self.shot_aim_now(call, &id, shot.target, shot.steer == steer::PLAYER);
    }

    /// Client: a made birth's links ([`FiredShot::links`]) wait for their
    /// shots to be made here (written after the frame's makes,
    /// `shots_client_links`).
    fn shot_links_wait(&self, id: &Value, shot: &FiredShot) {
        if shot.links.is_empty() {
            return;
        }
        let mut st = self.lock();
        let frame = st.frame;
        for &(var, sid) in &shot.links {
            st.shots.client.links.push(sh::Link {
                holder: id.clone(),
                object: shot.object,
                var,
                sid,
                frame,
            });
        }
    }

    /// Client: a made shot's place references: this game's instance of the
    /// attack's object nearest the host's place (within
    /// [`sh::PLACE_NEAR_PX`]), else `noone` (the state wrote that already);
    /// on it, the host attack's variables it lacks.
    fn shot_place_refs(&self, call: &Call<'_>, r: &state::Reflect, id: &Value, shot: &FiredShot) {
        for (place, &(ix, o, x, y)) in shot.places.iter().enumerate() {
            let named = self.gen_named_vars(shot.object, &[(ix, StateValue::Undefined)]);
            let Some((name, _)) = named.first() else {
                continue;
            };
            let mut best: Option<(Value, f32)> = None;
            if self.object_here(call, u32::from(o)) {
                let _ = call.with(&Value::object(u32::from(o)), |inst, _| {
                    let (Some(ix), Some(iy)) = (read(&inst, bv::X), read(&inst, bv::Y)) else {
                        return;
                    };
                    let d = (ix - x).hypot(iy - y);
                    if d <= sh::PLACE_NEAR_PX
                        && best.as_ref().is_none_or(|b| d < b.1)
                        && let Ok(v) = inst.builtin_value("id")
                    {
                        best = Some((v, d));
                    }
                });
            }
            if let Some((v, _)) = best
                && state::set_var(call, r, id, name, &v)
            {
                self.place_fill(call, r, &v, o, place, &shot.place_fills);
            }
        }
    }

    /// Client, before making an attack the host shares from now on
    /// ([`FiredShot::replaces`]): silently removes one unshared local
    /// instance of `object`, the nearest whose references to replicated
    /// enemies match the host's state, else the nearest within
    /// [`sh::PLACE_NEAR_PX`].
    fn shot_replace_own(
        &self,
        call: &Call<'_>,
        r: &state::Reflect,
        object: u32,
        (x, y): (f64, f64),
        vars: &[(String, StateValue)],
    ) {
        // Its references to replicated enemies, as this game's copies.
        let refs: Vec<(String, Value)> = {
            let st = self.lock();
            vars.iter()
                .filter_map(|(n, v)| match v {
                    StateValue::Instance(net) => Some((n.clone(), st.client.id_of(*net)?)),
                    _ => None,
                })
                .collect()
        };
        let mut all: Vec<(Value, usize, f64)> = Vec::new();
        let _ = call.with(&Value::object(object), |inst, _| {
            let (Some(ix), Some(iy)) = (read(&inst, bv::X), read(&inst, bv::Y)) else {
                return;
            };
            if let Ok(v) = inst.builtin_value("id") {
                all.push((v, inst.key(), (f64::from(ix) - x).hypot(f64::from(iy) - y)));
            }
        });
        {
            let st = self.lock();
            all.retain(|(_, k, _)| st.shots.client.shared(*k).is_none());
        }
        let key_of = |v: &Value| {
            let mut k = None;
            let _ = call.with(v, |i, _| k = Some(i.key()));
            k
        };
        let want: Vec<(&str, Option<usize>)> =
            refs.iter().map(|(n, v)| (n.as_str(), key_of(v))).collect();
        let same = |cand: &Value| {
            !want.is_empty()
                && want.iter().all(|(n, k)| {
                    k.is_some() && state::get_var(call, r, cand, n).and_then(|v| key_of(&v)) == *k
                })
        };
        let nearest =
            |v: Vec<(Value, usize, f64)>| v.into_iter().min_by(|a, b| a.2.total_cmp(&b.2));
        let matched: Vec<_> = all.iter().filter(|c| same(&c.0)).cloned().collect();
        let best = if matched.is_empty() {
            nearest(all).filter(|c| c.2 <= f64::from(sh::PLACE_NEAR_PX))
        } else {
            nearest(matched)
        };
        if let Some((id, _, _)) = &best {
            self.destroy_silently(call, id);
        }
    }

    /// Client: write on `attack` (a place reference's instance, of object
    /// `object`) the host attack's variables it lacks (`fills` of place
    /// `place`); what it has stays its own.
    fn place_fill(
        &self,
        call: &Call<'_>,
        r: &state::Reflect,
        attack: &Value,
        object: u16,
        place: usize,
        fills: &[sh::PlaceFill],
    ) {
        let mine: Vec<(u16, StateValue)> = fills
            .iter()
            .filter(|(p, _, _)| usize::from(*p) == place)
            .map(|(_, i, v)| (*i, v.clone()))
            .collect();
        if mine.is_empty() {
            return;
        }
        for (name, v) in self.gen_named_vars(object, &mine) {
            let has = state::get_var(call, r, attack, &name)
                .is_some_and(|h| !matches!(h, Value::Undefined));
            if has {
                continue;
            }
            let value = match v {
                StateValue::Real(n) => Value::Real(n),
                StateValue::Int(n) => Value::Int(n),
                StateValue::Bool(b) => Value::Bool(b),
                StateValue::Str(s) => Value::Str(s),
                _ => continue,
            };
            let _ = state::set_var(call, r, attack, &name, &value);
        }
    }
}

/// A shot's place references and their attacks' variables
/// ([`FiredShot::places`], [`FiredShot::place_fills`]).
type Places = (Vec<sh::Place>, Vec<sh::PlaceFill>);

/// A shot's place.
fn shot_pos(call: &Call<'_>, id: &Value) -> Option<Vec2> {
    let mut p = None;
    let _ = call.with(id, |inst, _| {
        if let (Some(x), Some(y)) = (read(&inst, bv::X), read(&inst, bv::Y)) {
            p = Some(Vec2::new(x, y));
        }
    });
    p
}

/// Where a tracked shot is.
enum Here {
    Same,
    Changed,
    Asleep,
    Gone,
}

/// Whether `v` names an enemy (deep) for which `pending` holds.
fn names_pending(v: &StateValue, pending: &dyn Fn(NetId) -> bool) -> bool {
    match v {
        StateValue::Instance(n) => pending(*n),
        StateValue::Array(items) => items.iter().any(|i| names_pending(i, pending)),
        StateValue::Struct(m) => m.iter().any(|(_, i)| names_pending(i, pending)),
        StateValue::Method { bound, .. } => names_pending(bound, pending),
        _ => false,
    }
}

/// `v` with every enemy reference whose copy is not here made `noone`
/// (`Unresolved(0)`: the transfer writes `noone`), counted in `n`.
fn missing_to_noone(v: StateValue, here: &dyn Fn(NetId) -> bool, n: &mut u64) -> StateValue {
    match v {
        StateValue::Instance(id) if !here(id) => {
            *n += 1;
            StateValue::Unresolved(0)
        }
        StateValue::Array(items) => StateValue::Array(
            items
                .into_iter()
                .map(|i| missing_to_noone(i, here, n))
                .collect(),
        ),
        StateValue::Struct(m) => StateValue::Struct(
            m.into_iter()
                .map(|(k, i)| (k, missing_to_noone(i, here, n)))
                .collect(),
        ),
        StateValue::Method { func, bound } => StateValue::Method {
            func,
            bound: Box::new(missing_to_noone(*bound, here, n)),
        },
        other => other,
    }
}

/// Bracket every site of [`sh::END_SITES`].
pub(super) fn register(ctx: &ModContext, w: &Arc<WorldHooks>) {
    let _ = SOUND_VARS.set((ctx.variable("beamSFX").ok(), ctx.variable("loopSFX").ok()));
    let mut n = 0;
    for &(name, class) in sh::END_SITES {
        if class == EndClass::PlayerSweep {
            let (c1, c2) = (Arc::clone(w), Arc::clone(w));
            let r = ctx.hook(
                name,
                move |_| c1.role() != ROLE_OFF && c1.shots_on(),
                move |call, on| {
                    if on {
                        c2.shot_sweep_after(call);
                    }
                },
            );
            n += usize::from(r.is_ok());
            hook_or_warn(name, r);
            continue;
        }
        let (c1, c2) = (Arc::clone(w), Arc::clone(w));
        let r = ctx.hook(
            name,
            move |call| c1.shot_site_before(call, name, class),
            move |call, note| c2.shot_site_after(call, note),
        );
        n += usize::from(r.is_ok());
        hook_or_warn(name, r);
    }
    register_ending_observer(ctx, w);
    // A joining game's scratch beams and blasts touch nothing.
    for name in sh::BEAM_COLLISIONS.iter().chain(&sh::BLAST_COLLISIONS) {
        let c = Arc::clone(w);
        hook_or_warn(
            name,
            ctx.hook_before(name, move |call| c.scratch_beam_veto(call)),
        );
    }
    log::info!("co-op shots: shared enemy shots on ({n} end sites bracketed)");
}

/// A shared shot's ending (`windup::Maker::ending`): the Destroy events
/// running now, both roles. The builtin `instance_destroy` misses the
/// compiled code's own calls, so the event is watched.
fn register_ending_observer(ctx: &ModContext, w: &Arc<WorldHooks>) {
    /// GameMaker's Destroy event kind.
    const EVENT_DESTROY: i32 = 1;
    let c = Arc::clone(w);
    match ctx.observe_event(EVENT_DESTROY, 0, move |e| {
        let Some(i) = e.instance() else { return };
        let mut s = c
            .shot
            .ending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if e.after {
            if let Some(p) = s.iter().rposition(|k| *k == i.key()) {
                s.remove(p);
            }
        } else {
            s.push(i.key());
        }
    }) {
        Ok(()) => log::info!(
            "co-op shots: observing Destroy events (what a shared shot makes as it ends)"
        ),
        Err(e) => log::warn!(
            "co-op shots: {e}; what a shared shot makes as it ends stays the host's alone"
        ),
    }
}

/// [`WorldHooks::attack_shared`]'s rule over the shots' tables.
fn attack_shared_by(role: u8, s: &ShotsState, making: bool, maker: Option<usize>) -> bool {
    if role == ROLE_HOST {
        s.world_site.inside() || maker.is_some_and(|k| s.host.shared(k))
    } else {
        making || (!s.player_site.inside() && maker.is_some_and(|k| s.client.shared(k).is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shots_xy_indices_name_x_and_y() {
        assert_eq!(crate::world::state::BUILTINS[usize::from(BUILTIN_X)], "x");
        assert_eq!(crate::world::state::BUILTINS[usize::from(BUILTIN_Y)], "y");
    }

    #[test]
    fn a_missing_copy_is_noone_and_a_present_one_stays() {
        let here = |n: NetId| n == 1;
        let mut n = 0;
        let v = StateValue::Array(vec![StateValue::Instance(1), StateValue::Instance(2)]);
        let out = missing_to_noone(v, &here, &mut n);
        assert_eq!(
            out,
            StateValue::Array(vec![StateValue::Instance(1), StateValue::Unresolved(0)])
        );
        assert_eq!(n, 1);
        assert!(names_pending(
            &StateValue::Struct(vec![("a".into(), StateValue::Instance(2))]),
            &|n| n == 2
        ));
        assert!(!names_pending(&StateValue::Real(2.0), &|_| true));
    }

    /// A site left open by a contained error stays open for that frame only.
    #[test]
    fn a_site_left_open_by_a_contained_error_is_closed_at_the_frame_boundary() {
        const SHOT: usize = 0x7000;
        let mut s = ShotsState::default();
        s.client.made(4, SHOT, Value::Real(100_001.0), 300);
        assert!(
            attack_shared_by(ROLE_CLIENT, &s, false, Some(SHOT)),
            "a made shot's blast: the host's comes (scratch here)"
        );
        // The player site's `before` runs and its `after` never does.
        s.player_site.enter("a test's player site");
        assert!(
            !attack_shared_by(ROLE_CLIENT, &s, false, Some(SHOT)),
            "inside the joining player's own site: that player's"
        );
        crate::hook_safety::next_frame();
        assert!(
            attack_shared_by(ROLE_CLIENT, &s, false, Some(SHOT)),
            "the next frame: the host's again"
        );
        s.world_site.enter("a test's world site");
        assert!(attack_shared_by(ROLE_HOST, &s, false, None));
        crate::hook_safety::next_frame();
        assert!(!attack_shared_by(ROLE_HOST, &s, false, None));
    }
}
