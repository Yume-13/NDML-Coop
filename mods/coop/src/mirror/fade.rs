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

//! Partner Fade: the partner's shots, constructs and effects drawn fainter on
//! this screen. A player's own setting, never sent. The partner's ship and its
//! parts stay as they are. The glue applies the factor to each proxy's
//! `image_alpha` (`mirror::glue`).

#![forbid(unsafe_code)]

/// The Partner Fade row's values, in percent of each thing's own alpha.
pub const STEPS: [u8; 3] = [0, 35, 60];
/// The row's default: drawn at 40 %.
pub const DEFAULT_PCT: u8 = 60;
/// Fade Only Near You's default.
pub const DEFAULT_NEAR: bool = true;

/// Where Fade Only Near You fades: full within `full`, none beyond `none`.
/// Both are shares of the screen's height round this player's ship.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reach {
    pub full: f64,
    pub none: f64,
}

/// The reach in force.
pub const NEAR: Reach = Reach {
    full: 0.20,
    none: 0.40,
};

/// Seconds a thing's fade takes, at most, to go from none to full.
pub const EASE_S: f64 = 0.25;

/// A percent from the config: one of [`STEPS`], else the nearest with a
/// warning.
#[must_use]
pub fn pct_from_config(v: i64) -> (u8, Option<String>) {
    if let Some(&p) = STEPS.iter().find(|&&p| i64::from(p) == v) {
        return (p, None);
    }
    let nearest = STEPS
        .iter()
        .copied()
        .min_by_key(|&p| (i64::from(p) - v).unsigned_abs())
        .unwrap_or(DEFAULT_PCT);
    (
        nearest,
        Some(format!(
            "partner_fade = {v} is not one of 0, 35, 60; using {nearest}"
        )),
    )
}

/// The next value of the row to the left (`dir < 0`) or right, wrapping.
#[must_use]
pub fn step(pct: u8, dir: i32) -> u8 {
    let n = STEPS.len();
    let i = STEPS.iter().position(|&p| p == pct).unwrap_or(1);
    STEPS[if dir < 0 {
        (i + n - 1) % n
    } else {
        (i + 1) % n
    }]
}

/// The row's value as shown.
#[must_use]
pub fn label(pct: u8) -> String {
    if pct == 0 {
        "Off".to_owned()
    } else {
        format!("{pct}% Fainter")
    }
}

/// Whether an object (its name, then its ancestors') is drawn as part of a
/// ship.
#[must_use]
pub fn is_ship_part(chain: &[&str]) -> bool {
    const PARTS: [&str; 5] = [
        "oPlayerShield",
        "oPlayerGlow",
        "oPlayerEffectWhite",
        "oPlayerTrails",
        "oPlayerSegment",
    ];
    chain.iter().any(|n| PARTS.contains(n))
}

/// Where this frame's fade applies.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Around {
    Everywhere,
    /// Round this player's ship, radii in world px.
    Ship {
        x: f64,
        y: f64,
        full: f64,
        none: f64,
    },
    /// Fade Only Near You without a ship of this player's on screen.
    Nowhere,
}

/// This player's ship's place for Fade Only Near You.
/// It ages in running ticks, not time, so a long frame does not age it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ShipPlace {
    /// Where the ship's step last read it, and the tick it was read in.
    last: Option<(f64, f64, u64)>,
    ticks: u64,
}

impl ShipPlace {
    /// A run tick. `running`: the game ran it.
    pub fn tick(&mut self, running: bool) {
        self.ticks += u64::from(running);
    }

    /// The ship's step read it at `(x, y)`. `shown`: up and drawn.
    pub fn read(&mut self, x: f64, y: f64, shown: bool) {
        self.last = shown.then_some((x, y, self.ticks));
    }

    /// The place to centre on. `None` unless it was read in this tick or the
    /// one before.
    #[must_use]
    pub fn now(&self) -> Option<(f64, f64)> {
        self.last
            .filter(|p| p.2.saturating_add(1) >= self.ticks)
            .map(|p| (p.0, p.1))
    }
}

/// One frame's fade: what every thing's target comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FadeView {
    /// The share of alpha taken away at full fade, in [0, 1].
    amount: f64,
    around: Around,
}

impl FadeView {
    /// `near`: Fade Only Near You's reach, `None` for the even fade. `ship`:
    /// this player's ship when it is up and on screen. `screen_h`: the camera
    /// view's height in world px.
    #[must_use]
    pub fn new(pct: u8, near: Option<Reach>, ship: Option<(f64, f64)>, screen_h: f64) -> Self {
        let amount = (f64::from(pct) / 100.0).clamp(0.0, 1.0);
        let around = match (near, ship) {
            (None, _) => Around::Everywhere,
            (Some(r), Some((x, y))) if screen_h.is_finite() && screen_h > 0.0 => {
                let full = (r.full * screen_h).max(0.0);
                Around::Ship {
                    x,
                    y,
                    full,
                    none: (r.none * screen_h).max(full),
                }
            }
            (Some(_), _) => Around::Nowhere,
        };
        Self { amount, around }
    }

    /// Partner Fade is Off.
    #[must_use]
    pub fn off(&self) -> bool {
        self.amount <= 0.0
    }

    /// The factor a thing at `(x, y)` is drawn at, before easing.
    #[must_use]
    pub fn target(&self, x: f64, y: f64) -> f64 {
        1.0 - self.amount * self.weight(x, y)
    }

    /// How much of the full fade applies at `(x, y)`, in [0, 1].
    fn weight(&self, x: f64, y: f64) -> f64 {
        match self.around {
            Around::Everywhere => 1.0,
            Around::Nowhere => 0.0,
            Around::Ship {
                x: sx,
                y: sy,
                full,
                none,
            } => {
                let d = (x - sx).hypot(y - sy);
                if d <= full {
                    1.0
                } else if d >= none {
                    0.0
                } else {
                    let t = (none - d) / (none - full);
                    t * t * (3.0 - 2.0 * t)
                }
            }
        }
    }
}

/// A thing's factor this frame: `target`, reached from `prev` by at most
/// `dt_s` / [`EASE_S`]. `prev` is `None` for a thing new this frame.
#[must_use]
pub fn ease(prev: Option<f64>, target: f64, dt_s: f64) -> f64 {
    let Some(p) = prev.filter(|p| p.is_finite()) else {
        return target;
    };
    let max = (dt_s.max(0.0) / EASE_S).min(1.0);
    p + (target - p).clamp(-max, max)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_ships_place_ages_by_running_ticks_not_time() {
        let mut p = ShipPlace::default();
        p.tick(true);
        p.read(1.0, 2.0, true);
        assert_eq!(p.now(), Some((1.0, 2.0)), "read this tick");
        p.tick(true);
        assert_eq!(
            p.now(),
            Some((1.0, 2.0)),
            "read the tick before (a long one or not)"
        );
        p.tick(false);
        assert_eq!(p.now(), Some((1.0, 2.0)), "a frozen tick does not age it");
        p.tick(true);
        assert_eq!(p.now(), None, "its step missed a running tick: gone");
        p.read(3.0, 4.0, false);
        assert_eq!(p.now(), None, "down or not drawn");
    }

    use super::*;

    const H: f64 = 1000.0;

    fn near_at(ship: (f64, f64)) -> FadeView {
        FadeView::new(60, Some(NEAR), Some(ship), H)
    }

    #[test]
    fn the_row_goes_round_its_three_values_and_says_which_way() {
        assert_eq!(step(0, 1), 35);
        assert_eq!(step(35, 1), 60);
        assert_eq!(step(60, 1), 0);
        assert_eq!(step(0, -1), 60);
        assert_eq!(step(35, -1), 0);
        assert_eq!(label(0), "Off");
        assert_eq!(label(35), "35% Fainter");
        assert_eq!(label(60), "60% Fainter");
        assert_eq!(pct_from_config(60), (60, None));
        let (p, w) = pct_from_config(50);
        assert_eq!(p, 60);
        assert!(w.unwrap().contains("50"));
        assert_eq!(pct_from_config(-5).0, 0);
        assert_eq!(pct_from_config(1000).0, 60);
        assert_eq!(DEFAULT_PCT, 60, "drawn at 40 %");
    }

    #[test]
    fn the_even_fade_is_the_same_everywhere() {
        let v = FadeView::new(35, None, None, H);
        for (x, y) in [(0.0, 0.0), (5000.0, -3000.0)] {
            assert!((v.target(x, y) - 0.65).abs() < 1e-12);
        }
        let v = FadeView::new(60, None, Some((0.0, 0.0)), H);
        assert!((v.target(9e9, 0.0) - 0.40).abs() < 1e-12);
        assert!(FadeView::new(0, None, None, H).off());
        assert!(
            (FadeView::new(0, Some(NEAR), Some((0.0, 0.0)), H).target(0.0, 0.0) - 1.0).abs()
                < 1e-12
        );
    }

    #[test]
    fn near_the_ship_full_far_none_and_smooth_between() {
        let v = near_at((100.0, 100.0));
        // Full within 0.2 of the screen's height (200 px), none from 0.4.
        assert!((v.target(100.0, 100.0) - 0.4).abs() < 1e-12);
        assert!((v.target(300.0, 100.0) - 0.4).abs() < 1e-12);
        assert!((v.target(500.0, 100.0) - 1.0).abs() < 1e-12);
        assert!((v.target(100.0, 2000.0) - 1.0).abs() < 1e-12);
        assert!((v.target(400.0, 100.0) - 0.7).abs() < 1e-12);
        // Monotonic, with no step anywhere.
        let mut last = v.target(100.0, 100.0);
        for d in 1..=600 {
            let f = v.target(100.0 + f64::from(d), 100.0);
            assert!(f >= last - 1e-12, "falls at {d}");
            assert!(f - last < 0.006, "steps at {d}: {last} -> {f}");
            last = f;
        }
    }

    #[test]
    fn the_reach_follows_the_screen_s_zoom() {
        let close = FadeView::new(60, Some(NEAR), Some((0.0, 0.0)), 1000.0);
        let wide = FadeView::new(60, Some(NEAR), Some((0.0, 0.0)), 2000.0);
        assert!(close.target(300.0, 0.0) > wide.target(300.0, 0.0));
        assert!((wide.target(400.0, 0.0) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn without_a_ship_of_yours_nothing_fades_near_it() {
        let v = FadeView::new(60, Some(NEAR), None, H);
        assert!((v.target(0.0, 0.0) - 1.0).abs() < 1e-12);
        assert!(!v.off(), "the things faded before ease back");
        let v = FadeView::new(60, Some(NEAR), Some((0.0, 0.0)), f64::NAN);
        assert!((v.target(0.0, 0.0) - 1.0).abs() < 1e-12);
        let v = FadeView::new(60, None, None, f64::NAN);
        assert!(
            (v.target(0.0, 0.0) - 0.4).abs() < 1e-12,
            "even: no ship needed"
        );
    }

    #[test]
    fn across_the_wrapping_edge_is_far() {
        // A few px apart through the wrap of a 2304 px room, far apart on
        // screen.
        let v = FadeView::new(60, Some(NEAR), Some((5.0, 600.0)), 1296.0);
        assert!((v.target(2300.0, 600.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_jump_of_the_ship_eases_instead_of_stepping() {
        let dt = 1.0 / 60.0;
        assert!(
            (ease(None, 0.4, dt) - 0.4).abs() < 1e-12,
            "a new thing starts at its target"
        );
        // The target jumps from 0.4 to 1.
        let mut f = 0.4;
        let mut frames = 0;
        while f < 1.0 - 1e-9 && frames < 100 {
            let next = ease(Some(f), 1.0, dt);
            assert!(next - f <= dt / EASE_S + 1e-12);
            f = next;
            frames += 1;
        }
        // 0.6 of the way at 0.25 s for all of it: 9 frames at 60 fps.
        assert!((9..=10).contains(&frames), "{frames}");
        assert!(
            (ease(Some(0.7), 0.4, 10.0) - 0.4).abs() < 1e-12,
            "a long frame lands"
        );
        assert!((ease(Some(f64::NAN), 0.4, dt) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn the_ship_s_own_parts_are_not_faded() {
        assert!(is_ship_part(&["oPlayerTrailL", "oPlayerTrails", "oTrail"]));
        assert!(is_ship_part(&[
            "oSanctuaryIndicator",
            "oPlayerShieldEffect",
            "oPlayerShield"
        ]));
        assert!(is_ship_part(&["oPlayerGlow", "oEffect"]));
        assert!(
            !is_ship_part(&["oPlayerVisibility", "oEffect"]),
            "the halo fades"
        );
        assert!(!is_ship_part(&["oConstructSwarm", "oPlayerConstruct"]));
        assert!(!is_ship_part(&["oDynamicTrail", "oTrail"]));
    }
}
