//! The tuning the app is using: one of the built-ins, or a definition that
//! came from a project file. Pure, so it can be tested without a UI.

use mononym_core::scale::Scale;
use mononym_core::tuning::{Cents, Ratio, TuningSystem};

use crate::project::ProjectTuning;

/// Largest number of degrees per octave a project may define. 72-EDO is the
/// finest tuning in common use, and more rows than this don't fit a roll.
pub const MAX_DEGREES: usize = 72;

/// Lowest and highest root frequency accepted from a file.
const REFERENCE_RANGE: std::ops::RangeInclusive<f64> = 20.0..=2000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuningKind {
    Edo12,
    Edo19,
    Edo24,
    Edo31,
    JustMajor,
}

impl TuningKind {
    pub const ALL: [Self; 5] = [
        Self::Edo12,
        Self::Edo19,
        Self::Edo24,
        Self::Edo31,
        Self::JustMajor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Edo12 => "12-EDO",
            Self::Edo19 => "19-EDO",
            Self::Edo24 => "24-EDO",
            Self::Edo31 => "31-EDO",
            Self::JustMajor => "Just major",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Edo12 => "edo12",
            Self::Edo19 => "edo19",
            Self::Edo24 => "edo24",
            Self::Edo31 => "edo31",
            Self::JustMajor => "just-major",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    pub fn system(self) -> TuningSystem {
        let reference_hz = Cents::C4.hz();
        match self {
            Self::JustMajor => TuningSystem::JustIntonation {
                ratios: vec![
                    Ratio::new(1, 1),
                    Ratio::new(9, 8),
                    Ratio::new(5, 4),
                    Ratio::new(4, 3),
                    Ratio::new(3, 2),
                    Ratio::new(5, 3),
                    Ratio::new(15, 8),
                ],
                reference_hz,
            },
            Self::Edo12 | Self::Edo19 | Self::Edo24 | Self::Edo31 => {
                let divisions = match self {
                    Self::Edo12 => 12,
                    Self::Edo19 => 19,
                    Self::Edo24 => 24,
                    _ => 31,
                };
                TuningSystem::EqualTemperament {
                    divisions,
                    reference_hz,
                }
            }
        }
    }
}

/// The tuning in use, with the built-in it is, if it is one.
#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    pub builtin: Option<TuningKind>,
    pub id: String,
    pub system: TuningSystem,
    /// The seven notes to play. `None` if the tuning has fewer.
    pub scale: Option<Scale>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self::builtin(TuningKind::Edo19)
    }
}

impl Tuning {
    pub fn builtin(kind: TuningKind) -> Self {
        let system = kind.system();
        Self {
            builtin: Some(kind),
            id: kind.id().to_string(),
            scale: Scale::nearest_major(&system),
            system,
        }
    }

    /// The tuning a project was saved with. Its saved definition wins, so a
    /// piece reopens exactly as it was written even if the built-ins change
    /// or the tuning was never one of them. Without a usable definition the
    /// id picks a built-in, and failing that the default. A missing or
    /// unusable scale becomes the one nearest major.
    pub fn from_project(saved: &ProjectTuning) -> Self {
        let mut tuning = Self::without_saved_scale(saved);
        if let Some(scale) = Scale::new(&saved.scale, tuning.system.len()) {
            tuning.scale = Some(scale);
        }
        tuning
    }

    fn without_saved_scale(saved: &ProjectTuning) -> Self {
        let Some(system) = definition(saved) else {
            return TuningKind::from_id(&saved.id)
                .map(Self::builtin)
                .unwrap_or_default();
        };
        let builtin = TuningKind::ALL
            .into_iter()
            .find(|kind| same_tuning(&kind.system(), &system));
        Self {
            builtin,
            id: builtin.map_or_else(|| saved.id.clone(), |kind| kind.id().to_string()),
            scale: Scale::nearest_major(&system),
            system,
        }
    }

    pub fn to_project(&self) -> ProjectTuning {
        let scale = self
            .scale
            .map_or_else(Vec::new, |scale| scale.degrees().to_vec());
        match &self.system {
            TuningSystem::EqualTemperament {
                divisions,
                reference_hz,
            } => ProjectTuning {
                id: self.id.clone(),
                divisions: Some(*divisions),
                ratios: None,
                reference_hz: *reference_hz,
                scale,
            },
            TuningSystem::JustIntonation {
                ratios,
                reference_hz,
            } => ProjectTuning {
                id: self.id.clone(),
                divisions: None,
                ratios: Some(ratios.iter().map(|ratio| (ratio.num, ratio.den)).collect()),
                reference_hz: *reference_hz,
                scale,
            },
        }
    }

    pub fn label(&self) -> String {
        if let Some(kind) = self.builtin {
            return kind.label().to_string();
        }
        match &self.system {
            TuningSystem::EqualTemperament { divisions, .. } => format!("{divisions}-EDO"),
            TuningSystem::JustIntonation { ratios, .. } => format!("Just, {} notes", ratios.len()),
        }
    }

    pub fn info(&self) -> String {
        let shape = match &self.system {
            TuningSystem::EqualTemperament { divisions, .. } => format!(
                "{divisions} equal steps per octave · {:.2}¢ per step",
                1200.0 / f64::from(*divisions)
            ),
            TuningSystem::JustIntonation { ratios, .. } => {
                let span = ratios.last().map(|ratio| ratio.cents()).unwrap_or(0.0);
                format!(
                    "{} just ratios within an octave · {span:.1}¢ span",
                    ratios.len()
                )
            }
        };
        if self.builtin.is_some() {
            shape
        } else {
            format!(
                "{shape} · root {:.2} Hz · from this project's file",
                self.system.reference_hz()
            )
        }
    }
}

/// The saved definition as a tuning, if it is complete and makes sense.
fn definition(saved: &ProjectTuning) -> Option<TuningSystem> {
    let reference_hz = saved.reference_hz;
    if !reference_hz.is_finite() || !REFERENCE_RANGE.contains(&reference_hz) {
        return None;
    }
    match (&saved.divisions, &saved.ratios) {
        (Some(divisions), None) => {
            let divisions = *divisions;
            (1..=MAX_DEGREES as u32).contains(&divisions).then_some(
                TuningSystem::EqualTemperament {
                    divisions,
                    reference_hz,
                },
            )
        }
        (None, Some(pairs)) => {
            let mut ratios: Vec<Ratio> = pairs
                .iter()
                .map(|&(num, den)| Ratio::new(num, den))
                .collect();
            // Every ratio must lie within one octave, from 1/1 up to but not
            // including 2/1, or degrees would overlap the next octave.
            let in_octave = |ratio: &Ratio| {
                ratio.den > 0 && ratio.num >= ratio.den && ratio.num < 2 * ratio.den
            };
            if ratios.is_empty() || ratios.len() > MAX_DEGREES || !ratios.iter().all(in_octave) {
                return None;
            }
            ratios.sort_by(|a, b| a.cents().total_cmp(&b.cents()));
            ratios.dedup_by(|a, b| (a.cents() - b.cents()).abs() < 1e-9);
            (ratios[0] == Ratio::UNISON).then_some(TuningSystem::JustIntonation {
                ratios,
                reference_hz,
            })
        }
        _ => None,
    }
}

fn same_tuning(a: &TuningSystem, b: &TuningSystem) -> bool {
    let close = (a.reference_hz() - b.reference_hz()).abs() < 1e-6;
    close
        && match (a, b) {
            (
                TuningSystem::EqualTemperament { divisions: x, .. },
                TuningSystem::EqualTemperament { divisions: y, .. },
            ) => x == y,
            (
                TuningSystem::JustIntonation { ratios: x, .. },
                TuningSystem::JustIntonation { ratios: y, .. },
            ) => x == y,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(id: &str, divisions: Option<u32>, ratios: Option<Vec<(u32, u32)>>) -> ProjectTuning {
        ProjectTuning {
            id: id.to_string(),
            divisions,
            ratios,
            reference_hz: Cents::C4.hz(),
            scale: Vec::new(),
        }
    }

    #[test]
    fn a_scale_round_trips_and_a_bad_one_becomes_nearest_major() {
        let mut tuning = Tuning::builtin(TuningKind::Edo19);
        let major = tuning.scale;
        tuning.scale = major.map(|scale| scale.moved_to(5, &tuning.system));
        assert_ne!(tuning.scale, major);
        let mut file = tuning.to_project();
        assert_eq!(Tuning::from_project(&file), tuning);
        for bad in [vec![], vec![0, 3, 6], vec![0, 3, 6, 8, 11, 14, 19]] {
            file.scale = bad;
            assert_eq!(Tuning::from_project(&file).scale, major);
        }
    }

    #[test]
    fn built_ins_round_trip() {
        for kind in TuningKind::ALL {
            let tuning = Tuning::builtin(kind);
            assert_eq!(Tuning::from_project(&tuning.to_project()), tuning);
        }
    }

    #[test]
    fn unknown_edo_loads_from_its_definition() {
        let tuning = Tuning::from_project(&saved("edo53", Some(53), None));
        assert_eq!(tuning.builtin, None);
        assert_eq!(tuning.system.len(), 53);
        assert_eq!(tuning.label(), "53-EDO");
        // And it saves back unchanged.
        let mut file = saved("edo53", Some(53), None);
        file.scale = vec![0, 9, 18, 22, 31, 40, 49];
        assert_eq!(tuning.to_project(), file);
    }

    #[test]
    fn unknown_just_tuning_loads_from_its_definition() {
        let pentatonic = vec![(1, 1), (9, 8), (5, 4), (3, 2), (5, 3)];
        let tuning = Tuning::from_project(&saved("just-pentatonic", None, Some(pentatonic)));
        assert_eq!(tuning.builtin, None);
        assert_eq!(tuning.system.len(), 5);
        let fifth = tuning.system.pitch(3).hz() / tuning.system.reference_hz();
        assert!((fifth - 1.5).abs() < 1e-9);
        assert_eq!(tuning.label(), "Just, 5 notes");
    }

    #[test]
    fn saved_reference_pitch_is_kept() {
        let mut file = saved("edo19", Some(19), None);
        file.reference_hz = 220.0;
        let tuning = Tuning::from_project(&file);
        // 19-EDO on A3 is not the built-in 19-EDO on C4.
        assert_eq!(tuning.builtin, None);
        assert!((tuning.system.pitch(0).hz() - 220.0).abs() < 1e-9);
        assert_eq!(tuning.id, "edo19");
    }

    #[test]
    fn definition_wins_over_a_mismatched_id() {
        // A file that says "edo12" but defines 31 divisions plays 31.
        let tuning = Tuning::from_project(&saved("edo12", Some(31), None));
        assert_eq!(tuning.builtin, Some(TuningKind::Edo31));
        assert_eq!(tuning.system.len(), 31);
    }

    #[test]
    fn just_ratios_are_sorted_and_deduplicated() {
        let tuning = Tuning::from_project(&saved(
            "mine",
            None,
            Some(vec![(3, 2), (1, 1), (5, 4), (10, 8)]),
        ));
        assert_eq!(
            tuning.system,
            TuningSystem::JustIntonation {
                ratios: vec![Ratio::new(1, 1), Ratio::new(5, 4), Ratio::new(3, 2)],
                reference_hz: Cents::C4.hz(),
            }
        );
    }

    #[test]
    fn bad_definitions_fall_back_on_the_id_then_the_default() {
        let bad = [
            saved("edo24", Some(0), None),
            saved("edo24", Some(500), None),
            saved("edo24", None, Some(vec![])),
            saved("edo24", None, Some(vec![(1, 0)])),
            saved("edo24", None, Some(vec![(9, 8), (5, 4)])), // no 1/1
            saved("edo24", None, Some(vec![(1, 1), (3, 1)])), // past the octave
            saved("edo24", Some(24), Some(vec![(1, 1)])),     // both
            saved("edo24", None, None),
        ];
        for file in &bad {
            assert_eq!(
                Tuning::from_project(file),
                Tuning::builtin(TuningKind::Edo24),
                "{file:?}"
            );
        }
        let mut nan = saved("edo24", Some(24), None);
        nan.reference_hz = f64::NAN;
        assert_eq!(
            Tuning::from_project(&nan),
            Tuning::builtin(TuningKind::Edo24)
        );
        assert_eq!(
            Tuning::from_project(&saved("nonsense", None, None)),
            Tuning::default()
        );
    }
}
