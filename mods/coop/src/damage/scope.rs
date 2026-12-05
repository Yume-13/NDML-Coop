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

//! Which instances a bracket reads round its call (pure part; the reads are
//! in [`super::glue`]).
//!
//! - A site whose every hull write lands on its call's own `self` or `other`
//!   reads those two.
//! - A site that can change another instance
//!   ([`super::sites::ELSEWHERE_SITES`]) reads every `oSolid` on every call.

#![forbid(unsafe_code)]

use std::collections::HashMap;

/// What a bracket reads at each end of its call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The call's own instances (its `self` and its `other`).
    Own,
    /// Every `oSolid`.
    All,
}

/// The hulls a bracket read at one end of its call.
#[derive(Debug, Clone, PartialEq)]
pub enum Hulls {
    /// The call's own instances that have a hull (key, hull).
    Own([Option<(usize, f64)>; 2]),
    /// Every `oSolid` (key -> hull).
    All(HashMap<usize, f64>),
}

impl Default for Hulls {
    fn default() -> Self {
        Self::Own([None, None])
    }
}

impl Hulls {
    /// The hull read for `key`, if it was read.
    #[must_use]
    pub fn get(&self, key: usize) -> Option<f64> {
        match self {
            Self::Own(o) => o.iter().flatten().find(|(k, _)| *k == key).map(|(_, h)| *h),
            Self::All(m) => m.get(&key).copied(),
        }
    }

    /// Every (key, hull) read.
    pub fn iter(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        let (own, all) = match self {
            Self::Own(o) => (Some(o.iter().flatten().copied()), None),
            Self::All(m) => (None, Some(m.iter().map(|(k, h)| (*k, *h)))),
        };
        own.into_iter().flatten().chain(all.into_iter().flatten())
    }

    /// `key` was put back to `hull` after the read.
    pub fn set(&mut self, key: usize, hull: f64) {
        match self {
            Self::Own(o) => {
                if let Some(e) = o.iter_mut().flatten().find(|(k, _)| *k == key) {
                    e.1 = hull;
                }
            }
            Self::All(m) => {
                m.insert(key, hull);
            }
        }
    }

    /// Which scope this read was.
    #[must_use]
    pub fn scope(&self) -> Scope {
        match self {
            Self::Own(_) => Scope::Own,
            Self::All(_) => Scope::All,
        }
    }
}

/// Each site's scope.
#[derive(Debug, Default)]
pub struct Scopes {
    /// Per site: it reads everything.
    all: Vec<bool>,
}

impl Scopes {
    /// Site `src` can change another instance's hull: it reads everything on
    /// every call.
    pub fn know(&mut self, src: u16) {
        let i = usize::from(src);
        if self.all.len() <= i {
            self.all.resize(i + 1, false);
        }
        self.all[i] = true;
    }

    /// What a call of site `src` reads.
    pub fn scope(&mut self, src: u16) -> Scope {
        if self.is_all(src) {
            Scope::All
        } else {
            Scope::Own
        }
    }

    /// Whether site `src` reads everything on every call.
    #[must_use]
    pub fn is_all(&self, src: u16) -> bool {
        self.all.get(usize::from(src)).copied().unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A site's scope stays the same on every call, whatever it and the other
    /// sites do.
    #[test]
    fn a_sites_scope_is_fixed_on_every_call() {
        let mut s = Scopes::default();
        s.know(3);
        s.know(40);
        for _ in 0..10_000 {
            for src in 0..64 {
                let want = if src == 3 || src == 40 {
                    Scope::All
                } else {
                    Scope::Own
                };
                assert_eq!(s.scope(src), want, "site {src}");
            }
        }
        assert!(s.is_all(3) && s.is_all(40) && !s.is_all(4) && !s.is_all(500));
    }

    /// Hull reads in the last of `frames` frames with `n` enemies, each running
    /// one call of each of `sites` sites a frame, every call changing its own
    /// hull.
    fn reads_a_frame(n: u32, sites: u16, frames: u64) -> u32 {
        let mut s = Scopes::default();
        let mut reads = 0;
        for _ in 1..=frames {
            reads = 0;
            for _ in 0..n {
                for src in 0..sites {
                    if s.scope(src) == Scope::All {
                        reads += 2 * n;
                    } else {
                        reads += 4;
                    }
                }
            }
        }
        reads
    }

    /// A frame's hull reads grow with the enemies, not with their square.
    #[test]
    fn a_frames_hull_reads_grow_with_the_enemies_not_their_square() {
        let (small, large) = (reads_a_frame(30, 10, 4), reads_a_frame(300, 10, 4));
        // 10 times the enemies, 10 times the reads.
        let ratio = f64::from(large) / f64::from(small);
        assert!(
            (9.5..=10.5).contains(&ratio),
            "{small} and {large} reads: {ratio:.2}"
        );
        // Each call reads about its own two instances a side.
        let per_call = f64::from(large) / f64::from(300 * 10);
        assert!(per_call < 6.0, "{per_call:.2} reads a call");
        // Every call reading everything would grow with the square.
        let every = |n: u32| n * 10 * 2 * n;
        assert_eq!(every(300) / every(30), 100);
    }

    #[test]
    fn hulls_read_set_and_list() {
        let mut own = Hulls::Own([Some((7, 10.0)), None]);
        assert_eq!(own.get(7), Some(10.0));
        assert_eq!(own.get(8), None);
        own.set(7, 12.0);
        own.set(8, 1.0);
        assert_eq!(own.iter().collect::<Vec<_>>(), vec![(7, 12.0)]);
        assert_eq!(own.scope(), Scope::Own);
        let mut all = Hulls::All([(1, 5.0), (2, 6.0)].into_iter().collect());
        all.set(3, 7.0);
        assert_eq!(all.get(3), Some(7.0));
        assert_eq!(all.iter().count(), 3);
        assert_eq!(all.scope(), Scope::All);
        assert_eq!(Hulls::default().iter().count(), 0);
    }
}
