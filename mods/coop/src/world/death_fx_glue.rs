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

//! What a world spawn's Destroy event makes stays each game's own: the
//! joining game runs its copy's Destroy event too, and a replicated death
//! effect (the station core's kaleidoscope) can read host-only assets.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use ndml_sdk::ModContext;

use super::{ROLE_HOST, WorldHooks};
use crate::hook_safety::CallDepth;
use crate::ids::InstKey;

/// GameMaker's Destroy event kind.
const EVENT_DESTROY: i32 = 1;

thread_local! {
    /// Host: world spawns whose Destroy event is running now (they nest: a
    /// Destroy can destroy another). The observer's after call fires for an
    /// abandoned event too.
    static DYING: CallDepth = const { CallDepth::new() };
}
/// Creates held back since the outermost such Destroy event began.
static HELD: AtomicU32 = AtomicU32::new(0);

/// Whether a world spawn's Destroy event is running now (asked by the
/// world-spawn rule at each create; a yes is counted for the log).
pub(super) fn dying_world_spawn() -> bool {
    let dying = DYING.with(CallDepth::inside);
    if dying {
        HELD.fetch_add(1, Ordering::Relaxed);
    }
    dying
}

/// Watch Destroy events of world spawns on the host.
pub(super) fn register(ctx: &ModContext, w: &Arc<WorldHooks>) {
    let c = Arc::clone(w);
    match ctx.observe_event(EVENT_DESTROY, 0, move |e| {
        if c.role() != ROLE_HOST {
            DYING.with(CallDepth::rest);
            return;
        }
        let Some(i) = e.instance() else { return };
        let inst = InstKey {
            addr: i.key(),
            stamp: crate::ids::observed_id(e.id),
        };
        if !c.lock().deps.is_world_spawn(inst) {
            return;
        }
        if e.after {
            let held = if DYING.with(CallDepth::leave) == 0 {
                HELD.swap(0, Ordering::Relaxed)
            } else {
                0
            };
            if held > 0 {
                let (id, object) = (e.id, e.instance_object);
                log::info!(
                    "co-op world: {held} create(s) in the Destroy event of world spawn {id} (object {object}) not taken: each game makes its own"
                );
            }
            // Gone (also pruned where a taken dependency is forgotten).
            c.lock().deps.world_spawn_gone(inst);
        } else {
            DYING.with(|d| d.enter("the host's dying world-spawn depth"));
        }
    }) {
        Ok(()) => log::info!(
            "co-op world: observing world spawns' Destroy events (what they make stays local)"
        ),
        Err(e) => log::warn!(
            "co-op world: {e}; what a world spawn's Destroy event makes is replicated"
        ),
    }
}
