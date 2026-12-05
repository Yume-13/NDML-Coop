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

//! The game side of `hook_safety`: the frame boundary and the SDK's call as a
//! skippable context.

#![forbid(unsafe_code)]

use ndml_sdk::Call;

use crate::Shared;
use crate::hook_safety::{SkipOriginal, left_raised, next_frame, rest_statics};

/// The frame boundary: puts per-call state back at rest, at the start of each
/// tick that `hook_safety` names.
pub(crate) fn frame_boundary(call: &Call<'_>, s: &Shared) {
    for what in rest_statics() {
        left_raised(what);
    }
    if s.rules.downed.close_skipped(call) {
        left_raised("the down rule's refreshLoadout/refreshDefenses depth");
    }
    if s.rules.rest_own() {
        left_raised("the rules' own-call flag");
    }
    if std::mem::take(&mut s.lock().menu.preanswer_pending) {
        left_raised("the pre-answered Game Start's mark");
    }
    // Values put aside for one event and not put back.
    crate::wild_glue::restore_pending(call, s);
    crate::loadout_glue::restore_label(call);
    // Undone while the depths still read raised.
    s.world.rest_lends(call);
    // Last: every `CallDepth` raised before this point reads 0 from here.
    next_frame();
}

impl SkipOriginal for Call<'_> {
    fn skip_original(&mut self) {
        Call::skip_original(self);
    }
}
