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

//! The mirror's own drawing: a proxy whose object has Draw code is drawn by that code
//! (`event_perform_object`) with the variables it reads, sent by the owner.
//!
//! Owner: an observer on Draw learns which objects run Draw code; a trial runs it on scratch
//! painter instances to find the variables it needs (safe, or not); each send tick sends those
//! values ([`MirrorDraw`]). Viewer: the painter's Draw is hooked; proxies draw with the owner's
//! code when safe, else with `draw_self`; code that fails too often keeps the default draw for
//! the run ([`FAIL_LIMIT`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use ndml_net::Message;
use ndml_net::mirror::MirrorDraw;
use ndml_net::msg::{PeerId, StateValue};
use ndml_sdk::{Builtin, Call, ModContext, Value, Variable};

use super::MirrorHooks;
use crate::mirror::draw::{
    FAIL_LIMIT, FAIL_PER, Trial, Trying, missing_var, short, with_path_reads,
};
pub(super) use crate::mirror::draw::{OwnerDraw, ViewerDraw};
use crate::mirror::id_key;
use crate::world::state::{self, Reflect};

/// The proxies' object: only a Draw event, no parent, unused by game code.
pub const PAINTER: &str = "oAchiApproachGlow";
const PAINTER_DRAW: &str = "gml_Object_oAchiApproachGlow_Draw_0";
/// GML `ev_draw`.
const EV_DRAW: f64 = 8.0;
/// Variables one trial may add before giving up.
const TRIAL_VARS: usize = 24;
/// Trials per send tick.
const TRIALS_PER_TICK: usize = 2;
/// Trials per code object, each on another live instance; the variables are
/// the union of the clean trials.
const TRIALS_EACH: u32 = 3;
/// Send ticks between a code object's trials.
const TRIAL_SPACING: u32 = 15;
/// Send ticks after its first trial when a code object is settled anyway.
const TRIAL_SETTLE: u32 = 90;
/// Built-in variables a trial copies from its model (the default draw's).
const POSE: [&str; 9] = [
    "x",
    "y",
    "image_angle",
    "image_index",
    "image_xscale",
    "image_yscale",
    "image_alpha",
    "image_blend",
    "depth",
];

/// Builtins the drawing needs.
#[derive(Debug, Clone, Copy)]
pub(super) struct DrawH {
    perform: Option<Builtin>,
    draw_self: Option<Builtin>,
    reflect: Option<Reflect>,
    /// GPU state a Draw stopped by an error leaves behind is put back.
    get_state: Option<Builtin>,
    set_state: Option<Builtin>,
    map_destroy: Option<Builtin>,
    blendmode: Option<Builtin>,
    fog: Option<Builtin>,
    shader_reset: Option<Builtin>,
}

impl DrawH {
    pub(super) fn resolve(ctx: &ModContext) -> Self {
        Self {
            perform: ctx.builtin("event_perform_object").ok(),
            draw_self: ctx.builtin("draw_self").ok(),
            reflect: Reflect::resolve(ctx),
            get_state: ctx.builtin("gpu_get_state").ok(),
            set_state: ctx.builtin("gpu_set_state").ok(),
            map_destroy: ctx.builtin("ds_map_destroy").ok(),
            blendmode: ctx.builtin("gpu_set_blendmode").ok(),
            fog: ctx.builtin("gpu_set_fog").ok(),
            shader_reset: ctx.builtin("shader_reset").ok(),
        }
    }

    /// The GPU state (a `ds_map`), to put back with [`Self::restore`].
    fn save(&self, call: &Call<'_>) -> Option<Value> {
        call.call_builtin(self.get_state?, &[]).ok()
    }

    fn restore(&self, call: &Call<'_>, saved: Option<Value>) {
        let Some(map) = saved else { return };
        if let Some(s) = self.set_state {
            let _ = call.call_builtin(s, std::slice::from_ref(&map));
        }
        if let Some(d) = self.map_destroy {
            let _ = call.call_builtin(d, &[map]);
        }
    }

    /// After a Draw stopped by an error: normal blending, no fog, no shader.
    fn reset(&self, call: &Call<'_>) {
        if let Some(b) = self.blendmode {
            let _ = call.call_builtin(b, &[0.0.into()]);
        }
        if let Some(f) = self.fog {
            let _ = call.call_builtin(f, &[Value::Bool(false), 0.0.into(), 0.0.into(), 1.0.into()]);
        }
        if let Some(s) = self.shader_reset {
            let _ = call.call_builtin(s, &[]);
        }
    }
}

/// Draw code that reads another object's variables: code object, and the
/// (object, variable) pairs it reads. The owner sends those values.
pub(super) const FOREIGN_READS: &[(&str, &[(&str, &str)])] = &[
    ("oConstructAlly", &[("oPowers", "constructNearby")]),
    ("oConstructSwarm", &[("oPowers", "constructNearby")]),
    (
        "oConstructTurret",
        &[("oPowers", "constructNearby"), ("oPowers", "pointDefense")],
    ),
    (
        "oSanctuaryIndicator",
        &[
            ("oPowers", "sanctuaryColBG"),
            ("oPowers", "sanctuaryColBright"),
        ],
    ),
];

/// The observer's map, apart from the state lock (it runs inside events).
#[derive(Debug, Default)]
pub(super) struct Observed {
    pub(super) code_of: Mutex<HashMap<u32, u32>>,
}

/// The instance's own variables each code object's Draw reads on any path
/// (its `Draw_0`, the scripts it calls three deep, the ancestor's Draw an
/// `event_inherited` runs): every trial of that code keeps those, besides
/// what it finds. A trial sees only the path its instance takes. An entry
/// also covers the object's children without a Draw of their own.
pub(super) const PATH_READS: &[(&str, &[&str])] = &[
    ("oBoltThrowerSlice", &["blend"]),
    ("oBurstGrowDamaging", &["blend"]),
    ("oBurstGrowDynamic", &["blend"]),
    ("oBurstGrowPos", &["blend"]),
    ("oBurstQuick", &["blend"]),
    ("oBurstQuickNoDamage", &["blend"]),
    ("oBurstRetaliate", &["blendAdd"]),
    ("oChain", &["blend"]),
    ("oCharge", &["blend"]),
    ("oConstructAlly", &["col", "nearby"]),
    ("oConstructSwarm", &["col", "nearby", "rarity"]),
    ("oConstructTurret", &["col", "nearby"]),
    ("oEnemyAoEReflectedObjectClone", &["object_index_original"]),
    (
        "oEnemyBlastReflectedObjectClone",
        &["object_index_original"],
    ),
    (
        "oEnemyProjectileReflectedObjectClone",
        &["object_index_original"],
    ),
    ("oFlash", &["colorWhite"]),
    ("oFollowingGraphic", &["blend"]),
    ("oFollowingGraphicPulsating", &["blend"]),
    ("oFollowingGraphicPulsing", &["blend"]),
    (
        "oPlayerTrails",
        &[
            "DrawTriangleNode",
            "NodeCount",
            "TrailD",
            "TrailLength",
            "TrailT",
            "TrailTime",
            "TrailX",
            "TrailY",
            "trailAlpha0",
            "trailAlpha1",
            "trailColor0",
            "trailColor1",
            "trailSprite",
            "trailWidth0",
            "trailWidth1",
        ],
    ),
    ("oPlayerVisibility", &["blend"]),
    (
        "oRailTrail",
        &[
            "DrawTriangleNode",
            "NodeCount",
            "TrailD",
            "TrailLength",
            "TrailT",
            "TrailTime",
            "TrailX",
            "TrailY",
            "trailAlpha0",
            "trailAlpha1",
            "trailColor0",
            "trailColor1",
            "trailSprite",
            "trailWidth0",
            "trailWidth1",
        ],
    ),
    (
        "oRailgun",
        &[
            "DrawTriangleNode",
            "NodeCount",
            "TrailD",
            "TrailLength",
            "TrailT",
            "TrailTime",
            "TrailX",
            "TrailY",
        ],
    ),
    (
        "oRainbowEffect",
        &[
            "col",
            "flashAlpha",
            "flashAlpha2",
            "flashAlpha3",
            "flashScale",
            "flashScale2",
            "flashScale3",
            "flashScale4",
            "graphic",
        ],
    ),
    ("oSanctuaryIndicator", &["shieldSize"]),
    (
        "oSwordObject",
        &[
            "ColAdd",
            "ColMake",
            "ColMult",
            "ColSplit",
            "attackDone",
            "charging",
            "controllerFinishIdle",
            "controllerStartIdle",
            "debugColor",
            "debugPos",
            "firing",
            "getController",
            "goalX",
            "goalY",
            "hasSwapped",
            "leftSide",
            "mgmtSwordIndex",
            "powered",
            "recovering",
            "relativeToObjective",
            "startLeftSide",
        ],
    ),
    ("oSwordSpark", &["blend"]),
    (
        "oTrail",
        &[
            "DrawTriangleNode",
            "NodeCount",
            "TrailD",
            "TrailLength",
            "TrailT",
            "TrailTime",
            "TrailX",
            "TrailY",
            "trailAlpha0",
            "trailAlpha1",
            "trailColor0",
            "trailColor1",
            "trailSprite",
            "trailWidth0",
            "trailWidth1",
        ],
    ),
    (
        "oTrailRay",
        &[
            "DrawTriangleNode",
            "NodeCount",
            "TrailD",
            "TrailLength",
            "TrailT",
            "TrailTime",
            "TrailX",
            "TrailY",
            "trailAlpha0",
            "trailAlpha1",
            "trailColor0",
            "trailColor1",
            "trailWidth0",
            "trailWidth1",
        ],
    ),
    (
        "oUnlockable",
        &[
            "alpha",
            "col",
            "fade",
            "flashAlpha",
            "flashAlpha2",
            "flashAlpha3",
            "flashScale",
            "flashScale2",
            "flashScale3",
            "flashScale4",
            "graphic",
            "graphicBack",
            "hueCount",
            "scale",
            "textDesc",
            "textPosX",
            "textPosY",
            "useFullDesc",
        ],
    ),
    ("oVortex", &["blend"]),
    ("oVortexCharge", &["blend"]),
    ("oVortexTempest", &["blend"]),
    (
        "obj_Shockwave",
        &[
            "wave_additive",
            "wave_alpha",
            "wave_blend",
            "wave_max_radius",
            "wave_push",
            "wave_radius",
            "wave_segment",
            "wave_speed",
            "wave_surf",
            "wave_surf_h",
            "wave_surf_t",
            "wave_surf_w",
            "wave_update",
            "wave_vb_inside",
            "wave_vb_outside",
            "wave_view",
            "wave_width",
        ],
    ),
];

/// The slot of each [`PATH_READS`] variable the game has, by name, resolved at init.
/// The owner reads a plain value straight from the instance's slot, with no game
/// call.
pub(super) fn path_slots(ctx: &ModContext) -> HashMap<&'static str, Variable> {
    PATH_READS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .filter_map(|n| ctx.variable(n).ok().map(|v| (n, v)))
        .collect()
}

impl MirrorHooks {
    /// The Draw observer (owner) and the painter's Draw hook (viewer).
    pub(super) fn register_draw(ctx: &ModContext, me: &Arc<Self>) {
        let m = Arc::clone(me);
        let r = ctx.observe_event(8, 0, move |e| {
            if e.after {
                return;
            }
            let (Ok(o), Ok(c)) = (u32::try_from(e.instance_object), u32::try_from(e.object)) else {
                return;
            };
            let mut map = m
                .observed
                .code_of
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            map.entry(o).or_insert(c);
        });
        if let Err(e) = r {
            log::warn!("co-op mirror: draw observer: {e}; partners' things keep the default draw");
        }
        let m = Arc::clone(me);
        if let Err(e) = ctx.hook_before(PAINTER_DRAW, move |call| m.painter_draw(call)) {
            log::warn!(
                "co-op mirror: {PAINTER_DRAW} hook: {e}; partners' things keep the default draw"
            );
        }
    }

    /// Owner, after the frame's reads: announce, try, send values. `ids`:
    /// (instance key, object, id) of every keyed instance this frame.
    pub(super) fn owner_draw(
        &self,
        call: &Call<'_>,
        me: PeerId,
        now_ms: u32,
        ids: &[(usize, u32, Value)],
    ) -> Vec<Message> {
        crate::guard::confirm(call);
        if !self.settings.draw || !crate::guard::calls_contained() {
            return Vec::new();
        }
        let observed = self
            .observed
            .code_of
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut out = Vec::new();
        // Announce objects seen drawing with code.
        let (painter, attack) = {
            let st = self.lock();
            (st.painter, st.attack)
        };
        let new: Vec<(u32, u32)> = {
            let mut st = self.lock();
            let mut new = Vec::new();
            for (_, o, _) in ids {
                // Screen UI (`oGuiObject` and below) is the owner's own HUD.
                if Some(*o) == painter || Some(*o) == attack || st.gui.contains(o) {
                    continue;
                }
                if let Some(&c) = observed.get(o)
                    && st.draw_owner.announced.insert(*o)
                {
                    st.draw_owner.code_of.insert(*o, c);
                    new.push((*o, c));
                }
            }
            new
        };
        if !new.is_empty() {
            out.push(Message::MirrorDraw(MirrorDraw::Drawn {
                peer: me,
                objects: new.iter().map(|&(o, c)| (o as u16, c as u16)).collect(),
            }));
        }
        // Settled code objects due another trial.
        {
            let mut st = self.lock();
            let o = &mut st.draw_owner;
            let live: HashSet<u32> = ids
                .iter()
                .filter_map(|(_, obj, _)| o.code_of.get(obj).copied())
                .collect();
            for c in o.retries_due(&live) {
                o.retry(c);
            }
        }
        // Trials for unsettled code objects, each on another live instance.
        let todo: Vec<(u32, Value)> = {
            let st = self.lock();
            let o = &st.draw_owner;
            let mut models: HashMap<u32, Vec<&Value>> = HashMap::new();
            for (_, obj, id) in ids {
                if let Some(&c) = o.code_of.get(obj)
                    && !o.trials.contains_key(&c)
                    && o.trying.get(&c).is_none_or(|t| t.next <= o.tick)
                {
                    models.entry(c).or_default().push(id);
                }
            }
            let mut todo: Vec<(u32, Value)> = models
                .into_iter()
                .map(|(c, m)| {
                    let done = o.trying.get(&c).map_or(0, |t| t.done) as usize;
                    (c, m[(done * 7) % m.len()].clone())
                })
                .collect();
            todo.sort_by_key(|(c, _)| *c);
            todo.truncate(TRIALS_PER_TICK);
            todo
        };
        for (c, model) in todo {
            let t = self.trial(call, c, &model);
            let settled = {
                let mut st = self.lock();
                let tick = st.draw_owner.tick;
                let tr = st.draw_owner.trying.entry(c).or_insert_with(|| Trying {
                    done: 0,
                    first: tick,
                    next: tick,
                    merged: Trial {
                        safe: false,
                        names: Vec::new(),
                        why: String::new(),
                    },
                    again: false,
                });
                tr.add(t);
                tr.next = tick + TRIAL_SPACING;
                if tr.done >= TRIALS_EACH {
                    st.draw_owner.trying.remove(&c).map(|t| t.merged)
                } else {
                    None
                }
            };
            if let Some(t) = settled {
                self.settle(call, c, t);
            }
        }
        // Code objects whose later trials found no instance: settled now.
        let late: Vec<(u32, Trial)> = {
            let mut st = self.lock();
            let tick = st.draw_owner.tick;
            let due: Vec<u32> = st
                .draw_owner
                .trying
                .iter()
                .filter(|(_, t)| tick >= t.first + TRIAL_SETTLE)
                .map(|(c, _)| *c)
                .collect();
            due.into_iter()
                .filter_map(|c| st.draw_owner.trying.remove(&c).map(|t| (c, t.merged)))
                .collect()
        };
        for (c, t) in late {
            self.settle(call, c, t);
        }
        // Names: sent when the variable count or settledness changes.
        {
            let mut st = self.lock();
            let o = &st.draw_owner;
            let foreign = &st.foreign;
            let codes: Vec<u32> = o.trials.keys().chain(o.trying.keys()).copied().collect();
            let ready: Vec<(u32, Trial, bool)> = codes
                .into_iter()
                .filter_map(|c| {
                    let (t, settled) = o.current(c, !foreign.contains_key(&c))?;
                    (o.names_sent.get(&c) != Some(&(t.names.len(), settled)))
                        .then(|| (c, t.clone(), settled))
                })
                .collect();
            for (c, t, settled) in ready {
                st.draw_owner.names_sent.insert(c, (t.names.len(), settled));
                out.push(Message::MirrorDraw(MirrorDraw::Names {
                    peer: me,
                    object: c as u16,
                    safe: t.safe,
                    names: t.names,
                    settled,
                }));
            }
        }
        {
            out.extend(self.owner_reads(call, me));
        }
        out.extend(self.owner_vars(call, me, now_ms, ids));
        out
    }

    /// Find the variables of `model` that `code`'s Draw needs: those named by
    /// "variable not set" errors, else all of them reduced by halving groups.
    fn trial(&self, call: &Call<'_>, code: u32, model: &Value) -> Trial {
        let fail = |why: &str| Trial {
            safe: false,
            names: Vec::new(),
            why: why.to_owned(),
        };
        if !crate::guard::calls_contained() {
            return fail("the guard is off");
        }
        let (Some(r), Some(painter)) = (self.dh.reflect, self.lock().painter) else {
            return fail("builtins missing");
        };
        let painter_name = self
            .lock()
            .names
            .get(&painter)
            .cloned()
            .unwrap_or_else(|| PAINTER.to_owned());
        let mut stats = state::Stats::default();
        let all = state::capture(call, &r, model, &|_, _| None, &mut stats).vars;
        let path: &[&str] = self.path_reads_of(call, code);
        let gpu = self.dh.save(call);
        let mut runs = 0u32;
        let mut run = |vars: &[(String, StateValue)]| {
            runs += 1;
            self.trial_run(call, code, model, vars)
        };
        let mut needed = with_path_reads(Vec::new(), &all, path);
        let named = loop {
            let text = match run(&needed) {
                Ok(()) => break Ok(()),
                Err(t) => t,
            };
            match missing_var(&text) {
                Some((obj, name))
                    if obj == painter_name
                        && needed.len() < TRIAL_VARS
                        && !needed.iter().any(|(n, _)| *n == name) =>
                {
                    match all.iter().find(|(n, _)| *n == name) {
                        Some(v) => needed.push(v.clone()),
                        None => break Err(format!("reads {name}, which the instance lacks")),
                    }
                }
                Some((obj, name)) if obj != painter_name => {
                    break Err(format!("reads {obj}.{name}"));
                }
                _ => break Err(text),
            }
        };
        let result = match named {
            Ok(()) => Ok(needed),
            Err(first) => match run(&all) {
                Err(t) => Err(if missing_var(&first).is_some() {
                    first
                } else {
                    t
                }),
                Ok(()) => {
                    // Drop groups the code runs without, halving the size.
                    let mut keep = all.clone();
                    let mut chunk = keep.len().div_ceil(4).max(1);
                    loop {
                        let mut i = 0;
                        while i < keep.len() {
                            let end = (i + chunk).min(keep.len());
                            let mut without = keep.clone();
                            without.drain(i..end);
                            if run(&without).is_ok() {
                                keep = without;
                            } else {
                                i = end;
                            }
                        }
                        if chunk == 1 {
                            break;
                        }
                        chunk = chunk.div_ceil(2);
                    }
                    Ok(with_path_reads(keep, &all, path))
                }
            },
        };
        self.dh.restore(call, gpu);
        log::debug!("co-op mirror draw: trial of object {code}: {runs} runs");
        match result {
            Ok(vars) => Trial {
                safe: true,
                names: vars.into_iter().map(|(n, _)| n).collect(),
                why: String::new(),
            },
            Err(why) => Trial {
                safe: false,
                names: Vec::new(),
                why: short(&why),
            },
        }
    }

    /// One run of `code`'s Draw on a scratch painter posed as `model` with
    /// `vars`; `Err` holds the runner's message.
    fn trial_run(
        &self,
        call: &Call<'_>,
        code: u32,
        model: &Value,
        vars: &[(String, StateValue)],
    ) -> Result<(), String> {
        let (Some(perform), Some(r), Some(create), Some(painter)) = (
            self.dh.perform,
            self.dh.reflect,
            self.h.create,
            self.lock().painter,
        ) else {
            return Err("builtins missing".to_owned());
        };
        let Some(scratch) = call
            .call_script(
                create,
                &[
                    (-10_000.0).into(),
                    (-10_000.0).into(),
                    Value::object(painter),
                ],
            )
            .ok()
            .filter(crate::world::classify::is_instance)
        else {
            return Err("no scratch instance".to_owned());
        };
        let mut pose: Vec<(&str, f64)> = Vec::new();
        let mut sprite = None;
        let _ = call.with(model, |inst, _| {
            sprite = inst.builtin_value("sprite_index").ok();
            for n in POSE {
                if let Some(v) = inst.builtin_f64(n) {
                    pose.push((n, v));
                }
            }
        });
        let _ = call.with(&scratch, |inst, _| {
            for (n, v) in &pose {
                let _ = inst.set_builtin_f64(n, *v);
            }
        });
        if let Some(spr) = sprite {
            let _ = state::set_var(call, &r, &scratch, "sprite_index", &spr);
        }
        if !vars.is_empty() {
            let mut stats = state::Stats::default();
            state::apply(call, &r, &scratch, vars, &[], None, &|_| None, &mut stats);
        }
        crate::guard::set_aside(call);
        let mut ran = None;
        // A trial may fail: that is what it finds out.
        let expect = call.guard_expect();
        let _ = call.with(&scratch, |inst, _| {
            ran = Some(
                inst.call_builtin(perform, &[Value::object(code), EV_DRAW.into(), 0.0.into()]),
            );
        });
        drop(expect);
        let errors = crate::guard::take_calls(call);
        if let Some(d) = self.h.destroy {
            let _ = call.call_builtin(d, &[scratch, Value::Bool(false)]);
        }
        match (ran, errors.first()) {
            (None, _) => Err("the scratch instance is gone".to_owned()),
            (Some(_), Some(text)) => Err(text.clone()),
            (Some(Err(e)), None) => Err(format!("{e:?}")),
            (Some(Ok(_)), None) => Ok(()),
        }
    }

    /// The draw variables of every keyed instance with safe code, as
    /// [`DrawSender`] sends them.
    fn owner_vars(
        &self,
        call: &Call<'_>,
        me: PeerId,
        now_ms: u32,
        ids: &[(usize, u32, Value)],
    ) -> Vec<Message> {
        let Some(r) = self.dh.reflect else {
            return Vec::new();
        };
        // The names of each code object in use this tick, once.
        let (work, lists, keys) = {
            let mut st = self.lock();
            st.draw_owner.tick += 1;
            let mut lists: Vec<Vec<String>> = Vec::new();
            let mut list_of: HashMap<u32, Option<usize>> = HashMap::new();
            let mut work = Vec::new();
            for (inst, o, id) in ids {
                let Some(&c) = st.draw_owner.code_of.get(o) else {
                    continue;
                };
                let list = *list_of.entry(c).or_insert_with(|| {
                    let (t, _) = st.draw_owner.current(c, !st.foreign.contains_key(&c))?;
                    (t.safe && !t.names.is_empty()).then(|| {
                        lists.push(t.names.clone());
                        lists.len() - 1
                    })
                });
                let (Some(list), Some(key)) = (list, st.sender.key_of(*inst)) else {
                    continue;
                };
                work.push((key, id.clone(), list));
            }
            let keys: HashMap<usize, u16> = ids
                .iter()
                .filter_map(|(i, _, _)| st.sender.key_of(*i).map(|k| (*i, k)))
                .collect();
            (work, lists, keys)
        };
        let slots: Vec<Vec<Option<Variable>>> = lists
            .iter()
            .map(|names| {
                names
                    .iter()
                    .map(|n| self.draw_slots.get(n.as_str()).copied())
                    .collect()
            })
            .collect();
        let net_of = |i: usize, _: &Value| keys.get(&i).copied();
        let mut stats = state::Stats::default();
        let mut read: Vec<(u16, Vec<Option<StateValue>>)> = Vec::with_capacity(work.len());
        let mut held: Vec<Option<Value>> = Vec::new();
        for (key, id, list) in work {
            let (names, slots) = (&lists[list], &slots[list]);
            // One visit of the instance takes the plain values its slots hold.
            // The rest is read by name, a game call each.
            held.clear();
            held.resize(names.len(), None);
            if slots.iter().any(Option::is_some) {
                let _ = call.with(&id, |inst, _| {
                    for (h, s) in held.iter_mut().zip(slots) {
                        *h = s.and_then(|v| inst.get_value(v));
                    }
                });
            }
            let mut vals = Vec::with_capacity(names.len());
            for (n, h) in names.iter().zip(&held) {
                let fast = match h {
                    Some(v) => state::plain_var(call, &r, v, &net_of, &mut stats),
                    None => None,
                };
                vals.push(match fast {
                    Some(v) => Some(v),
                    None => state::read_var(call, &r, &id, n, &net_of, &mut stats),
                });
            }
            read.push((key, vals));
        }
        let mut st = self.lock();
        st.draw_owner
            .values
            .tick(me, now_ms, read)
            .into_iter()
            .map(Message::MirrorDraw)
            .collect()
    }

    /// The painter's Draw (viewer): the proxies draw with the owner's code or
    /// `draw_self`; anything else runs the painter's own Draw.
    fn painter_draw(&self, call: &mut Call<'_>) {
        crate::guard::confirm(call);
        let Some(inst) = call.instance() else { return };
        let Some(idk) = inst.builtin_value("id").ok().as_ref().and_then(id_key) else {
            return;
        };
        let (key, code, list, id) = {
            let mut st = self.lock();
            let Some(&(key, object)) = st.draw_view.proxy_of.get(&idk) else {
                return;
            };
            let Some(id) = st.proxies.get(&key).and_then(|p| p.id.clone()) else {
                return;
            };
            let v = &mut st.draw_view;
            // The code runs only with the guard containing the mod's calls, and
            // only once every value it reads is here.
            let code = v.drawn.get(&object).copied().filter(|c| {
                self.dh.perform.is_some()
                    && self.dh.reflect.is_some()
                    && crate::guard::calls_contained()
                    && !v.failed.contains_key(c)
                    && v.names
                        .get(c)
                        .is_some_and(|(safe, n, _)| *safe && v.ready(key, n.len()))
            });
            // The values that changed, or all of them on a new proxy instance.
            // The run is counted here and taken back if the code fails.
            let list = code.map_or_default(|c| {
                *v.runs.entry(c).or_default() += 1;
                v.take_writes(key, idk, c)
            });
            (key, code, list, id)
        };
        call.skip_original();
        let slot;
        if let (Some(c), Some(perform), Some(r)) = (code, self.dh.perform, self.dh.reflect) {
            if !list.is_empty() {
                let id_of = |k: u16| self.lock().proxies.get(&k).and_then(|p| p.id.clone());
                let mut stats = state::Stats::default();
                state::apply(call, &r, &id, &list, &[], None, &id_of, &mut stats);
            }
            let own = self.foreign_swap(call, u32::from(c), None);
            crate::guard::set_aside(call);
            // Counted below (the 1 % rule).
            let expect = call.guard_expect();
            let ran = inst.call_builtin(
                perform,
                &[Value::object(u32::from(c)), EV_DRAW.into(), 0.0.into()],
            );
            drop(expect);
            self.foreign_swap(call, u32::from(c), Some(own));
            // An error inside the event abandons it and the call returns.
            let errors = crate::guard::take_calls(call);
            match (ran, errors.first()) {
                (Ok(_), None) => slot = 0,
                (ran, first) => {
                    self.dh.reset(call);
                    let why = first.map_or_else(|| format!("{:?}", ran.err()), |t| short(t));
                    // Wait for the next full set of values.
                    let mut st = self.lock();
                    let v = &mut st.draw_view;
                    v.vals.remove(&key);
                    v.applied.remove(&key);
                    let runs = v.runs.entry(c).or_default();
                    *runs = runs.saturating_sub(1);
                    let ok = *runs;
                    // Failures count only once the trials are settled.
                    let settled = v.names.get(&c).is_some_and(|(.., s)| *s);
                    let n = v.fails.entry(c).or_default();
                    *n += u32::from(settled);
                    if *n >= FAIL_LIMIT && *n * FAIL_PER > ok {
                        log::warn!(
                            "co-op mirror draw: object {c}'s code failed {n} times on proxies in {ok} draws (last key {key}); default draw from now on: {why}"
                        );
                        v.failed.insert(c, why);
                    } else {
                        log_limited!(
                            log::Level::Info,
                            "mirror-draw-proxy-failed",
                            "co-op mirror draw: object {c}'s code failed on a proxy (key {key}; {n} failures in {ok} draws): {why}"
                        );
                    }
                    slot = 2;
                }
            }
        } else {
            slot = 1;
        }
        if slot != 0
            && let Some(ds) = self.dh.draw_self
        {
            let _ = inst.call_builtin(ds, &[]);
        }
    }

    /// Record and log a code object's settled result.
    fn settle(&self, call: &Call<'_>, c: u32, t: Trial) {
        // The code's object may be an ancestor the mirror never saw.
        let known = self.lock().names.get(&c).cloned();
        let name = known
            .or_else(|| {
                let n = self.h.name?;
                call.call_builtin(n, &[Value::object(c)])
                    .ok()?
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let mut st = self.lock();
        let line = format!(
            "co-op mirror draw: {name} ({c}) {} {}{}",
            if t.safe {
                "draws with its own code, reading"
            } else {
                "is not drawn with its own code"
            },
            if t.names.is_empty() {
                "nothing of its own".to_owned()
            } else {
                t.names.join(", ")
            },
            if t.why.is_empty() {
                String::new()
            } else {
                format!(": {}", t.why)
            }
        );
        // A retry with the same result is not logged again.
        if st.draw_owner.result_is_new(c, &t) {
            log::info!("{line}");
        }
        let tick = st.draw_owner.tick;
        st.draw_owner.settled_at.insert(c, tick);
        st.draw_owner.trials.insert(c, t);
    }

    /// The first instance of object `o`.
    fn first_of(&self, call: &Call<'_>, o: u32) -> Option<Value> {
        call.call_builtin(self.h.find?, &[Value::object(o), 0.0.into()])
            .ok()
            .filter(crate::world::classify::is_instance)
    }

    /// Owner: the other objects' variables its announced Draw code reads,
    /// sent when one changed.
    fn owner_reads(&self, call: &Call<'_>, me: PeerId) -> Vec<Message> {
        let Some(r) = self.dh.reflect else {
            return Vec::new();
        };
        let wanted: Vec<(u32, &'static str, &'static str)> = {
            let st = self.lock();
            let mut w: Vec<_> = st
                .draw_owner
                .code_of
                .values()
                .filter_map(|c| st.foreign.get(c))
                .flatten()
                .copied()
                .collect();
            w.sort_unstable();
            w.dedup();
            w
        };
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut stats = state::Stats::default();
        let mut now = Vec::new();
        for (o, oname, var) in wanted {
            let Some(id) = self.first_of(call, o) else {
                continue;
            };
            if let Some(v) = state::read_var(call, &r, &id, var, &|_, _| None, &mut stats) {
                now.push((format!("{oname}.{var}"), v));
            }
        }
        let mut st = self.lock();
        let changed: Vec<(String, StateValue)> = now
            .into_iter()
            .filter(|(k, v)| st.draw_owner.reads_sent.get(k) != Some(v))
            .collect();
        if changed.is_empty() {
            return Vec::new();
        }
        st.draw_owner.reads_sent.extend(changed.iter().cloned());
        // Code reading a changed value may take a new path: try it again.
        let keys: HashSet<&str> = changed.iter().map(|(k, _)| k.as_str()).collect();
        let st = &mut *st;
        let again: Vec<u32> = st
            .foreign
            .iter()
            .filter(|(c, reads)| {
                st.draw_owner.trials.contains_key(c)
                    && reads
                        .iter()
                        .any(|(_, o, v)| keys.contains(format!("{o}.{v}").as_str()))
            })
            .map(|(c, _)| *c)
            .collect();
        for c in again {
            st.draw_owner.retry(c);
        }
        vec![Message::MirrorDraw(MirrorDraw::Reads {
            peer: me,
            vals: changed,
        })]
    }

    /// Viewer: swap in the owner's values of `code`'s foreign reads, returning
    /// the viewer's own; with `restore`, put those back.
    fn foreign_swap(
        &self,
        call: &Call<'_>,
        code: u32,
        restore: Option<Vec<(Value, String, StateValue)>>,
    ) -> Vec<(Value, String, StateValue)> {
        let Some(r) = self.dh.reflect else {
            return Vec::new();
        };
        let mut stats = state::Stats::default();
        if let Some(own) = restore {
            for (id, var, v) in own {
                state::apply(call, &r, &id, &[(var, v)], &[], None, &|_| None, &mut stats);
            }
            return Vec::new();
        }
        let todo: Vec<(u32, &'static str, StateValue)> = {
            let st = self.lock();
            let Some(reads) = st.foreign.get(&code) else {
                return Vec::new();
            };
            reads
                .iter()
                .filter_map(|&(o, oname, var)| {
                    let v = st.draw_view.reads.get(&format!("{oname}.{var}"))?;
                    Some((o, var, v.clone()))
                })
                .collect()
        };
        let mut own = Vec::new();
        for (o, var, v) in todo {
            let Some(id) = self.first_of(call, o) else {
                continue;
            };
            let Some(mine) = state::read_var(call, &r, &id, var, &|_, _| None, &mut stats) else {
                continue;
            };
            state::apply(
                call,
                &r,
                &id,
                &[(var.to_owned(), v)],
                &[],
                None,
                &|_| None,
                &mut stats,
            );
            own.push((id, var.to_owned(), mine));
        }
        own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owners_reads_of_other_objects_are_kept_and_go_reliably() {
        let mut v = ViewerDraw::default();
        let m = MirrorDraw::Reads {
            peer: PeerId(1),
            vals: vec![("oPowers.constructNearby".into(), StateValue::Real(1.0))],
        };
        assert_eq!(
            Message::MirrorDraw(m.clone()).channel(),
            ndml_net::msg::Channel::Reliable
        );
        v.on_message(m);
        v.on_message(MirrorDraw::Reads {
            peer: PeerId(1),
            vals: vec![("oPowers.pointDefense".into(), StateValue::Real(0.0))],
        });
        assert_eq!(
            v.reads.get("oPowers.constructNearby"),
            Some(&StateValue::Real(1.0))
        );
        assert_eq!(v.reads.len(), 2);
        // Every code object in the table reads something.
        assert!(FOREIGN_READS.iter().all(|(_, r)| !r.is_empty()));
    }

    #[test]
    fn a_trials_variables_keep_the_codes_path_reads_the_model_has() {
        let v = |n: &str| (n.to_owned(), StateValue::Real(1.0));
        let all = [v("NodeCount"), v("TrailX"), v("trailAlpha0"), v("other")];
        let path = ["NodeCount", "TrailX", "TrailY"];
        let got = with_path_reads(vec![v("trailAlpha0")], &all, &path);
        let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
        // Found first; the path's that the model has (not TrailY), once.
        assert_eq!(names, ["trailAlpha0", "NodeCount", "TrailX"]);
        let again = with_path_reads(got, &all, &path);
        assert_eq!(again.len(), 3);
        assert!(PATH_READS.iter().all(|(_, r)| !r.is_empty()));
        assert!(PATH_READS.iter().any(|(c, _)| *c == "oTrail"));
    }
}
