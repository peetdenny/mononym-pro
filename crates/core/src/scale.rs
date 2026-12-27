//! A scale: the seven notes of a tuning to play, out of all it has.

use crate::tuning::{Cents, TuningSystem};

/// Notes in a scale, one for each white key of an octave.
pub const SCALE_NOTES: usize = 7;

/// The C major scale on a piano, in cents above C.
const MAJOR: [f64; SCALE_NOTES] = [0.0, 200.0, 400.0, 500.0, 700.0, 900.0, 1100.0];

/// Seven degrees within one octave of a tuning, lowest first. The first is
/// always 0, the tuning's root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale([u16; SCALE_NOTES]);

impl Scale {
    /// A scale from its degrees, if they make one in a tuning of `len`
    /// notes: seven, rising from 0, all within the octave.
    pub fn new(degrees: &[u16], len: usize) -> Option<Self> {
        let degrees: [u16; SCALE_NOTES] = degrees.try_into().ok()?;
        let rising = degrees.windows(2).all(|pair| pair[0] < pair[1]);
        let fits = degrees[0] == 0 && usize::from(degrees[SCALE_NOTES - 1]) < len;
        (rising && fits).then_some(Self(degrees))
    }

    /// The notes nearest a major scale. `None` for a tuning with fewer than
    /// seven notes.
    pub fn nearest_major(tuning: &TuningSystem) -> Option<Self> {
        let len = tuning.len();
        if len < SCALE_NOTES {
            return None;
        }
        let root = tuning.pitch(0);
        let mut degrees = [0u16; SCALE_NOTES];
        for index in 1..SCALE_NOTES {
            let nearest = tuning.nearest_degree(root + Cents(MAJOR[index]));
            // Two notes can want the same degree where the tuning is coarse,
            // so leave room for the ones on either side.
            let lowest = i32::from(degrees[index - 1]) + 1;
            let highest = (len - (SCALE_NOTES - index)) as i32;
            degrees[index] = nearest.clamp(lowest, highest) as u16;
        }
        Some(Self(degrees))
    }

    pub fn degrees(&self) -> &[u16; SCALE_NOTES] {
        &self.0
    }

    /// Whether a degree of a tuning of `len` notes is in the scale, in any
    /// octave.
    pub fn contains(&self, degree: i32, len: usize) -> bool {
        let within = degree.rem_euclid(len.max(1) as i32);
        self.0.iter().any(|note| i32::from(*note) == within)
    }

    /// Brings `degree` into the scale by moving the nearest note to it, so
    /// there are always seven. The root never moves, and a note already in
    /// the scale stays as it is.
    pub fn moved_to(&self, degree: u16, tuning: &TuningSystem) -> Self {
        let mut notes = self.0;
        if usize::from(degree) >= tuning.len() || notes.contains(&degree) {
            return *self;
        }
        let distance =
            |note: u16| (tuning.pitch(i32::from(note)).0 - tuning.pitch(i32::from(degree)).0).abs();
        // Only a neighbour can be nearest, so the order never changes.
        let mut nearest = 1;
        for index in 2..SCALE_NOTES {
            // The margin keeps a tie from depending on rounding.
            if distance(notes[index]) < distance(notes[nearest]) - 1e-6 {
                nearest = index;
            }
        }
        notes[nearest] = degree;
        Self(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::Ratio;

    fn edo(divisions: u32) -> TuningSystem {
        TuningSystem::EqualTemperament {
            divisions,
            reference_hz: Cents::C4.hz(),
        }
    }

    #[test]
    fn nearest_major_in_each_edo() {
        let cases = [
            (7, [0, 1, 2, 3, 4, 5, 6]),
            (12, [0, 2, 4, 5, 7, 9, 11]),
            (19, [0, 3, 6, 8, 11, 14, 17]),
            (24, [0, 4, 8, 10, 14, 18, 22]),
            (31, [0, 5, 10, 13, 18, 23, 28]),
        ];
        for (divisions, degrees) in cases {
            let scale = Scale::nearest_major(&edo(divisions)).unwrap();
            assert_eq!(scale.degrees(), &degrees, "{divisions}-EDO");
        }
        assert_eq!(Scale::nearest_major(&edo(5)), None);
    }

    #[test]
    fn nearest_major_is_a_scale_in_every_tuning() {
        for divisions in 7..=72 {
            let scale = Scale::nearest_major(&edo(divisions)).unwrap();
            assert_eq!(Scale::new(scale.degrees(), divisions as usize), Some(scale));
        }
        // Seven notes bunched together still give all seven.
        let bunched = TuningSystem::JustIntonation {
            ratios: (0..7).map(|step| Ratio::new(100 + step, 100)).collect(),
            reference_hz: 220.0,
        };
        let scale = Scale::nearest_major(&bunched).unwrap();
        assert_eq!(scale.degrees(), &[0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_new_note_moves_the_nearest_one() {
        let tuning = edo(19);
        let major = Scale::nearest_major(&tuning).unwrap();
        // The third, down one: a minor third.
        assert_eq!(
            major.moved_to(5, &tuning).degrees(),
            &[0, 3, 5, 8, 11, 14, 17]
        );
        assert_eq!(
            major.moved_to(18, &tuning).degrees(),
            &[0, 3, 6, 8, 11, 14, 18]
        );
        // Next to the root, the second moves: the root never does.
        assert_eq!(
            major.moved_to(1, &tuning).degrees(),
            &[0, 1, 6, 8, 11, 14, 17]
        );
        assert_eq!(major.moved_to(6, &tuning), major);
        assert_eq!(major.moved_to(19, &tuning), major);
    }

    #[test]
    fn any_move_keeps_a_valid_scale() {
        for divisions in [12, 19, 31] {
            let tuning = edo(divisions);
            let mut scale = Scale::nearest_major(&tuning).unwrap();
            // Every note, in a scattered order.
            for step in 0..divisions * 4 {
                let degree = (step * 5 % divisions) as u16;
                scale = scale.moved_to(degree, &tuning);
                assert!(scale.contains(i32::from(degree), divisions as usize));
                assert_eq!(Scale::new(scale.degrees(), divisions as usize), Some(scale));
            }
        }
    }

    #[test]
    fn bad_degrees_make_no_scale() {
        let bad: [&[u16]; 5] = [
            &[],
            &[0, 1, 2, 3, 4, 5],
            &[1, 2, 3, 4, 5, 6, 7],
            &[0, 2, 2, 5, 7, 9, 11],
            &[0, 2, 4, 5, 7, 9, 12],
        ];
        for degrees in bad {
            assert_eq!(Scale::new(degrees, 12), None, "{degrees:?}");
        }
    }

    #[test]
    fn contains_works_in_every_octave() {
        let scale = Scale::nearest_major(&edo(19)).unwrap();
        assert!(scale.contains(3, 19) && scale.contains(22, 19) && scale.contains(-16, 19));
        assert!(!scale.contains(4, 19) && !scale.contains(-1, 19));
    }
}
