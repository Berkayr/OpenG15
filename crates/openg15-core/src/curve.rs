//! Temperature → fan boost curve (piecewise linear).

/// One point of a fan curve: at `temp_c` degrees the fan boost is `boost` (0–100).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub temp_c: f32,
    pub boost: u8,
}

/// A fan curve. Points are kept sorted by temperature; boost never decreases
/// as temperature rises.
#[derive(Debug, Clone, PartialEq)]
pub struct FanCurve {
    points: Vec<Point>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CurveError {
    TooFewPoints,
    BoostOutOfRange,
    NotIncreasing,
}

impl FanCurve {
    /// Builds a curve from `(temp_c, boost)` pairs. Needs at least two points,
    /// strictly rising temperatures and a boost that never falls.
    pub fn new(pairs: &[(f32, u8)]) -> Result<Self, CurveError> {
        if pairs.len() < 2 {
            return Err(CurveError::TooFewPoints);
        }
        let mut points = Vec::with_capacity(pairs.len());
        for (i, &(temp_c, boost)) in pairs.iter().enumerate() {
            if boost > 100 {
                return Err(CurveError::BoostOutOfRange);
            }
            if i > 0 {
                let prev: &Point = &points[i - 1];
                if temp_c <= prev.temp_c || boost < prev.boost {
                    return Err(CurveError::NotIncreasing);
                }
            }
            points.push(Point { temp_c, boost });
        }
        Ok(Self { points })
    }

    /// Curve used on the reference G15 5530 since 12.12.2026: silent until 62 °C, full at 95 °C.
    pub fn g15_quiet() -> Self {
        Self::new(&[
            (62.0, 0),
            (75.0, 5),
            (82.0, 12),
            (88.0, 30),
            (92.0, 60),
            (95.0, 100),
        ])
        .expect("built-in curve is valid")
    }

    /// Curves for the five user modes, in UI order (Silent, Balanced, Gaming,
    /// Render / 3D, Battery). Each climbs to the mode's quiet ceiling, holds it
    /// across a wide band (steady noise, no hunting), and only goes past it
    /// near the thermal limit. See [`ModePolicy`] and `docs/fan-noise.md`.
    pub fn for_mode(index: usize) -> Self {
        let p = ModePolicy::for_mode(index);
        let (c, f) = (p.ceiling, p.full_c);
        // Hold the ceiling until 4 °C below `full_c`, then rise to 100 % at `full_c`.
        let hold_to = f - 4.0;
        let pts: Vec<(f32, u8)> = match index {
            // Silent: off until warm, then ~35 dB.
            0 => vec![(68.0, 0), (80.0, c), (hold_to, c), (f, 100)],
            // Gaming: keep it cool, spin up early to the ~45 dB gaming ceiling.
            2 => vec![(50.0, 10), (60.0, 35), (66.0, c), (hold_to, c), (f, 100)],
            // Render / 3D: reach the ~40 dB ceiling as soon as it warms, stay there.
            3 => vec![(55.0, 10), (65.0, c), (hold_to, c), (f, 100)],
            // Battery: like silent, fans cost battery too.
            4 => vec![(70.0, 0), (82.0, c), (hold_to, c), (f, 100)],
            // Balanced: up to ~39 dB.
            _ => vec![(62.0, 0), (72.0, 12), (80.0, c), (hold_to, c), (f, 100)],
        };
        Self::new(&pts).expect("built-in curve is valid")
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// Boost for a temperature: 0 below the first point, the last point's
    /// boost above the last point, linear in between (rounded).
    pub fn boost_at(&self, temp_c: f32) -> u8 {
        let first = self.points[0];
        if temp_c <= first.temp_c {
            return first.boost;
        }
        for w in self.points.windows(2) {
            let (a, b) = (w[0], w[1]);
            if temp_c <= b.temp_c {
                let f = (temp_c - a.temp_c) / (b.temp_c - a.temp_c);
                let v = a.boost as f32 + (b.boost as f32 - a.boost as f32) * f;
                return v.round().clamp(0.0, 100.0) as u8;
            }
        }
        self.points[self.points.len() - 1].boost
    }
}

/// Per-mode limits behind the curves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModePolicy {
    /// Highest boost used in normal operation (the "doesn't bother you" level).
    pub ceiling: u8,
    /// Smoothed temperature at which the controller takes over from firmware.
    pub enter_c: f32,
    /// Temperature at which the fans reach full speed (chosen 20.12.2026).
    pub full_c: f32,
}

impl ModePolicy {
    pub fn for_mode(index: usize) -> Self {
        match index {
            0 => Self {
                ceiling: 10,
                enter_c: 70.0,
                full_c: 90.0,
            },
            2 => Self {
                ceiling: 60,
                enter_c: 55.0,
                full_c: 75.0,
            },
            3 => Self {
                ceiling: 35,
                enter_c: 58.0,
                full_c: 85.0,
            },
            4 => Self {
                ceiling: 10,
                enter_c: 72.0,
                full_c: 90.0,
            },
            _ => Self {
                ceiling: 30,
                enter_c: 66.0,
                full_c: 90.0,
            },
        }
    }
}

/// Estimated fan noise in dB(A) for a boost level on the G15 5530.
///
/// Measured on the reference G15 5530 (custom profile, 20.12.2026): rpm ≈ 2250 + 27.6·boost
/// (CPU fan). Noise from the fan law L = L₀ + 50·log10(rpm/rpm₀), anchored at
/// about 50 dB(A) for full speed (Notebookcheck: G15 5530 load maximum just
/// under 50 dB(A)). An estimate (±2–3 dB), not a measurement.
pub fn noise_db(boost: u8) -> f32 {
    let rpm = 2250.0 + 27.6 * f32::from(boost.min(100));
    50.0 + 50.0 * (rpm / 5010.0).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_and_clamps() {
        let c = FanCurve::g15_quiet();
        assert_eq!(c.boost_at(40.0), 0);
        assert_eq!(c.boost_at(62.0), 0);
        assert_eq!(c.boost_at(68.5), 3); // halfway 0→5, rounded
        assert_eq!(c.boost_at(88.0), 30);
        assert_eq!(c.boost_at(90.0), 45);
        assert_eq!(c.boost_at(120.0), 100);
    }

    #[test]
    fn mode_curves_hold_their_ceiling_then_go_full() {
        for m in 0..5 {
            let c = FanCurve::for_mode(m);
            let ceil = ModePolicy::for_mode(m).ceiling;
            let full = ModePolicy::for_mode(m).full_c;
            let max_normal = (40..=(full as i32 - 4))
                .map(|t| c.boost_at(t as f32))
                .max()
                .unwrap();
            assert_eq!(max_normal, ceil, "mode {m}");
            assert_eq!(c.boost_at(full), 100, "mode {m}");
            assert!(c.boost_at(full - 1.0) < 100, "mode {m}");
        }
        let at = |m, t| FanCurve::for_mode(m).boost_at(t);
        for t in [60.0, 70.0, 80.0] {
            assert!(at(0, t) <= at(1, t) && at(1, t) <= at(2, t), "{t}");
        }
        let full = |m| ModePolicy::for_mode(m).full_c;
        assert_eq!(
            (full(0), full(1), full(3), full(2)),
            (90.0, 90.0, 85.0, 75.0)
        );
        assert!(at(3, 62.0) > at(1, 62.0)); // render moves air early
    }

    #[test]
    fn noise_estimate_matches_the_table() {
        assert!((noise_db(0) - 32.6).abs() < 0.3, "{}", noise_db(0));
        assert!((noise_db(30) - 39.4).abs() < 0.3, "{}", noise_db(30));
        assert!((noise_db(60) - 44.6).abs() < 0.3, "{}", noise_db(60));
        assert!((noise_db(100) - 50.0).abs() < 0.1);
    }

    #[test]
    fn rejects_bad_curves() {
        assert_eq!(FanCurve::new(&[(50.0, 0)]), Err(CurveError::TooFewPoints));
        assert_eq!(
            FanCurve::new(&[(50.0, 0), (60.0, 101)]),
            Err(CurveError::BoostOutOfRange)
        );
        assert_eq!(
            FanCurve::new(&[(60.0, 0), (50.0, 10)]),
            Err(CurveError::NotIncreasing)
        );
        assert_eq!(
            FanCurve::new(&[(50.0, 20), (60.0, 10)]),
            Err(CurveError::NotIncreasing)
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomMode {
    pub name: String,
    pub icon: String,
    pub points: Vec<(u8, u8)>,
}

impl CustomMode {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=24).contains(&self.name.chars().count())
            || self
                .name
                .chars()
                .any(|c| c.is_control() || matches!(c, '=' | '\u{2028}' | '\u{2029}'))
        {
            return Err("invalid mode name".into());
        }
        if !self.icon.is_empty() && !valid_emoji(&self.icon) {
            return Err("invalid mode icon".into());
        }
        if !(2..=8).contains(&self.points.len())
            || self
                .points
                .iter()
                .any(|&(t, b)| !(30..=100).contains(&t) || b > 100)
            || self
                .points
                .windows(2)
                .any(|p| p[0].0 >= p[1].0 || p[0].1 > p[1].1)
        {
            return Err("invalid curve points".into());
        }
        Ok(())
    }

    pub fn curve(&self) -> Result<FanCurve, String> {
        self.validate()?;
        FanCurve::new(
            &self
                .points
                .iter()
                .map(|&(t, b)| (f32::from(t), b))
                .collect::<Vec<_>>(),
        )
        .map_err(|e| format!("{e:?}"))
    }

    pub fn config(&self) -> Result<crate::ControllerConfig, String> {
        let curve = self.curve()?;
        let enter = f32::from(self.points[0].0);
        Ok(crate::ControllerConfig {
            curve,
            enter_c: enter,
            exit_c: (enter - 10.0).max(0.0),
            ..Default::default()
        })
    }
}

fn valid_emoji(icon: &str) -> bool {
    use icu_properties::{
        CodePointSetData, EmojiSetData,
        props::{BasicEmoji, Emoji, EmojiModifier, EmojiModifierBase, RegionalIndicator},
    };
    use unicode_segmentation::UnicodeSegmentation;
    if icon.len() > 16 || icon.graphemes(true).count() != 1 {
        return false;
    }
    let basic = EmojiSetData::new::<BasicEmoji>();
    let emoji = CodePointSetData::new::<Emoji>();
    let modifier = CodePointSetData::new::<EmojiModifier>();
    let base = CodePointSetData::new::<EmojiModifierBase>();
    let regional = CodePointSetData::new::<RegionalIndicator>();
    icon.split('\u{200d}').all(|part| {
        if basic.contains_str(part) {
            return true;
        }
        let chars = part.chars().collect::<Vec<_>>();
        let key = |c: char| c.is_ascii_digit() || matches!(c, '#' | '*');
        match chars.as_slice() {
            [c] => emoji.contains(*c) && !key(*c) && !regional.contains(*c),
            [a, b] => {
                (base.contains(*a) && modifier.contains(*b))
                    || (regional.contains(*a) && regional.contains(*b))
                    || (key(*a) && *b == '\u{20e3}')
            }
            [a, '\u{fe0f}', b] => {
                (base.contains(*a) && modifier.contains(*b)) || (key(*a) && *b == '\u{20e3}')
            }
            _ => false,
        }
    })
}
