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

//! What keeps a hook's job done when something inside it fails.
//!
//! - A GML error that an outer guard contains unwinds through a hook: its
//!   `after` never runs.
//! - Per-call state goes from `before` to `after` by value, or is put back at
//!   rest at the frame boundary, at the start of the run, menu and new game
//!   screen ticks.
//! - A skip hook whose own code panics still skips its original
//!   ([`fail_closed`]).

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::game::warn_once;

thread_local! {
    /// The frame boundaries passed on this thread: the game's frame number on
    /// the game's thread.
    static FRAME: Cell<u64> = const { Cell::new(0) };
}

/// Passes the frame boundary: every [`CallDepth`] raised before it reads 0 from
/// now on.
pub(crate) fn next_frame() {
    FRAME.with(|f| f.set(f.get().wrapping_add(1)));
}

fn frame_now() -> u64 {
    FRAME.with(Cell::get)
}

/// How many calls of a hook are open, raised in its `before` and lowered in its
/// `after`. A value raised before the last frame boundary reads 0. Game thread
/// only.
#[derive(Debug, Default)]
pub(crate) struct CallDepth {
    depth: Cell<u32>,
    /// The frame `depth` was last written in.
    frame: Cell<u64>,
}

impl CallDepth {
    pub(crate) const fn new() -> Self {
        Self {
            depth: Cell::new(0),
            frame: Cell::new(0),
        }
    }

    /// The calls open now (0 when the last was opened before the frame
    /// boundary).
    #[must_use]
    pub(crate) fn get(&self) -> u32 {
        if self.frame.get() == frame_now() {
            self.depth.get()
        } else {
            0
        }
    }

    /// Inside at least one call now.
    #[must_use]
    pub(crate) fn inside(&self) -> bool {
        self.get() > 0
    }

    /// A call opens. True when it is the outermost. `what` names the depth in
    /// the warning when it is found left raised from an earlier frame.
    pub(crate) fn enter(&self, what: &str) -> bool {
        let now = frame_now();
        if self.frame.get() != now {
            if self.depth.get() > 0 {
                left_raised(what);
            }
            self.frame.set(now);
            self.depth.set(0);
        }
        let d = self.depth.get();
        self.depth.set(d.saturating_add(1));
        d == 0
    }

    /// A call closes. Returns the calls still open, never below 0.
    pub(crate) fn leave(&self) -> u32 {
        let d = self.get().saturating_sub(1);
        self.depth.set(d);
        self.frame.set(frame_now());
        d
    }

    /// Puts the depth at rest. Returns whether a call of this frame had it
    /// raised.
    pub(crate) fn rest(&self) -> bool {
        let raised = self.inside();
        self.depth.set(0);
        self.frame.set(frame_now());
        raised
    }
}

/// A hook's context that can skip the original call it wraps.
pub(crate) trait SkipOriginal {
    fn skip_original(&mut self);
}

/// Puts the per-call state held in statics back at rest. Returns what was
/// raised.
pub(crate) fn rest_statics() -> Vec<&'static str> {
    let mut raised = Vec::new();
    if crate::sound::glue::reset_depths() {
        raised.push("a sound depth");
    }
    if crate::TEARDOWN.swap(false, std::sync::atomic::Ordering::Relaxed) {
        raised.push("the teardown flag");
    }
    raised
}

/// Runs a skip hook's own code `decide`. If it panics, the original is skipped
/// unless `guarded` (atomics only) says nothing the hook guards is on now.
pub(crate) fn fail_closed<C: SkipOriginal, S: Default>(
    c: &mut C,
    what: &str,
    guarded: impl FnOnce() -> bool,
    decide: impl FnOnce(&mut C) -> S,
) -> S {
    fail_closed_with(c, what, decide, |c| {
        if closed_skips(guarded) {
            c.skip_original();
        }
        S::default()
    })
}

/// [`fail_closed`] with the hook's own closed form, which runs when `decide`
/// panics.
pub(crate) fn fail_closed_with<C, S: Default>(
    c: &mut C,
    what: &str,
    decide: impl FnOnce(&mut C) -> S,
    closed: impl FnOnce(&mut C) -> S,
) -> S {
    let (s, panicked) = closed_on_panic(c, decide, closed);
    if panicked {
        warn_once(
            &format!("fail-closed {what}"),
            &format!("co-op: {what}: the hook's own code failed; its closed form ran"),
        );
    }
    s
}

/// Runs `first`, then `then` contained, so `then` cannot unwind past `first`.
/// A panic in `then` is logged once per `what`.
pub(crate) fn first_then_contained<C, S>(
    c: &mut C,
    what: &str,
    first: impl FnOnce(&mut C) -> S,
    then: impl FnOnce(&mut C),
) -> S {
    let s = first(c);
    if catch_unwind(AssertUnwindSafe(|| then(c))).is_err() {
        warn_once(
            &format!("contained {what}"),
            &format!("co-op: {what} failed; the rest of its hook stands"),
        );
    }
    s
}

/// What `decide` returned, or `closed`'s result when it panicked, and whether
/// it panicked. The default stands in when `closed` panics too.
fn closed_on_panic<C, S: Default>(
    c: &mut C,
    decide: impl FnOnce(&mut C) -> S,
    closed: impl FnOnce(&mut C) -> S,
) -> (S, bool) {
    match catch_unwind(AssertUnwindSafe(|| decide(c))) {
        Ok(s) => (s, false),
        Err(_) => (
            catch_unwind(AssertUnwindSafe(|| closed(c))).unwrap_or_default(),
            true,
        ),
    }
}

/// Whether a failed skip hook skips the original. A panic in `guarded` counts
/// as on.
fn closed_skips(guarded: impl FnOnce() -> bool) -> bool {
    catch_unwind(AssertUnwindSafe(guarded)).unwrap_or(true)
}

/// [`first_then_contained`] without a context.
#[cfg(test)]
fn first_then<S>(first: impl FnOnce() -> S, then: impl FnOnce()) -> S {
    first_then_contained(&mut (), "a test's part", |()| first(), |()| then())
}

/// Logs once per kind that `what` was left raised and put back at the frame
/// boundary.
pub(crate) fn left_raised(what: &str) {
    warn_once(
        &format!("frame-boundary {what}"),
        &format!(
            "co-op: {what} was left raised (a call ended by a contained error skipped its after-hook); put back at the frame boundary"
        ),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    /// The per-call state held in statics, the teardown flag among it, is put
    /// back at rest.
    #[test]
    fn per_call_statics_are_back_at_rest_at_the_frame_boundary() {
        crate::TEARDOWN.store(true, Ordering::Relaxed);
        crate::sound::glue::raise_every_depth_for_test();
        let raised = rest_statics();
        assert_eq!(raised, ["a sound depth", "the teardown flag"]);
        assert!(!crate::TEARDOWN.load(Ordering::Relaxed));
        assert!(rest_statics().is_empty(), "all at rest");
    }

    /// A depth whose `after` never ran reads 0 after the frame boundary,
    /// wherever it is kept.
    #[test]
    fn every_call_depth_is_at_rest_after_the_frame_boundary() {
        thread_local! {
            static IN_A_STATIC: CallDepth = const { CallDepth::new() };
        }
        #[derive(Default)]
        struct Table {
            a: CallDepth,
            b: CallDepth,
        }
        let t = Table::default();
        assert!(t.a.enter("a test's depth a"), "the outermost call");
        assert!(!t.a.enter("a test's depth a"), "a nested call");
        t.b.enter("a test's depth b");
        IN_A_STATIC.with(|d| d.enter("a test's static depth"));
        assert_eq!(t.a.leave(), 1);
        assert!(t.a.inside() && t.b.inside());
        assert!(IN_A_STATIC.with(CallDepth::inside));
        next_frame();
        assert_eq!((t.a.get(), t.b.get()), (0, 0));
        assert!(!IN_A_STATIC.with(CallDepth::inside));
        assert!(t.a.enter("a test's depth a"));
        assert_eq!(t.a.leave(), 0);
        assert_eq!(t.b.leave(), 0);
        assert!(!t.b.inside());
    }

    /// Within a frame a depth counts its open calls exactly.
    #[test]
    fn a_call_depth_counts_nested_calls_within_a_frame() {
        let d = CallDepth::new();
        assert_eq!(d.get(), 0);
        for open in 1..=3 {
            assert_eq!(d.enter("a test's depth"), open == 1);
            assert_eq!(d.get(), open);
        }
        assert_eq!((d.leave(), d.leave()), (2, 1));
        assert!(d.inside());
        assert_eq!(d.leave(), 0);
        assert!(!d.inside());
    }

    /// A skip hook whose own code panics still skips, unless nothing it guards
    /// is on.
    #[test]
    fn a_skip_hook_that_panics_fails_closed() {
        #[derive(Default)]
        struct Fake {
            skipped: bool,
        }
        impl SkipOriginal for Fake {
            fn skip_original(&mut self) {
                self.skipped = true;
            }
        }
        let decide_panics = |_: &mut Fake| -> u8 { panic!("the hook's own code") };
        let close = |f: &mut Fake| {
            f.skipped = closed_skips(|| true);
            7
        };
        let mut f = Fake::default();
        assert_eq!(closed_on_panic(&mut f, decide_panics, close), (7, true));
        assert!(f.skipped, "skipped: what it guards does not happen");
        let mut f = Fake::default();
        assert_eq!(closed_on_panic(&mut f, |_| 3, close), (3, false));
        assert!(!f.skipped);
        let mut f = Fake::default();
        let r = closed_on_panic(&mut f, decide_panics, |_| -> u8 { panic!("again") });
        assert_eq!(r, (0, true));
        assert!(closed_skips(|| true));
        assert!(!closed_skips(|| false));
        assert!(closed_skips(|| panic!("unreadable")));
        let mut f = Fake::default();
        assert_eq!(
            fail_closed(&mut f, "a test's hook", || true, decide_panics),
            0
        );
        assert!(f.skipped, "the wrapper skips the original");
        let mut f = Fake::default();
        assert_eq!(
            fail_closed(&mut f, "a test's hook", || false, decide_panics),
            0
        );
        assert!(!f.skipped, "nothing guarded is on: the original runs");
    }

    /// A hook's second part neither comes before its first nor unwinds past it.
    #[test]
    fn the_block_comes_first_and_survives_what_follows() {
        let order = std::cell::RefCell::new(Vec::new());
        let saved = first_then(
            || {
                order.borrow_mut().push("block");
                Some(1)
            },
            || {
                order.borrow_mut().push("rules");
                panic!("the end screen's rules");
            },
        );
        assert_eq!(saved, Some(1));
        assert_eq!(*order.borrow(), ["block", "rules"]);
    }
}
