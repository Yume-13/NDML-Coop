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

//! Shared damage: hooks and game calls (see the [module docs](super)). The
//! world glue calls in at the client's tick, its death checks, the client and
//! host frames and the host's despawns. No lock is held across a call into
//! the game; ids are checked with `instance_exists` first.

#![forbid(unsafe_code)]

pub mod effects;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use ndml_net::msg::{DamageEntry, DamageReport, DespawnCause, Message, NetId, PeerId};
use ndml_sdk::{Builtin, Call, Instance, ModContext, Script, Value, Variable};

use super::audit::{Audit, Flush};
use super::cause::{Causes, Ctx};
use super::scope::{Hulls, Scope};
use super::sites::{AUDIT_SITES, ELSEWHERE_SITES, STATUS_SITES};
use super::{ClientDamage, DamageSettings, HOST_STUCK_FRAMES, HostDamage, TickOut, Verdict};
use crate::game::{info_once, warn_once};
use crate::ids::{InstKey, id_number};

pub const ROLE_OFF: u8 = 0;
pub const ROLE_HOST: u8 = 1;
pub const ROLE_CLIENT: u8 = 2;

const CHECK_DESTROY: &str = "gml_Script_checkDestroy";
const ENEMY_DESTROYED: &str = "gml_Script_enemyDestroyed";
/// The game's record of a heal, with the healed enemy as self and the hull
/// it gained as argument 0 (a Constructor drone's repair,
/// `oConstructorDrone_Alarm_1`, and the healing aura, `enemyHealingAura`,
/// of Cherubs and Myrmidons): the honour rule's repairs.
const RECORD_HEALING: &str = "gml_Script_recordHealing";
/// GameMaker's Destroy event kind: every enemy death path ends in
/// `instance_destroy()`, which runs it (`checkDestroy`,
/// `checkDestroyNoExplosion`, `checkDestroyReduced`, an asteroid's own
/// `oAsteroid_Step_0`).
const EVENT_DESTROY: i32 = 1;
const SOLID: &str = "oSolid";
/// How long a destroyed enemy's net id is remembered for the "destroyed a
/// second time" check (well under the net id wrap).
const DESTROYED_TWICE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// How the shared world classifies an instance the audit saw damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// A live copy (measured at its tick).
    Copy,
    /// A copy's part.
    Part,
    /// Neither (a local missile, a stray, or gone).
    Other,
}

#[derive(Debug, Default)]
struct Observed {
    /// `enemyDestroyed` calls, and per net id the count and time of the
    /// first, forgotten after [`DESTROYED_TWICE_WINDOW`] (net ids wrap).
    destroyed: u64,
    destroyed_by_net: HashMap<NetId, (u32, std::time::Instant)>,
}

#[derive(Debug, Default)]
struct State {
    client: ClientDamage,
    host: HostDamage,
    audit: Audit,
    /// What each bracket site reads round its calls (the joining side).
    scopes: super::scope::Scopes,
    /// Whether each object is an `oSolid` (itself or a descendant).
    solids: HashMap<u32, bool>,
    /// Which local changes to copies are the joining player's.
    causes: Causes,
    me: Option<PeerId>,
    frame: u64,
    /// Copies the client world reported at their last tick (key -> net id).
    copies: HashMap<usize, NetId>,
    obs: Observed,
    /// Enemies the host has killed or removed: the frame its word came.
    host_gone: HashMap<NetId, u64>,
    /// Damage on copies that left before their measurement and before the
    /// host's word, until that word comes or 600 frames pass.
    gone_watch: HashMap<NetId, GoneWatch>,
    /// What became of that damage: (host killed it, sent again, no word).
    gone_after: [f64; 3],
    gone_logged: u32,
    /// Host: kill credit and the kill-effects counts.
    kills: super::fx::HostKills,
    /// Host: `enemyDestroyed` running on this instance (its map entry goes
    /// after it, so the paths inside it still find it).
    destroying: Vec<usize>,
    /// Host: each repaired object's name (the honoured kill's log line).
    heal_types: HashMap<u32, String>,
    /// Host: each partner's measured round trip (the link's smoothed RTT),
    /// for the honour window ([`super::honour_window`]).
    rtts: HashMap<PeerId, std::time::Duration>,
    /// The status channel (joining side, host side) and its counts.
    status_rep: ndml_net::status::StatusReporter,
    status_led: ndml_net::status::StatusLedger,
    status_counts: effects::StatusCounts,
    /// Joining side: which status changes on copies the player's side made
    /// (the cause rule's brackets, [`super::status_cause`]).
    status_causes: super::status_cause::StatusCauses,
}

/// Gone damage waiting for the host's word: (frame, damage, by source,
/// object).
type GoneWatch = (u64, f64, Vec<(u16, f64)>, u32);

/// A report that took an enemy to 0: (net id, the peer, the hull it left).
pub type Killer = (NetId, PeerId, f32);

/// Logs that the host refused claim `a` at hull `after`, with the repairs the
/// honour rule saw.
fn log_refusal(st: &State, a: &super::Apply, after: f64, object: u16, hull_max: f32) {
    let window = super::honour_window(st.rtts.get(&a.by).copied());
    let seen = st.host.repairs_seen(a.net_id, window);
    log_limited!(
        log::Level::Info,
        "damage-claim-refused-hull",
        "shared damage: claim on {} by {:?} refused at hull {:.4} (object {object}, max {hull_max:.1}); repairs within one round trip ({}): counted {} (+{:.1}) not counted {}",
        a.net_id,
        a.by,
        after,
        window.map_or_else(|| "no measure".to_owned(), |w| format!("{w} frames")),
        seen.counted,
        seen.sum,
        seen.uncounted
    );
}

/// An instance's id as a number: its stamp ([`crate::ids`]).
fn inst_id(inst: &Instance<'_>) -> Option<i64> {
    inst.builtin_value("id").ok().as_ref().and_then(id_number)
}

/// The player-side test of an instance.
pub type PlayerSideFn = dyn Fn(&Call<'_>, &Instance<'_>) -> bool + Send + Sync;

/// Whether an instance is player-side (`self`/`other` of a bracketed call).
pub struct PlayerSide(pub Box<PlayerSideFn>);

impl std::fmt::Debug for PlayerSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlayerSide")
    }
}

/// A hull writer's state from its before-hook to its after-hook.
#[derive(Debug)]
pub enum Around {
    /// The joining side: the cause rule and the audit.
    Bracket(Bracket),
    /// The host: the set-up rule's guarded instances.
    SetUp(Vec<SetUpRead>),
}

/// A guarded enemy among a call's own instances: instance, net id and hull as
/// the call began.
type SetUpRead = (usize, NetId, f64);

/// A bracket's state from its before-hook to its after-hook.
#[derive(Debug)]
pub struct Bracket {
    /// The hulls read as the call began.
    before: Hulls,
    /// With the audit, beside a read of the call's own instances: every
    /// `oSolid`'s hull.
    witness: Option<HashMap<usize, f64>>,
    /// Copies' status variables (with the status channel on).
    before_fx: HashMap<usize, super::status_cause::Vals>,
    ctx: Ctx,
    audited: bool,
}

/// See the [module docs](super).
#[derive(Debug)]
pub struct DamageHooks {
    settings: DamageSettings,
    role: AtomicU8,
    st: Mutex<State>,
    hull: Option<Variable>,
    hull_max: Option<Variable>,
    is_boss: Option<Variable>,
    object_name: Option<Builtin>,
    check_destroy: Option<Script>,
    exists: Option<Builtin>,
    /// `object_is_ancestor`: whether an instance is an `oSolid`.
    is_ancestor: Option<Builtin>,
    destroy: Option<Builtin>,
    asset: Option<Builtin>,
    /// `oSolid` (`u32::MAX` until resolved).
    solid: AtomicU32,
    /// Whether an instance is player-side (the mirror's rule), set once.
    player_side: OnceLock<PlayerSide>,
    /// Client: copies' Destroy events running now (the world's
    /// `die_like_host`): every hull change is the host's.
    host_deaths: AtomicU32,
    /// Host: how many set-up guards are open ([`HostDamage::guard`]).
    set_up_guards: AtomicU32,
    /// Kill effects and the status channel's variables and scripts.
    fx: effects::FxHandles,
}

impl DamageHooks {
    /// Resolve handles; hooks are registered by [`register`].
    #[must_use]
    pub fn new(ctx: &ModContext, settings: DamageSettings) -> Self {
        let v = |n: &str| ctx.variable(n).ok();
        Self {
            settings,
            role: AtomicU8::new(ROLE_OFF),
            st: Mutex::new(State::default()),
            hull: v(crate::names::VAR_HULL),
            hull_max: v(crate::names::VAR_HULL_MAX),
            is_boss: v(crate::names::VAR_IS_BOSS),
            object_name: ctx.builtin("object_get_name").ok(),
            check_destroy: ctx.script(CHECK_DESTROY).ok(),
            exists: ctx.builtin("instance_exists").ok(),
            is_ancestor: ctx.builtin("object_is_ancestor").ok(),
            destroy: ctx.builtin("instance_destroy").ok(),
            asset: ctx.builtin("asset_get_index").ok(),
            solid: AtomicU32::new(u32::MAX),
            player_side: OnceLock::new(),
            host_deaths: AtomicU32::new(0),
            set_up_guards: AtomicU32::new(0),
            fx: effects::FxHandles::new(ctx),
        }
    }

    /// Client: a copy starts dying the host's death; until
    /// [`Self::end_host_death`] every bracketed hull change is the host's.
    pub fn begin_host_death(&self) {
        self.host_deaths.fetch_add(1, Ordering::Relaxed);
    }

    /// See [`Self::begin_host_death`].
    pub fn end_host_death(&self) {
        let _ = self
            .host_deaths
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
    }

    /// The switches.
    #[must_use]
    pub fn settings(&self) -> &DamageSettings {
        &self.settings
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        crate::game::lock_or_report(&self.st, "damage")
    }

    /// The shared world's role this frame (`ROLE_*`).
    pub fn set_role(&self, role: u8, me: PeerId) {
        let old = self.role.swap(role, Ordering::Relaxed);
        let mut st = self.lock();
        st.me = Some(me);
        if old != role {
            st.client.clear();
            st.host.clear();
            st.copies.clear();
            self.sync_set_up(&st);
        }
    }

    fn role(&self) -> u8 {
        self.role.load(Ordering::Relaxed)
    }

    /// The player-side rule (the mirror's), set once at start.
    pub fn set_player_side(&self, f: PlayerSide) {
        let _ = self.player_side.set(f);
    }

    fn sharing(&self) -> bool {
        self.role() != ROLE_OFF
    }

    fn auditing(&self) -> bool {
        self.settings.audit && self.role() == ROLE_CLIENT
    }

    fn object(&self, call: &Call<'_>, slot: &AtomicU32, name: &str) -> Option<u32> {
        let v = slot.load(Ordering::Relaxed);
        if v != u32::MAX {
            return Some(v);
        }
        let i = self
            .asset
            .and_then(|b| call.call_builtin(b, &[Value::from(name)]).ok())
            .and_then(|v| crate::world::classify::object_index(&v))?;
        slot.store(i, Ordering::Relaxed);
        Some(i)
    }

    fn exists(&self, call: &Call<'_>, id: &Value) -> bool {
        self.exists
            .and_then(|b| call.call_builtin(b, std::slice::from_ref(id)).ok())
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Whether `inst` is an `oSolid`, asked of the game once an object.
    fn is_solid(&self, call: &Call<'_>, inst: &Instance<'_>) -> bool {
        let (Some(solid), Some(b)) = (self.object(call, &self.solid, SOLID), self.is_ancestor)
        else {
            return false;
        };
        let Some(o) = inst
            .builtin_value("object_index")
            .ok()
            .as_ref()
            .and_then(crate::world::classify::object_index)
        else {
            return false;
        };
        if o == solid {
            return true;
        }
        if let Some(&known) = self.lock().solids.get(&o) {
            return known;
        }
        let is = call
            .call_builtin(b, &[Value::object(o), Value::object(solid)])
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.lock().solids.insert(o, is);
        is
    }

    /// The call's own `self` and `other` that are `oSolid`s with a hull
    /// ([`Scope::Own`]).
    fn read_own(&self, call: &Call<'_>) -> Hulls {
        let mut out = [None, None];
        let Some(hull) = self.hull else {
            return Hulls::Own(out);
        };
        let me = call.instance();
        let other = call
            .other()
            .filter(|o| me.as_ref().map(Instance::key) != Some(o.key()));
        for (slot, inst) in out.iter_mut().zip([me, other]) {
            let Some(inst) = inst else { continue };
            // The hull first: most instances that are not enemies have none.
            if let Some(h) = inst.get_f64(hull)
                && self.is_solid(call, &inst)
            {
                *slot = Some((inst.key(), h));
            }
        }
        Hulls::Own(out)
    }

    /// One end's read by `scope`: the hulls and, with `fx`, each copy's status
    /// variables.
    fn read(
        &self,
        call: &Call<'_>,
        scope: Scope,
        fx: bool,
    ) -> (Hulls, HashMap<usize, super::status_cause::Vals>) {
        match scope {
            Scope::Own => (self.read_own(call), HashMap::new()),
            Scope::All => {
                let (hulls, vals) = self.sweep(call, fx);
                (Hulls::All(hulls), vals)
            }
        }
    }

    /// Hull of every `oSolid` and, with `fx`, each copy's status variables.
    fn sweep(
        &self,
        call: &Call<'_>,
        fx: bool,
    ) -> (
        HashMap<usize, f64>,
        HashMap<usize, super::status_cause::Vals>,
    ) {
        let mut out = HashMap::new();
        let mut vals = HashMap::new();
        let (Some(solid), Some(hull)) = (self.object(call, &self.solid, SOLID), self.hull) else {
            return (out, vals);
        };
        let copies: std::collections::HashSet<usize> = if fx {
            self.lock().copies.keys().copied().collect()
        } else {
            std::collections::HashSet::new()
        };
        let _ = call.with(&Value::object(solid), |inst, _| {
            let key = inst.key();
            if let Some(h) = inst.get_f64(hull) {
                out.insert(key, h);
            }
            if copies.contains(&key) {
                vals.insert(key, self.fx.vals(&inst));
            }
        });
        (out, vals)
    }

    /// Host messages before the client world sees them.
    pub fn client_messages(&self, inbox: &[Message]) {
        let Some(me) = self.lock().me else { return };
        self.client_status_messages(me, inbox);
        let mut st = self.lock();
        for m in inbox {
            st.client.on_message(me, m);
            match m {
                Message::Despawn { net_id, cause } => {
                    let frame = st.frame;
                    st.host_gone.insert(*net_id, frame);
                    if let Some((at, d, parts, object)) = st.gone_watch.remove(net_id) {
                        st.gone_after[0] += d;
                        st.audit.gone_was_overkill(&parts, object);
                        let lag = st.frame.saturating_sub(at);
                        log_limited!(
                            log::Level::Info,
                            "damage-gone-despawn",
                            "shared damage: gone damage {d:.1} on {net_id}: the host's despawn ({cause:?}) came {lag} frames after it left here"
                        );
                    }
                }
                Message::EnemySpawn(s) => {
                    st.host_gone.remove(&s.net_id);
                    if let Some((at, d, _, _)) = st.gone_watch.remove(&s.net_id) {
                        st.gone_after[1] += d;
                        let lag = st.frame.saturating_sub(at);
                        log_limited!(
                            log::Level::Info,
                            "damage-gone-sent-again",
                            "shared damage: gone damage {d:.1} on {}: the host sent the enemy again {lag} frames after it left here (lost)",
                            s.net_id
                        );
                    }
                }
                _ => {}
            }
        }
    }

    /// A copy's tick (End Step, before the world writes). `now_hull` was
    /// read from the copy; `host_hull` is the host's. `None` when sharing
    /// is off (the world writes the host's hull).
    pub fn client_tick(
        &self,
        net_id: NetId,
        key: usize,
        _object: Option<u32>,
        host_hull: f32,
        now_hull: Option<f32>,
    ) -> Option<TickOut> {
        let mut st = self.lock();
        // Only what a player-side context took off is measured.
        let written = st.client.written(net_id);
        let raw = written
            .zip(now_hull)
            .map_or(0.0, |(w, h)| f64::from(w - h).max(0.0));
        let counted = st.causes.take_counted(key, raw);
        let measured_now = match (written, now_hull) {
            (Some(w), Some(_)) if raw > counted + 1e-3 => Some(w - counted as f32),
            _ => now_hull,
        };
        let out = st.client.tick(net_id, key, host_hull, measured_now);
        st.copies.insert(key, net_id);
        if self.auditing() {
            // The audit counts above 0: the drop down to 0 at most.
            let drop = match (written, measured_now) {
                (Some(w), Some(h)) if out.drop > 0.0 => (w.max(0.0) - h.max(0.0)).max(0.0),
                _ => out.drop,
            };
            let _ = st.audit.measure(key, f64::from(drop), out.overkill);
        }
        Some(out)
    }

    /// The world created a copy of `net_id` (instance `key`) and wrote
    /// `hull` to it: the measurement's first baseline, so damage before its
    /// first tick counts.
    pub fn spawned(&self, net_id: NetId, key: usize, hull: f32) {
        let auditing = self.auditing();
        let mut st = self.lock();
        st.client.baseline(net_id, hull);
        st.copies.insert(key, net_id);
        // Hull changes from the copy's creation and set-up are replaced by
        // the host's hull.
        if auditing {
            let _ = st.audit.flush(key, Flush::BeforeState);
        }
        // A copy sent again (after a refused kill) may die again.
        st.obs.destroyed_by_net.remove(&net_id);
    }

    /// The world wrote `new` over `old` on `key` (not a game cause: the cause
    /// rule and the audit take it out).
    pub fn own_write(&self, key: usize, old: Option<f64>, new: f64) {
        if self.role() != ROLE_CLIENT {
            return;
        }
        let Some(o) = old else { return };
        let mut st = self.lock();
        st.causes.own_write(key, new - o);
        if self.auditing() {
            st.audit.own_write(key, o, new);
        }
    }

    /// Client: copies the local player's corrosion reached by a spread (no
    /// hull change marks them): their status ticks are the player's.
    pub fn mark_touched(&self, keys: &[usize]) {
        if self.role() != ROLE_CLIENT || keys.is_empty() {
            return;
        }
        let mut st = self.lock();
        for &k in keys {
            st.causes.touch(k);
        }
    }

    /// Whether the copy at `key` is dying here (its death path runs).
    #[must_use]
    pub fn is_dying(&self, key: usize) -> bool {
        self.role() == ROLE_CLIENT && self.lock().client.is_dying(key)
    }

    /// [`Self::is_dying`] without waiting (sounds, `crate::sound`): `false`
    /// while the damage lock is held (a sound inside a game call the damage
    /// code makes, which would otherwise wait on itself).
    #[must_use]
    pub fn dying_now(&self, key: usize) -> bool {
        self.role() == ROLE_CLIENT && self.st.try_lock().is_ok_and(|s| s.client.is_dying(key))
    }

    /// Host, sounds (`crate::sound`): a peer's claim on `net_id` is
    /// confirmed and still open ([`HostDamage::confirmed_claim`]), without
    /// waiting (`false` while the damage lock is held).
    #[must_use]
    pub fn claimed_now(&self, net_id: NetId) -> bool {
        self.claimant_now(net_id).is_some()
    }

    /// Host: the peer whose claim on `net_id` is confirmed and still open
    /// (its game predicted the death and played it: sounds, Rupture), as
    /// [`Self::claimed_now`]; `None` while the damage lock is held.
    #[must_use]
    pub fn claimant_now(&self, net_id: NetId) -> Option<PeerId> {
        if self.role() != ROLE_HOST {
            return None;
        }
        self.st
            .try_lock()
            .ok()
            .and_then(|s| s.host.confirmed_claim(net_id))
    }

    /// Client: net ids whose kill claim is still open (the copy died here
    /// and may be sent again after a refusal).
    #[must_use]
    pub fn open_claims(&self) -> Vec<NetId> {
        if self.role() != ROLE_CLIENT {
            return Vec::new();
        }
        self.lock().client.open_claims()
    }

    /// Client: enemies whose copy must not be made now (kills claimed here
    /// before a resync that sent the enemy again; see
    /// [`super::ClientDamage::held_spawns`]).
    #[must_use]
    pub fn held_spawns(&self) -> Vec<NetId> {
        if self.role() != ROLE_CLIENT {
            return Vec::new();
        }
        self.lock().client.held_spawns()
    }

    /// A copy the host despawned that is still here [`super::GHOST_FRAMES`]
    /// later: `checkDestroy` as the enemy, then `instance_destroy` if needed.
    pub fn remove_ghost(&self, call: &Call<'_>, me: &Instance<'_>, net_id: NetId) {
        let Ok(id) = me.builtin_value("id") else {
            return;
        };
        if let Some(s) = self.check_destroy
            && let Err(e) = me.call_script(s, &[])
        {
            warn_once(
                "damage-ghost",
                &format!("shared damage: removing a despawned copy: {e}"),
            );
        }
        if self.exists(call, &id)
            && let Some(b) = self.destroy
        {
            let _ = me.call_builtin(b, &[id.clone(), Value::Bool(true)]);
        }
        if !self.exists(call, &id) {
            self.left(me.key(), Some(net_id));
            info_once(
                "damage-ghost-removed",
                "shared damage: a copy the host despawned was still here after the ghost bound; removed",
            );
        }
    }

    /// After an instance's Destroy event on the client: a copy dying here
    /// (a kill this game made) has died here, whichever death path ended it
    /// (`checkDestroy*`, a Step of its own that destroys it on
    /// `hull <= 0`). The shape, not the path's name: every death path ends
    /// in the event (`EVENT_DESTROY`).
    pub fn after_destroy_event(&self, key: usize) {
        if self.role() != ROLE_CLIENT {
            return;
        }
        let Some(net_id) = self.lock().client.dying_net_id(key) else {
            return;
        };
        self.left(key, Some(net_id));
    }

    /// A copy left the game here (`net_id` when known); closes its audit
    /// window before its address can be reused.
    fn left(&self, key: usize, net_id: Option<NetId>) {
        let mut st = self.lock();
        let net_id = net_id.or_else(|| st.copies.get(&key).copied());
        let dying = st.client.is_dying(key);
        let host_gone = net_id.is_some_and(|n| st.host_gone.contains_key(&n));
        // The old instance of a refused claim's copy.
        let refused = net_id.is_some_and(|n| st.client.refused_lately(n));
        if let Some(n) = net_id {
            st.client.gone(n);
        }
        if self.auditing() {
            let how = if dying || host_gone || refused {
                Flush::AfterKill
            } else {
                Flush::Gone
            };
            let (parts, object) = st.audit.flush(key, how);
            let d: f64 = parts.iter().map(|p| p.1).sum();
            if how == Flush::Gone
                && d > 0.0
                && let Some(n) = net_id
            {
                let frame = st.frame;
                st.gone_watch.insert(n, (frame, d, parts, object));
                if st.gone_logged < 20 {
                    st.gone_logged += 1;
                    log::info!(
                        "shared damage: {d:.1} damage on copy {n} counted gone: it left here before its measurement and before the host's word"
                    );
                }
            }
        }
        st.causes.forget(key);
        st.status_causes.forget(key);
        st.copies.remove(&key);
    }

    /// The world removes the copy at `key` now (the host's despawn).
    pub fn copy_removed(&self, key: usize) {
        self.left(key, None);
    }

    /// Copies the world found gone at the start of a frame.
    pub fn client_gone(&self, ids: &[NetId]) {
        let keys: Vec<(usize, NetId)> = {
            let st = self.lock();
            st.copies
                .iter()
                .filter(|(_, n)| ids.contains(n))
                .map(|(&k, &n)| (k, n))
                .collect()
        };
        for (k, n) in keys {
            self.left(k, Some(n));
        }
        let mut st = self.lock();
        for &n in ids {
            st.client.gone(n);
        }
    }

    /// Instances the world must classify for [`Self::client_frame`].
    #[must_use]
    pub fn keys_to_classify(&self) -> Vec<usize> {
        let st = self.lock();
        let mut keys = st.audit.pending_keys();
        keys.extend(st.copies.keys().copied());
        keys
    }

    /// End of the client's run tick: the reports to send. `frozen`: the
    /// claims' answer clock and the copies' timers do not age.
    pub fn client_frame(&self, classify: &dyn Fn(usize) -> Seen, frozen: bool) -> Vec<Message> {
        let mut st = self.lock();
        st.frame += 1;
        let frame = st.frame;
        st.causes.begin_frame(frame);
        st.status_causes.begin_frame();
        st.audit.begin_frame();
        if !frozen {
            for n in st.client.begin_frame() {
                log_limited!(
                    log::Level::Info,
                    "damage-claim-unanswered",
                    "shared damage: claim on {n} unanswered by the host; given up"
                );
            }
        }
        if self.auditing() {
            for key in st.audit.pending_keys() {
                let how = match classify(key) {
                    Seen::Copy => continue,
                    Seen::Part => Flush::Part,
                    Seen::Other => match st.copies.get(&key) {
                        Some(n) if st.host_gone.contains_key(n) || st.client.refused_lately(*n) => {
                            Flush::AfterKill
                        }
                        Some(_) => Flush::Gone,
                        None => Flush::Local,
                    },
                };
                st.audit.flush(key, how);
            }
        }
        st.copies.retain(|&k, _| classify(k) == Seen::Copy);
        let live: std::collections::HashSet<NetId> = st.copies.values().copied().collect();
        st.host_gone
            .retain(|n, at| super::host_gone_kept(live.contains(n), *at, frame));
        let Some(me) = st.me else {
            return Vec::new();
        };
        let mut out = st.client.take_reports(me);
        drop(st);
        out.extend(self.client_status_reports(me));
        out
    }

    /// A report's entries: to apply now, held back (enemy deactivated), and the
    /// tracked ids.
    fn sort_entries(
        &self,
        call: &Call<'_>,
        r: &DamageReport,
        lookup: &dyn Fn(NetId) -> Option<(Value, f32, u16)>,
    ) -> (Vec<DamageEntry>, Vec<DamageEntry>, Vec<NetId>) {
        let (mut now, mut later, mut tracked) = (Vec::new(), Vec::new(), Vec::new());
        for e in &r.entries {
            match lookup(e.net_id) {
                None => now.push(*e),
                Some((id, _, _)) if self.exists(call, &id) => {
                    tracked.push(e.net_id);
                    now.push(*e);
                }
                Some(_) => later.push(*e),
            }
        }
        (now, later, tracked)
    }

    /// Apply peers' reports to the real enemies (`lookup`: a net id's
    /// instance id, max hull and object). Returns (killers, net ids to send
    /// again, messages, entries held back for a deactivated enemy).
    pub fn host_apply(
        &self,
        call: &Call<'_>,
        reports: &[DamageReport],
        lookup: &dyn Fn(NetId) -> Option<(Value, f32, u16)>,
    ) -> (Vec<Killer>, Vec<NetId>, Vec<Message>, Vec<DamageReport>) {
        let (mut killers, mut again, mut out, mut held) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        if !self.sharing() || self.role() != ROLE_HOST {
            return (killers, again, out, held);
        }
        for r in reports {
            let (now, later, tracked) = self.sort_entries(call, r, lookup);
            if !later.is_empty() {
                held.push(DamageReport {
                    by: r.by,
                    entries: later,
                });
            }
            if now.is_empty() {
                continue;
            }
            let r = &DamageReport {
                by: r.by,
                entries: now,
            };
            // An enemy the world no longer tracks opens no account.
            let applies = self.lock().host.on_report_of(r, &|n| tracked.contains(&n));
            for a in applies {
                let target = lookup(a.net_id);
                let mut read = None;
                if let Some((id, _, _)) = &target
                    && self.exists(call, id)
                    && let Some(hv) = self.hull
                {
                    let delta = f64::from(a.delta);
                    let _ = call.with(id, |inst, _| {
                        if let Some(before) = inst.get_f64(hv) {
                            if delta > 0.0 {
                                let _ = inst.set_f64(hv, before - delta);
                            }
                            read = inst.get_f64(hv).map(|after| (before, after));
                        }
                    });
                }
                let hull_max = target.as_ref().map_or(0.0, |t| t.1);
                let object = target.as_ref().map_or(0, |t| t.2);
                let honoured = self.write_off(call, &a, target.as_ref(), &mut read);
                let after = read.map(|r| r.1);
                let set_up = {
                    let mut st = self.lock();
                    if DamageSettings::kill_fx_on() {
                        st.kills.claimed(a.net_id, a.claim);
                    }
                    st.host.applied(&a, read, hull_max, object);
                    if let Some(h) = after.filter(|h| *h <= 0.0) {
                        killers.push((a.net_id, a.by, h as f32));
                    }
                    if let Some(h) = honoured {
                        let name = st
                            .heal_types
                            .get(&u32::from(object))
                            .map_or("?", String::as_str);
                        log::info!(
                            "shared damage: claim on {} honoured past a repair: {name} (object {object}, max {hull_max:.1}) hull left {:.4}, repairs within one round trip ({} frames) {} (+{:.1}), written to 0",
                            a.net_id,
                            h.rest,
                            h.window,
                            h.repairs,
                            h.repaired
                        );
                    }
                    let verdict = (a.claim > 0).then(|| st.host.judge(&a, after));
                    if verdict == Some(Verdict::Refuse) {
                        log_refusal(&st, &a, after.unwrap_or(0.0), object, hull_max);
                        again.push(a.net_id);
                        out.push(Message::KillRefused {
                            net_id: a.net_id,
                            peer: a.by,
                            hull: after.unwrap_or(0.0) as f32,
                            claim: a.claim,
                        });
                    }
                    after.filter(|_| {
                        verdict == Some(Verdict::Confirm) && st.host.in_set_up(a.net_id)
                    })
                };
                if let (Some(left), Some((id, _, _))) = (set_up, &target) {
                    self.guard_set_up(call, a.net_id, id, left);
                }
            }
        }
        (killers, again, out, held)
    }

    /// The set-up rule: guards `net_id` (instance `id`), left at `left`, unless
    /// it is a boss.
    fn guard_set_up(&self, call: &Call<'_>, net_id: NetId, id: &Value, left: f64) {
        let mut at = None;
        let _ = call.with(id, |inst, _| {
            let boss = self
                .is_boss
                .and_then(|v| inst.get_f64(v))
                .is_some_and(|b| b > 0.5);
            if !boss && let Some(stamp) = inst_id(&inst) {
                at = Some(InstKey {
                    addr: inst.key(),
                    stamp,
                });
            }
        });
        if let Some(at) = at {
            let mut st = self.lock();
            st.host.guard(net_id, at, left);
            self.sync_set_up(&st);
        }
    }

    /// The hooks' quick test of the set-up rule: how many guards are open.
    fn sync_set_up(&self, st: &State) {
        let n = u32::try_from(st.host.guards()).unwrap_or(u32::MAX);
        self.set_up_guards.store(n, Ordering::Relaxed);
    }

    /// A claim short only by what carrying the hull lost, or by no more than
    /// repairs the claimer could not have seen: the kill stands
    /// ([`HostDamage::carried_short`], [`HostDamage::honour`]). Writes the
    /// enemy's hull to 0 and `read` to what the game then holds. Returns the
    /// honour, for its log line.
    fn write_off(
        &self,
        call: &Call<'_>,
        a: &super::Apply,
        target: Option<&(Value, f32, u16)>,
        read: &mut Option<(f64, f64)>,
    ) -> Option<super::Honour> {
        let (Some((before, after)), Some((id, hull_max, _)), Some(hv)) = (*read, target, self.hull)
        else {
            return None;
        };
        let mut honoured = None;
        let written = {
            let mut st = self.lock();
            st.host.carried_short(a, after, *hull_max) || {
                let window = super::honour_window(st.rtts.get(&a.by).copied());
                honoured = st.host.honour(a, after, *hull_max, window);
                honoured.is_some()
            }
        };
        if written {
            let _ = call.with(id, |inst, _| {
                let _ = inst.set_f64(hv, 0.0);
            });
            *read = Some((before, 0.0));
        }
        honoured
    }

    /// Host: each partner's measured round trip this frame (the link's
    /// smoothed RTT; a peer missing or at zero has no measure).
    pub fn set_rtts(&self, rtts: &[(PeerId, std::time::Duration)]) {
        let mut st = self.lock();
        st.rtts.clear();
        st.rtts.extend(rtts.iter().copied());
    }

    /// The host's acks this frame, and its stuck-at-0 watch.
    /// `running`: the world runs (the stuck watch counts running frames).
    pub fn host_acks(&self, hull_of: &dyn Fn(NetId) -> Option<f32>, running: bool) -> Vec<Message> {
        if !self.sharing() || self.role() != ROLE_HOST {
            return Vec::new();
        }
        let mut out = {
            let mut st = self.lock();
            if running {
                st.kills.frame();
            }
            let acks = st.host.acks(hull_of, running);
            self.sync_set_up(&st);
            acks
        };
        out.extend(self.host_status_acks());
        out
    }

    /// The claim rule's bound: confirmed claims whose enemy still lives
    /// [`super::REFUSE_AFTER_FRAMES`] after are refused now (`hull_of`: the
    /// enemy's hull at its last tick). Returns (net ids to send again,
    /// messages).
    pub fn host_overdue(
        &self,
        hull_of: &dyn Fn(NetId) -> Option<f32>,
    ) -> (Vec<NetId>, Vec<Message>) {
        if !self.sharing() || self.role() != ROLE_HOST {
            return (Vec::new(), Vec::new());
        }
        let late = {
            let mut st = self.lock();
            let late = st.host.overdue(hull_of);
            self.sync_set_up(&st);
            late
        };
        let mut again = Vec::new();
        let mut out = Vec::new();
        for (net_id, peer, hull, claim) in late {
            log_limited!(
                log::Level::Info,
                "damage-claim-refused",
                "shared damage: claim on {net_id} by {peer:?} refused: still alive at hull {hull:.1} after the bound"
            );
            again.push(net_id);
            out.push(Message::KillRefused {
                net_id,
                peer,
                hull,
                claim,
            });
        }
        (again, out)
    }

    /// The host world's outgoing messages: despawns close accounts.
    pub fn host_sent(&self, msgs: &[Message], me: PeerId) {
        if !self.sharing() || self.role() != ROLE_HOST {
            return;
        }
        let mut st = self.lock();
        for m in msgs {
            if let Message::Despawn { net_id, cause } = m {
                let (killed, by_peer) = match cause {
                    DespawnCause::Killed { by } => (true, by.is_some_and(|p| p != me)),
                    DespawnCause::Removed | DespawnCause::Destroyed => (false, false),
                };
                st.host.gone(*net_id, killed, by_peer);
                if killed {
                    st.kills.died(*net_id, by_peer);
                } else {
                    st.kills.gone(*net_id);
                }
                st.status_led.forget(*net_id);
            }
        }
        self.sync_set_up(&st);
    }

    /// A host enemy's tick (stuck-at-0 watch; key for the death count).
    pub fn host_watch(&self, key: usize, net_id: NetId, hull: f32) {
        if self.sharing() && self.role() == ROLE_HOST {
            let mut st = self.lock();
            st.copies.insert(key, net_id);
            if let Some(s) = st.host.watch(net_id, hull) {
                log_limited!(
                    log::Level::Info,
                    "damage-stuck",
                    "shared damage: stuck: {} (object {}) at hull {:.1} for {HOST_STUCK_FRAMES} running frames after a peer's damage took it to 0 (peer damage applied {:.1})",
                    s.net_id,
                    s.object,
                    s.hull,
                    s.applied
                );
            }
        }
    }

    /// `enemyDestroyed` (an enemy's Destroy event): a second one for a net id
    /// is logged.
    fn on_destroyed(&self, call: &Call<'_>) {
        if !self.sharing() {
            return;
        }
        let Some(me) = call.instance() else { return };
        let key = me.key();
        let host = self.role() == ROLE_HOST;
        let mut st = self.lock();
        st.obs.destroyed += 1;
        let net = st.copies.get(&key).copied();
        if host {
            st.destroying.push(key);
        }
        if let Some(n) = net {
            let now = std::time::Instant::now();
            let fresh = |at: std::time::Instant| now.duration_since(at) < DESTROYED_TWICE_WINDOW;
            if st.obs.destroyed.is_multiple_of(1024) {
                st.obs.destroyed_by_net.retain(|_, (_, at)| fresh(*at));
            }
            let c = st.obs.destroyed_by_net.entry(n).or_insert((0, now));
            if !fresh(c.1) {
                *c = (0, now);
            }
            c.0 += 1;
            if c.0 == 2 {
                log_limited!(
                    log::Level::Info,
                    "damage-destroyed-twice",
                    "shared damage: enemy {n} destroyed a second time (instance {key:#x})"
                );
            }
        }
    }

    /// After `enemyDestroyed` (host): the address no longer names that enemy.
    fn after_destroyed(&self) {
        let mut st = self.lock();
        if let Some(key) = st.destroying.pop() {
            st.copies.remove(&key);
        }
    }

    /// `recordHealing` (host): a repair on a shared enemy, for the honour
    /// rule ([`HostDamage::repaired`]).
    fn on_heal(&self, call: &Call<'_>) {
        if self.role() != ROLE_HOST {
            return;
        }
        let Some(me) = call.instance() else { return };
        let Some(amount) = call.arg_value(0).and_then(|v| v.as_f64()) else {
            return;
        };
        let Some(net) = self.lock().copies.get(&me.key()).copied() else {
            return;
        };
        let hull_max = self.hull_max.and_then(|v| me.get_f64(v)).unwrap_or(0.0);
        let boss = self
            .is_boss
            .and_then(|v| me.get_f64(v))
            .is_some_and(|b| b > 0.5);
        let object = crate::world::classify::object_index(
            &me.builtin_value("object_index").unwrap_or(Value::Undefined),
        );
        // A boss is never counted, by its own `isBoss`; its parts that do not
        // carry it count as any enemy. No object: never counted.
        let Some(o) = object else {
            self.lock().host.repaired(net, amount, hull_max, true);
            return;
        };
        if !self.lock().heal_types.contains_key(&o) {
            let name = self
                .object_name
                .and_then(|b| call.call_builtin(b, &[f64::from(o).into()]).ok())
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            self.lock().heal_types.insert(o, name);
        }
        self.lock().host.repaired(net, amount, hull_max, boss);
    }

    /// The context of a bracketed call (see [`super::cause`]).
    fn context(&self, call: &Call<'_>, status: bool) -> Ctx {
        if self.host_deaths.load(Ordering::Relaxed) > 0 {
            return Ctx::Host;
        }
        let side = self.player_side.get();
        let me = call.instance();
        let other = call.other();
        let player = |i: &Option<Instance<'_>>| match (side, i) {
            (Some(f), Some(i)) => (f.0)(call, i),
            _ => false,
        };
        if player(&me) || player(&other) {
            return Ctx::Player;
        }
        let Some(key) = me.as_ref().map(Instance::key) else {
            return Ctx::Host;
        };
        let st = self.lock();
        if !st.copies.contains_key(&key) && st.causes.hit_lately(key) {
            return Ctx::Chained;
        }
        if status && st.causes.touched(key) {
            return Ctx::Status;
        }
        Ctx::Host
    }

    /// Before a hull writer: the joining side's bracket, or on the host the
    /// set-up rule's read.
    fn around_before(&self, call: &Call<'_>, src: u16, status: bool) -> Option<Around> {
        match self.role() {
            ROLE_CLIENT => Some(Around::Bracket(self.bracket_before(call, src, status))),
            ROLE_HOST => self.set_up_before(call).map(Around::SetUp),
            _ => None,
        }
    }

    fn around_after(&self, call: &Call<'_>, src: u16, around: Option<Around>) {
        match around {
            Some(Around::Bracket(b)) => self.bracket_after(call, src, &b),
            Some(Around::SetUp(read)) => self.set_up_after(call, &read),
            None => {}
        }
    }

    /// Host: the call's own guarded instances with their hull now (none while
    /// no guard is open).
    fn set_up_before(&self, call: &Call<'_>) -> Option<Vec<SetUpRead>> {
        if self.set_up_guards.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let hv = self.hull?;
        let st = self.lock();
        let read: Vec<SetUpRead> = [call.instance(), call.other()]
            .iter()
            .flatten()
            .filter_map(|i| {
                let net = st.host.guarded_at(i.key(), || inst_id(i))?;
                Some((i.key(), net, i.get_f64(hv)?))
            })
            .collect();
        (!read.is_empty()).then_some(read)
    }

    /// Host: writes back a guarded enemy's hull that its own code raised over a
    /// confirmed kill.
    fn set_up_after(&self, call: &Call<'_>, read: &[SetUpRead]) {
        let Some(hv) = self.hull else { return };
        for inst in [call.instance(), call.other()].into_iter().flatten() {
            let Some(&(_, net, before)) = read.iter().find(|(k, _, _)| *k == inst.key()) else {
                continue;
            };
            let Some(now) = inst.get_f64(hv) else {
                continue;
            };
            let back = self.lock().host.written_over(net, before, now);
            if let Some(h) = back {
                let _ = inst.set_f64(hv, h);
                log_limited!(
                    log::Level::Info,
                    "damage-set-up-kept",
                    "shared damage: claim on {net} kept past the enemy's set-up: its own code raised its hull from {before:.1} to {now:.1}; written back"
                );
            }
        }
    }

    fn bracket_before(&self, call: &Call<'_>, src: u16, status: bool) -> Bracket {
        let ctx = self.context(call, status);
        let fx = DamageSettings::status_on();
        // The status channel and a game without the ancestry builtin read
        // everything.
        let scope = if fx || self.is_ancestor.is_none() {
            Scope::All
        } else {
            self.lock().scopes.scope(src)
        };
        let (before, before_fx) = self.read(call, scope, fx);
        let audited = self.auditing();
        let witness = (audited && scope == Scope::Own).then(|| self.sweep(call, false).0);
        let mut st = self.lock();
        st.causes.enter();
        if fx {
            st.status_causes.enter();
        }
        if audited {
            st.audit.enter();
        }
        Bracket {
            before,
            witness,
            before_fx,
            ctx,
            audited,
        }
    }

    fn bracket_after(&self, call: &Call<'_>, src: u16, b: &Bracket) {
        let fx = DamageSettings::status_on();
        let scope = b.before.scope();
        let (mut after, after_fx) = self.read(call, scope, fx);
        // An own instance that ended inside the call is left out, as a full
        // read leaves it out.
        if scope == Scope::Own {
            self.drop_gone(call, &b.before, &mut after, b.audited);
        }
        let seen = b.witness.as_ref().map(|_| self.sweep(call, false).0);
        let restore = {
            let mut st = self.lock();
            let st = &mut *st;
            if fx {
                st.status_causes.leave(src, b.ctx, &b.before_fx, &after_fx);
            }
            let copies = &st.copies;
            if let (Some(was), Some(now)) = (&b.witness, &seen) {
                st.causes.witness(src, b.ctx, &b.before, was, now, &|k| {
                    copies.contains_key(&k)
                });
            }
            st.causes
                .leave(src, b.ctx, &b.before, &after, &|k| copies.contains_key(&k))
        };
        if !restore.is_empty() {
            self.put_back(call, scope, &restore);
            for (k, h) in restore {
                after.set(k, h);
            }
        }
        if !b.audited {
            return;
        }
        let changed = self.lock().audit.leave(src, &b.before, &after);
        if changed.is_empty() {
            return;
        }
        let Some(solid) = self.object(call, &self.solid, SOLID) else {
            return;
        };
        let mut objs = Vec::new();
        let _ = call.with(&Value::object(solid), |inst, _| {
            if changed.contains(&inst.key())
                && let Some(o) = inst
                    .builtin_value("object_index")
                    .ok()
                    .as_ref()
                    .and_then(crate::world::classify::object_index)
            {
                objs.push((inst.key(), o));
            }
        });
        let mut st = self.lock();
        for (k, o) in objs {
            st.audit.set_object(k, o);
        }
    }

    /// Leaves out of `after` an own instance whose hull changed and that the
    /// game no longer has. With `every` an unchanged one is looked up too.
    #[allow(clippy::float_cmp)] // the same variable read twice: changed or not
    fn drop_gone(&self, call: &Call<'_>, before: &Hulls, after: &mut Hulls, every: bool) {
        let Hulls::Own(slots) = after else { return };
        for (slot, inst) in slots.iter_mut().zip([call.instance(), call.other()]) {
            let Some((key, now)) = *slot else { continue };
            if !every && before.get(key).is_none_or(|was| was == now) {
                continue;
            }
            let there = inst
                .filter(|i| i.key() == key)
                .and_then(|i| i.builtin_value("id").ok())
                .is_some_and(|id| self.exists(call, &id));
            if !there {
                *slot = None;
            }
        }
    }

    /// Put copies' hulls back (the host's causes, [`super::cause`]).
    fn put_back(&self, call: &Call<'_>, scope: Scope, hulls: &[(usize, f64)]) {
        let Some(hull) = self.hull else { return };
        if scope == Scope::Own {
            for inst in [call.instance(), call.other()].into_iter().flatten() {
                if let Some((_, h)) = hulls.iter().find(|(k, _)| *k == inst.key()) {
                    let _ = inst.set_f64(hull, *h);
                }
            }
            return;
        }
        let Some(solid) = self.object(call, &self.solid, SOLID) else {
            return;
        };
        let want: HashMap<usize, f64> = hulls.iter().copied().collect();
        let _ = call.with(&Value::object(solid), |inst, _| {
            if let Some(h) = want.get(&inst.key()) {
                let _ = inst.set_f64(hull, *h);
            }
        });
    }

    /// Every 600 frames: the audit table (with the audit on).
    pub fn log_line(&self, frame: u64) {
        if !frame.is_multiple_of(600) {
            return;
        }
        let mut st = self.lock();
        if self.role() == ROLE_CLIENT && self.settings.audit {
            // Gone damage the host has not spoken of in 600 frames.
            let now = st.frame;
            let stale: Vec<NetId> = st
                .gone_watch
                .iter()
                .filter(|(_, g)| now.saturating_sub(g.0) > 600)
                .map(|(n, _)| *n)
                .collect();
            for n in stale {
                if let Some((_, d, _, _)) = st.gone_watch.remove(&n) {
                    st.gone_after[2] += d;
                }
            }
            let [k, b, w] = st.gone_after;
            log::info!(
                "damage audit gone, what became of it: host killed after {k:.1} (moved to overkill), sent again (lost) {b:.1}, no word {w:.1}, open {:.1}",
                st.gone_watch.values().map(|g| g.1).sum::<f64>()
            );
            log::info!("{}", st.audit.line());
            let m = st.causes.missed();
            let mut by: Vec<(u16, u64)> = m.by_source.iter().map(|(s, n)| (*s, *n)).collect();
            by.sort_unstable_by_key(|(s, n)| (std::cmp::Reverse(*n), *s));
            let by: Vec<String> = by
                .iter()
                .map(|(s, n)| {
                    let name = AUDIT_SITES.get(usize::from(*s)).copied().unwrap_or("?");
                    format!("{name}={n}")
                })
                .collect();
            log::info!(
                "damage audit of the brackets' reads: {} brackets that read their call's own instances checked against a read of every enemy; changes they missed on copies {} ({:.1} hull; {} in a context that counts), on other instances {}; by source: [{}]",
                m.checked,
                m.changes,
                m.hull,
                m.counted,
                m.others,
                by.join(", ")
            );
            for l in st.audit.table() {
                log::info!("{l}");
            }
            for l in st.audit.by_object() {
                log::info!("{l}");
            }
        }
    }
}

/// Register the `enemyDestroyed` hook, the client's death watch (Destroy
/// events), the repair watch and the hull-write brackets. Returns how many
/// sites were hooked.
#[allow(clippy::many_single_char_names)] // hook closures: a, b per site
pub fn register(ctx: &ModContext, d: &Arc<DamageHooks>) -> usize {
    let mut n = 0;
    let mut ok = |name: &str, r: Result<(), ndml_sdk::Error>| match r {
        Ok(()) => n += 1,
        Err(e) => log::warn!("shared damage: {name}: {e}"),
    };
    let a = Arc::clone(d);
    ok(
        "Destroy events",
        ctx.observe_event(EVENT_DESTROY, 0, move |e| {
            if e.after
                && let Some(i) = e.instance()
            {
                a.after_destroy_event(i.key());
            }
        }),
    );
    let h = Arc::clone(d);
    ok(
        RECORD_HEALING,
        ctx.hook_before(RECORD_HEALING, move |call| h.on_heal(call)),
    );
    let (a, b) = (Arc::clone(d), Arc::clone(d));
    ok(
        ENEMY_DESTROYED,
        ctx.hook(
            ENEMY_DESTROYED,
            move |call| a.on_destroyed(call),
            move |_, ()| b.after_destroyed(),
        ),
    );
    // Every hull writer is bracketed for the cause rule.
    {
        let mut st = d.lock();
        for &name in AUDIT_SITES {
            let src = st.audit.register(name);
            if ELSEWHERE_SITES.contains(&name) {
                st.scopes.know(src);
            }
            let status = STATUS_SITES.contains(&name);
            let (a, b) = (Arc::clone(d), Arc::clone(d));
            match ctx.hook(
                name,
                move |call| a.around_before(call, src, status),
                move |call, before| b.around_after(call, src, before),
            ) {
                Ok(()) => n += 1,
                Err(e) => {
                    log::warn!("shared damage bracket: {name}: {e}");
                    // A protection: without it co-op runs are off.
                    crate::loadout_glue::note_failed(name);
                }
            }
        }
    }
    log::info!(
        "shared damage: on (audit {}, kill effects {}, status {}; {n} hook sites)",
        d.settings.audit,
        DamageSettings::kill_fx_on(),
        DamageSettings::status_on()
    );
    n
}
