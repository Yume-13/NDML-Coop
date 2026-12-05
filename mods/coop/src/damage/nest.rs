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

//! The nesting of damage brackets (pure), shared by the audit, the cause rule
//! and its status channel. What a bracket did itself is what its reads show
//! minus what the brackets inside it did.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::hash::Hash;
use std::ops::AddAssign;

/// Per open bracket, innermost last: per instance, change already explained by
/// nested calls.
#[derive(Debug, Clone)]
pub struct Nest<K, V> {
    stack: Vec<HashMap<K, V>>,
}

impl<K, V> Default for Nest<K, V> {
    fn default() -> Self {
        Self { stack: Vec::new() }
    }
}

impl<K: Copy + Eq + Hash, V: Copy + Default + AddAssign> Nest<K, V> {
    /// A new game frame: no bracket is open.
    pub fn clear(&mut self) {
        self.stack.clear();
    }

    /// A bracketed call begins.
    pub fn enter(&mut self) {
        self.stack.push(HashMap::new());
    }

    /// Whether a bracket is open.
    #[must_use]
    pub fn open(&self) -> bool {
        !self.stack.is_empty()
    }

    /// `v` was done to `key` inside the innermost open bracket (nothing when
    /// none is open).
    pub fn add(&mut self, key: K, v: V) {
        if let Some(top) = self.stack.last_mut() {
            *top.entry(key).or_default() += v;
        }
    }

    /// What was done to `key` inside the innermost open bracket so far.
    #[must_use]
    pub fn inside(&self, key: K) -> V {
        self.stack
            .last()
            .and_then(|top| top.get(&key).copied())
            .unwrap_or_default()
    }

    /// The innermost bracket ends. Returns what was done inside it, per
    /// instance. What was done to an instance it did not `read` goes on to the
    /// bracket around it.
    pub fn leave(&mut self, read: impl Fn(K) -> bool) -> HashMap<K, V> {
        let inside = self.stack.pop().unwrap_or_default();
        if let Some(parent) = self.stack.last_mut() {
            for (&k, &v) in &inside {
                if !read(k) {
                    *parent.entry(k).or_default() += v;
                }
            }
        }
        inside
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_bracket_did_not_read_goes_up_unchanged() {
        let mut n: Nest<u8, f64> = Nest::default();
        n.enter(); // the outer call
        n.enter(); // a nested call
        n.add(1, -5.0);
        n.add(2, -3.0);
        n.add(2, -1.0);
        assert!((n.inside(2) + 4.0).abs() < 1e-9);
        // It read 1 only: what was done to 2 goes up as it is.
        let inside = n.leave(|k| k == 1);
        assert_eq!((inside.get(&1), inside.get(&2)), (Some(&-5.0), Some(&-4.0)));
        assert!((n.inside(2) + 4.0).abs() < 1e-9);
        assert!(n.inside(1).abs() < 1e-9);
        n.add(1, -7.0);
        assert!((n.inside(1) + 7.0).abs() < 1e-9);
        let outer = n.leave(|_| false);
        assert_eq!(outer.len(), 2);
        assert!(!n.open());
        // Outside every bracket nothing is kept.
        n.add(3, 1.0);
        assert!(n.inside(3).abs() < 1e-9);
        let none = n.leave(|_| true);
        assert!(none.is_empty());
    }

    #[test]
    fn a_new_frame_closes_a_bracket_left_open() {
        let mut n: Nest<u8, f64> = Nest::default();
        n.enter();
        n.enter();
        n.add(1, 2.0);
        n.clear();
        assert!(!n.open());
        n.enter();
        assert!(n.inside(1).abs() < 1e-9);
    }
}
