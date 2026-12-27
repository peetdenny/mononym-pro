//! Tuning systems: maps scale degrees to absolute pitch in cents.

use serde::{Deserialize, Serialize};
use std::ops::Add;

/// Absolute pitch in cents, where 6900 cents is A4 = 440 Hz (MIDI note 69).
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Cents(pub f64);

impl Cents {
    pub const A4: Self = Self(6900.0);

    /// Middle C in 12-EDO, the default root.
    pub const C4: Self = Self(6000.0);

    pub fn from_hz(hz: f64) -> Self {
        Self(Self::A4.0 + 1200.0 * (hz / 440.0).log2())
    }

    pub fn hz(self) -> f64 {
        440.0 * 2f64.powf((self.0 - Self::A4.0) / 1200.0)
    }

    pub fn from_midi_note(note: f64) -> Self {
        Self(Self::A4.0 + (note - 69.0) * 100.0)
    }

    pub fn midi_note(self) -> f64 {
        69.0 + (self.0 - Self::A4.0) / 100.0
    }
}

impl Add for Cents {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

/// A frequency ratio such as 3/2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ratio {
    pub num: u32,
    pub den: u32,
}

impl Ratio {
    pub const UNISON: Self = Self { num: 1, den: 1 };

    pub fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    pub fn cents(self) -> f64 {
        1200.0 * (self.num as f64 / self.den as f64).log2()
    }
}

/// A tuning maps an integer scale degree to a pitch.
///
/// Degree 0 is the tuning's root (the reference frequency). Degrees above and
/// below wrap by one period, an octave (1200 cents) for every tuning here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TuningSystem {
    /// Equal divisions of the octave, e.g. 19-EDO or 24-EDO.
    EqualTemperament { divisions: u32, reference_hz: f64 },
    /// Just intonation from ratios within one octave, starting at 1/1.
    JustIntonation {
        ratios: Vec<Ratio>,
        reference_hz: f64,
    },
}

impl Default for TuningSystem {
    fn default() -> Self {
        Self::EqualTemperament {
            divisions: 12,
            reference_hz: Cents::C4.hz(),
        }
    }
}

impl TuningSystem {
    /// The scale's steps within one period, in cents.
    pub fn steps(&self) -> Vec<f64> {
        match self {
            Self::EqualTemperament { divisions, .. } => {
                let divisions = (*divisions).max(1);
                (0..divisions)
                    .map(|i| i as f64 * 1200.0 / divisions as f64)
                    .collect()
            }
            Self::JustIntonation { ratios, .. } => ratios.iter().map(|r| r.cents()).collect(),
        }
    }

    pub fn reference_hz(&self) -> f64 {
        match self {
            Self::EqualTemperament { reference_hz, .. }
            | Self::JustIntonation { reference_hz, .. } => *reference_hz,
        }
    }

    /// Cents in one period (an octave).
    pub fn period_cents(&self) -> f64 {
        1200.0
    }

    /// Number of scale degrees in one period.
    pub fn len(&self) -> usize {
        self.steps().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A tuning whose only degree is `pitch`. The piano roll uses one of these
    /// per row to snap notes to a chromatic axis.
    pub fn only(pitch: Cents) -> Self {
        Self::EqualTemperament {
            divisions: 1,
            reference_hz: pitch.hz(),
        }
    }

    /// Pitch of a scale degree. Degree 0 is the root; negative degrees descend.
    pub fn pitch(&self, degree: i32) -> Cents {
        let steps = self.steps();
        if steps.is_empty() {
            return Cents::from_hz(self.reference_hz());
        }
        let len = steps.len() as i32;
        let octave = degree.div_euclid(len);
        let index = degree.rem_euclid(len) as usize;
        let offset = octave as f64 * self.period_cents() + steps[index];
        Cents::from_hz(self.reference_hz()) + Cents(offset)
    }

    /// Nearest scale degree to a pitch, unclamped.
    pub fn nearest_degree(&self, pitch: Cents) -> i32 {
        let steps = self.steps();
        let len = steps.len() as i32;
        if len == 0 {
            return 0;
        }
        let relative = pitch.0 - Cents::from_hz(self.reference_hz()).0;
        let octave = (relative / self.period_cents()).floor() as i32;
        let within = relative - octave as f64 * self.period_cents();
        let mut best = 0usize;
        for (i, step) in steps.iter().enumerate() {
            if (step - within).abs() < (steps[best] - within).abs() {
                best = i;
            }
        }
        // The next octave's root may be nearer than the last step.
        if self.period_cents() - within < (steps[best] - within).abs() {
            return (octave + 1) * len;
        }
        octave * len + best as i32
    }

    /// Nearest scale degree to a pitch, for mapping clicks on the piano roll
    /// back to notes.
    pub fn degree_at(&self, pitch: Cents) -> i32 {
        self.nearest_degree(pitch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_edo_matches_midi() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 12,
            reference_hz: Cents::C4.hz(),
        };
        assert!((tuning.pitch(0).hz() - Cents::C4.hz()).abs() < 1e-9);
        // Nine degrees above C4 is A4.
        assert!((tuning.pitch(9).hz() - 440.0).abs() < 1e-9);
        assert!((tuning.pitch(12).hz() - 2.0 * Cents::C4.hz()).abs() < 1e-9);
        assert!((tuning.pitch(-12).hz() - Cents::C4.hz() / 2.0).abs() < 1e-9);
    }

    #[test]
    fn nineteen_edo_step_size() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 19,
            reference_hz: 440.0,
        };
        let step = tuning.pitch(1).0 - tuning.pitch(0).0;
        assert!((step - 1200.0 / 19.0).abs() < 1e-9);
        assert!((tuning.pitch(19).0 - tuning.pitch(0).0 - 1200.0).abs() < 1e-9);
    }

    #[test]
    fn just_major_third() {
        let tuning = TuningSystem::JustIntonation {
            ratios: vec![Ratio::new(1, 1), Ratio::new(9, 8), Ratio::new(5, 4)],
            reference_hz: Cents::C4.hz(),
        };
        let third = tuning.pitch(2).hz();
        assert!((third - tuning.reference_hz() * 1.25).abs() < 1e-9);
    }

    #[test]
    fn cents_round_trips_frequency() {
        for hz in [55.0, Cents::C4.hz(), 440.0, 1000.0] {
            assert!((Cents::from_hz(hz).hz() - hz).abs() < 1e-9);
        }
    }

    #[test]
    fn degree_at_inverts_pitch() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 19,
            reference_hz: 440.0,
        };
        for degree in -25..25 {
            assert_eq!(tuning.degree_at(tuning.pitch(degree)), degree);
        }
    }

    #[test]
    fn nearest_degree_snaps_between_steps() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 12,
            reference_hz: Cents::C4.hz(),
        };
        // 40 cents above C4 is closer to degree 0 than degree 1.
        assert_eq!(tuning.nearest_degree(Cents(Cents::C4.0 + 40.0)), 0);
        // 70 cents above C4 is closer to degree 1.
        assert_eq!(tuning.nearest_degree(Cents(Cents::C4.0 + 70.0)), 1);
    }

    #[test]
    fn single_degree_tuning() {
        let tuning = TuningSystem::only(Cents::A4);
        assert_eq!(tuning.len(), 1);
        assert!((tuning.pitch(0).hz() - 440.0).abs() < 1e-9);
        assert!((tuning.pitch(1).hz() - 880.0).abs() < 1e-9);
        assert_eq!(tuning.nearest_degree(Cents::A4), 0);
    }

    #[test]
    fn the_nearest_degree_can_be_the_next_octave() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 5,
            reference_hz: Cents::C4.hz(),
        };
        assert_eq!(tuning.nearest_degree(Cents(Cents::C4.0 + 1190.0)), 5);
        assert_eq!(tuning.nearest_degree(Cents(Cents::C4.0 - 1.0)), 0);
    }
}
