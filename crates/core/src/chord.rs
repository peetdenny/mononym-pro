//! Chords: what they're called, which notes they hold, how a sequence is
//! arranged so it moves smoothly, and what pitch each note gets in a tuning.
//!
//! Chords are written for 12 notes per octave (semitones above C, and
//! intervals above the root), because that's how chord names work. The
//! tuning only comes in at the end, in [`pitch`].

use serde::{Deserialize, Serialize};

use crate::tuning::{Cents, TuningSystem};

/// The chords that belong to C major and A minor, so any of them fit
/// together.
pub const FAMILY: [Chord; 7] = [C, DM, EM, F, G, AM, Chord::new(11, ChordKind::Diminished)];

/// Most chords in one sequence.
pub const MAX_CHORDS: usize = 8;
/// How long a chord may last, in beats: half a bar to four bars.
pub const CHORD_BEATS: [u8; 4] = [2, 4, 8, 16];
/// Most notes one chord sounds, bass included.
pub const MAX_CHORD_NOTES: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChordKind {
    #[default]
    Major,
    Minor,
    Diminished,
    Sus2,
    Sus4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seventh {
    /// The bluesy one: C7.
    Minor,
    /// The dreamy one: Cmaj7.
    Major,
}

/// One chord of a sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chord {
    /// Semitones above C, 0 to 11.
    pub root: u8,
    pub kind: ChordKind,
    pub seventh: Option<Seventh>,
    pub ninth: bool,
    pub eleventh: bool,
    pub thirteenth: bool,
    pub beats: u8,
}

impl Default for Chord {
    fn default() -> Self {
        Self::new(0, ChordKind::Major)
    }
}

/// Every kind of chord, in the order they're offered.
pub const KINDS: [ChordKind; 5] = [
    ChordKind::Major,
    ChordKind::Minor,
    ChordKind::Diminished,
    ChordKind::Sus2,
    ChordKind::Sus4,
];

impl ChordKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Major => "Major",
            Self::Minor => "Minor",
            Self::Diminished => "Diminished",
            Self::Sus2 => "Sus 2",
            Self::Sus4 => "Sus 4",
        }
    }
}

/// A note that can be added to a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    Seventh,
    MajorSeventh,
    Ninth,
    Eleventh,
    Thirteenth,
}

impl Extra {
    pub const ALL: [Self; 5] = [
        Self::Seventh,
        Self::MajorSeventh,
        Self::Ninth,
        Self::Eleventh,
        Self::Thirteenth,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Seventh => "7",
            Self::MajorSeventh => "Maj 7",
            Self::Ninth => "9",
            Self::Eleventh => "11",
            Self::Thirteenth => "13",
        }
    }
}

/// Root names, spelled the way chord charts usually do. Flats and sharps
/// are plain letters because the app's fonts have no ♭ or ♯.
pub const ROOTS: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];
const LETTERS: [(char, i32); 7] = [
    ('C', 0),
    ('D', 2),
    ('E', 4),
    ('F', 5),
    ('G', 7),
    ('A', 9),
    ('B', 11),
];

impl Chord {
    /// A plain chord, one bar long.
    pub const fn new(root: u8, kind: ChordKind) -> Self {
        Self {
            root,
            kind,
            seventh: None,
            ninth: false,
            eleventh: false,
            thirteenth: false,
            beats: 4,
        }
    }

    const fn with_seventh(mut self, seventh: Seventh) -> Self {
        self.seventh = Some(seventh);
        self
    }

    const fn lasting(mut self, beats: u8) -> Self {
        self.beats = beats;
        self
    }

    pub fn has(&self, extra: Extra) -> bool {
        match extra {
            Extra::Seventh => self.seventh == Some(Seventh::Minor),
            Extra::MajorSeventh => self.seventh == Some(Seventh::Major),
            Extra::Ninth => self.ninth,
            Extra::Eleventh => self.eleventh,
            Extra::Thirteenth => self.thirteenth,
        }
    }

    /// Whether an extra adds a note. A suspension already plays the 9 or
    /// the 11.
    pub fn can_have(&self, extra: Extra) -> bool {
        !matches!(
            (self.kind, extra),
            (ChordKind::Sus2, Extra::Ninth) | (ChordKind::Sus4, Extra::Eleventh)
        )
    }

    /// Adds an extra, or takes it away. The two sevenths replace each other.
    pub fn toggle(&mut self, extra: Extra) {
        let on = !self.has(extra) && self.can_have(extra);
        match extra {
            Extra::Seventh => self.seventh = on.then_some(Seventh::Minor),
            Extra::MajorSeventh => self.seventh = on.then_some(Seventh::Major),
            Extra::Ninth => self.ninth = on,
            Extra::Eleventh => self.eleventh = on,
            Extra::Thirteenth => self.thirteenth = on,
        }
    }

    /// Changes the kind, dropping an extra the new kind already plays.
    pub fn set_kind(&mut self, kind: ChordKind) {
        self.kind = kind;
        for extra in Extra::ALL {
            if self.has(extra) && !self.can_have(extra) {
                self.toggle(extra);
            }
        }
    }

    /// Clamps a chord from a file: the root into the octave, and the length
    /// to the nearest one allowed.
    pub fn clamped(mut self) -> Self {
        self.root %= 12;
        let beats = i32::from(self.beats);
        self.beats = CHORD_BEATS
            .into_iter()
            .min_by_key(|allowed| (i32::from(*allowed) - beats).abs())
            .unwrap_or(4);
        self
    }

    /// The chord's name: "Am", "Cmaj9", "Csus4", "Cadd9".
    pub fn name(&self) -> String {
        let mut name = ROOTS[usize::from(self.root % 12)].to_string();
        let (kind, suspension) = match self.kind {
            ChordKind::Major => ("", ""),
            ChordKind::Minor => ("m", ""),
            ChordKind::Diminished if self.seventh == Some(Seventh::Minor) => ("m", "b5"),
            ChordKind::Diminished => ("°", ""),
            ChordKind::Sus2 => ("", "sus2"),
            ChordKind::Sus4 => ("", "sus4"),
        };
        name.push_str(kind);
        let mut added = Vec::new();
        if let Some(seventh) = self.seventh {
            // 9, 11 and 13 stand for the whole stack below them, so they
            // only take over the name once the 9 is there.
            let top = match (self.ninth, self.eleventh, self.thirteenth) {
                (true, _, true) => "13",
                (true, true, false) => "11",
                (true, false, false) => "9",
                (false, ..) => "7",
            };
            match seventh {
                Seventh::Minor => name.push_str(top),
                Seventh::Major if kind.is_empty() => name.push_str(&format!("maj{top}")),
                Seventh::Major => name.push_str(&format!("(maj{top})")),
            }
            if !self.ninth {
                added.extend(self.eleventh.then_some("11"));
                added.extend(self.thirteenth.then_some("13"));
            }
        } else {
            match (self.thirteenth, self.ninth) {
                (true, true) => name.push_str("6/9"),
                (true, false) => name.push('6'),
                (false, true) => added.push("9"),
                (false, false) => {}
            }
            added.extend(self.eleventh.then_some("11"));
        }
        name.push_str(suspension);
        for note in added {
            name.push_str("add");
            name.push_str(note);
        }
        name
    }

    /// The intervals the chord actually sounds, in semitones above the root
    /// and starting with it, lowest first.
    ///
    /// An 11 on a major chord takes the 3rd's place, because the two clash.
    /// Past four notes, the plain 5th goes first: it adds the least.
    pub fn intervals(&self) -> Vec<u8> {
        let mut intervals = vec![0];
        intervals.extend(match self.kind {
            ChordKind::Major if self.eleventh => None,
            ChordKind::Major => Some(4),
            ChordKind::Minor | ChordKind::Diminished => Some(3),
            ChordKind::Sus2 => Some(2),
            ChordKind::Sus4 => Some(5),
        });
        intervals.push(if self.kind == ChordKind::Diminished {
            6
        } else {
            7
        });
        intervals.extend(self.seventh.map(|seventh| match seventh {
            Seventh::Minor => 10,
            Seventh::Major => 11,
        }));
        // A 9 or 11 that the suspension already plays isn't doubled.
        if self.ninth && self.kind != ChordKind::Sus2 {
            intervals.push(14);
        }
        if self.eleventh && self.kind != ChordKind::Sus4 {
            intervals.push(17);
        }
        if self.thirteenth {
            intervals.push(21);
        }
        if intervals.len() > 4 {
            intervals.retain(|interval| *interval != 7);
        }
        intervals.truncate(MAX_CHORD_NOTES);
        intervals
    }

    /// The names of the notes the chord sounds, spelled from its root: E
    /// major is E G# B, not E Ab B.
    pub fn note_names(&self) -> Vec<String> {
        let root = ROOTS[usize::from(self.root % 12)];
        let letter = LETTERS
            .iter()
            .position(|(letter, _)| root.starts_with(*letter))
            .unwrap_or(0);
        self.intervals()
            .into_iter()
            .map(|interval| {
                let steps = match interval {
                    0 => 0,
                    2 | 14 => 1,
                    3 | 4 => 2,
                    5 | 17 => 3,
                    6 | 7 => 4,
                    21 => 5,
                    _ => 6,
                };
                let (name, natural) = LETTERS[(letter + steps) % 7];
                let wanted = i32::from(self.root) + i32::from(interval);
                // How far the natural note is from the one wanted, -6 to 5.
                let accidental = (wanted - natural + 6).rem_euclid(12) - 6;
                let sign = if accidental < 0 { "b" } else { "#" };
                format!("{name}{}", sign.repeat(accidental.unsigned_abs() as usize))
            })
            .collect()
    }
}

/// A sequence's chord names in a row: "C G Am F".
pub fn sequence_names(chords: &[Chord]) -> String {
    chords.iter().map(Chord::name).collect::<Vec<_>>().join(" ")
}

/// A sequence's length in beats.
pub fn sequence_beats(chords: &[Chord]) -> u32 {
    chords.iter().map(|chord| u32::from(chord.beats)).sum()
}

// ------------------------------------------------------------ sequences

/// A ready-made sequence.
pub struct Preset {
    pub name: &'static str,
    pub chords: &'static [Chord],
}

const C: Chord = Chord::new(0, ChordKind::Major);
const DM: Chord = Chord::new(2, ChordKind::Minor);
const E: Chord = Chord::new(4, ChordKind::Major);
const EM: Chord = Chord::new(4, ChordKind::Minor);
const F: Chord = Chord::new(5, ChordKind::Major);
const G: Chord = Chord::new(7, ChordKind::Major);
const AM: Chord = Chord::new(9, ChordKind::Minor);
const B_FLAT: Chord = Chord::new(10, ChordKind::Major);
const C7: Chord = C.with_seventh(Seventh::Minor);
const F7: Chord = F.with_seventh(Seventh::Minor);
const G7: Chord = G.with_seventh(Seventh::Minor);
const DM7: Chord = DM.with_seventh(Seventh::Minor);
const C_MAJ7: Chord = C.with_seventh(Seventh::Major);
const F_MAJ7: Chord = F.with_seventh(Seventh::Major);

/// The ready-made sequences. They all share the notes of C major and A
/// minor, plus a few borrowed ones, so any two make an A part and a B part.
pub const PRESETS: [Preset; 10] = [
    Preset {
        name: "Pop anthem",
        chords: &[C, G, AM, F],
    },
    Preset {
        name: "Fifties",
        chords: &[C, AM, F, G],
    },
    Preset {
        name: "Three chords",
        chords: &[C, F, C, G],
    },
    Preset {
        name: "Sad song",
        chords: &[AM, F, C, G],
    },
    Preset {
        name: "Spooky stairs",
        chords: &[AM, G, F, E],
    },
    Preset {
        name: "Floating",
        chords: &[C_MAJ7.lasting(8), F_MAJ7.lasting(8)],
    },
    Preset {
        name: "Rock",
        chords: &[C, B_FLAT, F, C],
    },
    Preset {
        name: "Jazz walk",
        chords: &[DM7, G7, C_MAJ7.lasting(8)],
    },
    Preset {
        name: "Blues",
        chords: &[
            C7.lasting(16),
            F7.lasting(8),
            C7.lasting(8),
            G7,
            F7,
            C7.lasting(8),
        ],
    },
    Preset {
        name: "Old canon",
        chords: &[C, G, AM, EM, F, C, F, G],
    },
];

// -------------------------------------------------------------- voicing

/// The bass root sits in the octave from C2.
const BASS: i32 = 36;
/// The other notes stay between G3 and E5: lower gets muddy, higher shrill.
const LOWEST: i32 = 55;
const HIGHEST: i32 = 76;
/// The upper notes gather round F4.
const CENTRE: i32 = 65;
/// Widest the upper notes spread.
const SPREAD: i32 = 16;

/// One note of an arranged chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoicedNote {
    /// The note on a 12-note keyboard (60 = C4).
    pub midi: i32,
    /// Its interval above the chord's root, in semitones.
    pub interval: u8,
}

/// The ways to arrange a chord's upper notes, each with how awkward it is
/// on its own.
fn arrangements(chord: &Chord) -> Vec<(Vec<VoicedNote>, i32)> {
    let mut intervals = chord.intervals();
    if intervals.len() > 3 {
        // The bass has the root; three notes or fewer double it for body.
        intervals.remove(0);
    }
    let mut options: Vec<Vec<VoicedNote>> = vec![Vec::new()];
    for interval in intervals {
        let pitch_class = (i32::from(chord.root) + i32::from(interval)) % 12;
        options = options
            .iter()
            .flat_map(|notes| {
                (LOWEST..=HIGHEST)
                    .filter(move |midi| midi % 12 == pitch_class)
                    .map(move |midi| {
                        let mut notes = notes.clone();
                        notes.push(VoicedNote { midi, interval });
                        notes
                    })
            })
            .collect();
    }
    options
        .into_iter()
        .filter_map(|mut notes| {
            notes.sort_by_key(|note| note.midi);
            let count = notes.len() as i32;
            let spread = notes.last()?.midi - notes.first()?.midi;
            if spread > SPREAD {
                return None;
            }
            // Neighbouring semitones rub, most of all at the top.
            let rubs: i32 = notes
                .windows(2)
                .enumerate()
                .filter(|(_, pair)| pair[1].midi - pair[0].midi == 1)
                .map(|(index, _)| if index as i32 == count - 2 { 70 } else { 20 })
                .sum();
            let sum: i32 = notes.iter().map(|note| note.midi).sum();
            let off_centre = (sum - CENTRE * count).abs() * 4 / count;
            Some((notes, rubs + off_centre))
        })
        .collect()
}

/// How far the notes move between two chords: each note to the nearest one
/// in the other, both ways.
fn movement(a: &[VoicedNote], b: &[VoicedNote]) -> i32 {
    let one_way = |from: &[VoicedNote], to: &[VoicedNote]| -> i32 {
        from.iter()
            .map(|note| {
                to.iter()
                    .map(|other| (note.midi - other.midi).abs())
                    .min()
                    .unwrap_or(0)
            })
            .sum()
    };
    10 * (one_way(a, b) + one_way(b, a))
}

/// Arranges a sequence: each chord's notes, bass first. The upper notes take
/// whichever arrangement moves least all the way round the loop, from the
/// last chord back to the first too. The same sequence always comes out the
/// same.
pub fn voice(sequence: &[Chord]) -> Vec<Vec<VoicedNote>> {
    let options: Vec<_> = sequence.iter().map(arrangements).collect();
    let Some((first, rest)) = options.split_first() else {
        return Vec::new();
    };
    // Movement between each pair of neighbouring arrangements, worked out
    // once.
    let moves: Vec<Vec<Vec<i32>>> = options
        .windows(2)
        .map(|pair| {
            pair[1]
                .iter()
                .map(|(to, _)| pair[0].iter().map(|(from, _)| movement(from, to)).collect())
                .collect()
        })
        .collect();
    let mut best: Option<(i32, Vec<usize>)> = None;
    for (start, (opening, cost)) in first.iter().enumerate() {
        // The cheapest way to reach each arrangement of the current chord,
        // starting from `opening`.
        let mut costs: Vec<Option<i32>> = vec![None; first.len()];
        costs[start] = Some(*cost);
        let mut came_from: Vec<Vec<usize>> = Vec::new();
        for (chord, moves) in rest.iter().zip(&moves) {
            let mut next = Vec::with_capacity(chord.len());
            let mut from = Vec::with_capacity(chord.len());
            for ((_, own), moves) in chord.iter().zip(moves) {
                let reached = costs
                    .iter()
                    .zip(moves)
                    .enumerate()
                    .filter_map(|(index, (cost, moved))| Some(((*cost)? + moved + own, index)))
                    .min();
                next.push(reached.map(|(cost, _)| cost));
                from.push(reached.map_or(0, |(_, index)| index));
            }
            costs = next;
            came_from.push(from);
        }
        let last = options.last().unwrap_or(first);
        let Some((total, end)) = costs
            .iter()
            .enumerate()
            .filter_map(|(index, cost)| Some(((*cost)? + movement(&last[index].0, opening), index)))
            .min()
        else {
            continue;
        };
        if best.as_ref().is_none_or(|(cost, _)| total < *cost) {
            let mut path = vec![end];
            for from in came_from.iter().rev() {
                path.push(from[path[path.len() - 1]]);
            }
            path.reverse();
            best = Some((total, path));
        }
    }
    let path = best.map(|(_, path)| path).unwrap_or_default();
    sequence
        .iter()
        .enumerate()
        .map(|(index, chord)| {
            let mut notes = vec![VoicedNote {
                midi: BASS + i32::from(chord.root % 12),
                interval: 0,
            }];
            if let Some(choice) = path.get(index) {
                notes.extend_from_slice(&options[index][*choice].0);
            }
            notes
        })
        .collect()
}

// --------------------------------------------------------------- tuning

/// Pure ratios for each semitone above C, for roots a just scale lacks.
const JUST_ROOTS: [(u32, u32); 12] = [
    (1, 1),
    (16, 15),
    (9, 8),
    (6, 5),
    (5, 4),
    (4, 3),
    (45, 32),
    (3, 2),
    (8, 5),
    (5, 3),
    (16, 9),
    (15, 8),
];
/// A root this close to a note of a just scale uses that note.
const ROOT_MATCH_CENTS: f64 = 35.0;

fn ratio_cents((num, den): (u32, u32)) -> f64 {
    1200.0 * (f64::from(num) / f64::from(den)).log2()
}

/// The pitch of one note of `chord` in a tuning.
///
/// In an equal tuning, the root and the interval each go to their nearest
/// step and are then added, so a major chord has the same shape on every
/// root. In a just tuning every chord is pure, built up from its own root:
/// a seven-note scale doesn't hold most of these chords.
pub fn pitch(tuning: &TuningSystem, chord: &Chord, note: VoicedNote) -> Cents {
    let interval = i32::from(note.interval % 12);
    let root = i32::from(chord.root % 12);
    let octave = (note.midi - interval - root - 60).div_euclid(12);
    let (root_cents, interval_cents) = match tuning {
        TuningSystem::EqualTemperament { divisions, .. } => {
            let step = 1200.0 / f64::from((*divisions).max(1));
            let snap = |semitones: i32| (f64::from(semitones) * 100.0 / step).round() * step;
            (snap(root), snap(interval))
        }
        TuningSystem::JustIntonation { .. } => {
            let pure = ratio_cents(JUST_ROOTS[root as usize]);
            let root = tuning
                .steps()
                .into_iter()
                .min_by(|a, b| (a - pure).abs().total_cmp(&(b - pure).abs()))
                .filter(|step| (step - pure).abs() <= ROOT_MATCH_CENTS)
                .unwrap_or(pure);
            let ratio = match interval {
                2 => (9, 8),
                3 => (6, 5),
                4 => (5, 4),
                5 => (4, 3),
                6 => (64, 45),
                7 => (3, 2),
                9 => (5, 3),
                // A fifth above the minor third, or two fourths up.
                10 if matches!(chord.kind, ChordKind::Minor | ChordKind::Diminished) => (9, 5),
                10 => (16, 9),
                11 => (15, 8),
                _ => (1, 1),
            };
            (root, ratio_cents(ratio))
        }
    };
    Cents::from_hz(tuning.reference_hz())
        + Cents(f64::from(octave) * 1200.0 + root_cents + interval_cents)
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

    fn just_major() -> TuningSystem {
        TuningSystem::JustIntonation {
            ratios: [(1, 1), (9, 8), (5, 4), (4, 3), (3, 2), (5, 3), (15, 8)]
                .map(|(num, den)| Ratio::new(num, den))
                .to_vec(),
            reference_hz: Cents::C4.hz(),
        }
    }

    /// Every chord the editor can make.
    fn every_chord() -> Vec<Chord> {
        let kinds = [
            ChordKind::Major,
            ChordKind::Minor,
            ChordKind::Diminished,
            ChordKind::Sus2,
            ChordKind::Sus4,
        ];
        let sevenths = [None, Some(Seventh::Minor), Some(Seventh::Major)];
        let mut chords = Vec::new();
        for root in 0..12 {
            for kind in kinds {
                for seventh in sevenths {
                    for extras in 0..8 {
                        chords.push(Chord {
                            seventh,
                            ninth: extras & 1 != 0,
                            eleventh: extras & 2 != 0,
                            thirteenth: extras & 4 != 0,
                            ..Chord::new(root, kind)
                        });
                    }
                }
            }
        }
        chords
    }

    #[test]
    fn names_follow_chord_charts() {
        let ninth = |chord: Chord| Chord {
            ninth: true,
            ..chord
        };
        let b_dim = Chord::new(11, ChordKind::Diminished);
        for (chord, name) in [
            (C, "C"),
            (AM, "Am"),
            (B_FLAT, "Bb"),
            (C7, "C7"),
            (C_MAJ7, "Cmaj7"),
            (ninth(C), "Cadd9"),
            (ninth(C7), "C9"),
            (ninth(F_MAJ7), "Fmaj9"),
            (AM.with_seventh(Seventh::Major), "Am(maj7)"),
            (b_dim, "B°"),
            (b_dim.with_seventh(Seventh::Minor), "Bm7b5"),
            (
                Chord::new(7, ChordKind::Sus4).with_seventh(Seventh::Minor),
                "G7sus4",
            ),
            (
                Chord {
                    eleventh: true,
                    ..ninth(C7)
                },
                "C11",
            ),
            (
                Chord {
                    thirteenth: true,
                    ..C
                },
                "C6",
            ),
        ] {
            assert_eq!(chord.name(), name);
        }
        assert_eq!(sequence_names(PRESETS[0].chords), "C G Am F");
    }

    #[test]
    fn notes_are_spelled_from_the_root() {
        assert_eq!(E.note_names(), ["E", "G#", "B"]);
        assert_eq!(B_FLAT.note_names(), ["Bb", "D", "F"]);
        assert_eq!(C7.note_names(), ["C", "E", "G", "Bb"]);
        assert_eq!(
            Chord::new(3, ChordKind::Minor).note_names(),
            ["Eb", "Gb", "Bb"]
        );
    }

    #[test]
    fn extras_switch_on_and_off() {
        let mut chord = C;
        chord.toggle(Extra::Seventh);
        assert_eq!(chord.name(), "C7");
        chord.toggle(Extra::MajorSeventh);
        assert_eq!(chord.name(), "Cmaj7");
        chord.toggle(Extra::Ninth);
        assert_eq!(chord.name(), "Cmaj9");
        chord.toggle(Extra::MajorSeventh);
        assert_eq!(chord.name(), "Cadd9");
        // A sus 2 is already playing the 9.
        chord.set_kind(ChordKind::Sus2);
        assert_eq!(chord.name(), "Csus2");
        chord.toggle(Extra::Ninth);
        assert_eq!(chord.name(), "Csus2");
        chord.set_kind(ChordKind::Major);
        assert_eq!(chord, C);
    }

    #[test]
    fn the_family_uses_only_white_keys() {
        for chord in FAMILY {
            assert!(chord.note_names().iter().all(|note| note.len() == 1));
        }
        assert_eq!(sequence_names(&FAMILY), "C Dm Em F G Am B°");
    }

    #[test]
    fn an_eleventh_replaces_a_major_third_but_not_a_minor_one() {
        let eleventh = |chord: Chord| Chord {
            eleventh: true,
            ..chord
        };
        assert_eq!(eleventh(C7).intervals(), [0, 7, 10, 17]);
        assert_eq!(eleventh(DM7).intervals(), [0, 3, 10, 17]);
    }

    #[test]
    fn a_ninth_chord_leaves_out_the_fifth() {
        let c9 = Chord { ninth: true, ..C7 };
        assert_eq!(c9.intervals(), [0, 4, 10, 14]);
    }

    #[test]
    fn every_chord_has_a_clear_arrangement() {
        for chord in every_chord() {
            let voiced = voice(&[chord]).remove(0);
            assert!(voiced.len() >= 3, "{} is too thin", chord.name());
            assert!(voiced.len() <= MAX_CHORD_NOTES, "{}", chord.name());
            let (bass, upper) = voiced.split_first().unwrap();
            assert!((36..48).contains(&bass.midi));
            assert_eq!(bass.midi % 12, i32::from(chord.root));
            assert!(
                upper
                    .iter()
                    .all(|note| (LOWEST..=HIGHEST).contains(&note.midi))
            );
            // Rising, and no note twice.
            assert!(upper.windows(2).all(|pair| pair[0].midi < pair[1].midi));
            // Nothing the chord plays goes missing.
            for interval in chord.intervals() {
                assert!(
                    voiced.iter().any(|note| note.interval == interval),
                    "{} lost {interval}",
                    chord.name()
                );
            }
        }
    }

    #[test]
    fn pop_anthem_moves_by_small_steps() {
        let upper: Vec<Vec<i32>> = voice(PRESETS[0].chords)
            .iter()
            .map(|notes| notes[1..].iter().map(|note| note.midi).collect())
            .collect();
        assert_eq!(
            upper,
            [[60, 64, 67], [59, 62, 67], [60, 64, 69], [60, 65, 69]]
        );
    }

    #[test]
    fn ready_made_sequences_never_leap() {
        for preset in &PRESETS {
            let voiced = voice(preset.chords);
            for (index, chord) in voiced.iter().enumerate() {
                let next = &voiced[(index + 1) % voiced.len()];
                for note in &chord[1..] {
                    let nearest = next[1..]
                        .iter()
                        .map(|other| (note.midi - other.midi).abs())
                        .min()
                        .unwrap();
                    assert!(nearest <= 4, "{} leaps {nearest}", preset.name);
                }
            }
        }
    }

    #[test]
    fn a_full_sequence_of_big_chords_is_arranged_quickly() {
        let big = Chord {
            ninth: true,
            eleventh: true,
            thirteenth: true,
            ..DM7
        };
        let sequence: Vec<Chord> = (0..MAX_CHORDS as u8)
            .map(|root| Chord { root, ..big })
            .collect();
        assert_eq!(voice(&sequence).len(), MAX_CHORDS);
        assert_eq!(voice(&sequence), voice(&sequence));
        assert!(voice(&[]).is_empty());
    }

    #[test]
    fn presets_fit_a_clip() {
        for preset in &PRESETS {
            assert!((1..=MAX_CHORDS).contains(&preset.chords.len()));
            for chord in preset.chords {
                assert_eq!(chord.clamped(), *chord);
            }
            assert_eq!(sequence_beats(preset.chords) % 4, 0, "{}", preset.name);
        }
        // The blues is the full twelve bars.
        assert_eq!(sequence_beats(PRESETS[8].chords), 48);
    }

    #[test]
    fn twelve_edo_plays_the_keyboard_notes() {
        for preset in &PRESETS {
            for (chord, notes) in preset.chords.iter().zip(voice(preset.chords)) {
                for note in notes {
                    let pitch = pitch(&edo(12), chord, note);
                    let expected = Cents::from_midi_note(f64::from(note.midi));
                    assert!((pitch.0 - expected.0).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn equal_tunings_keep_a_chords_shape_on_every_root() {
        for divisions in [19, 24, 31] {
            let tuning = edo(divisions);
            let third = |root: u8| {
                let chord = Chord::new(root, ChordKind::Major);
                let at = |interval| {
                    let midi = 60 + i32::from(root) + i32::from(interval);
                    pitch(&tuning, &chord, VoicedNote { midi, interval }).0
                };
                at(4) - at(0)
            };
            for root in 1..12 {
                assert!((third(root) - third(0)).abs() < 1e-6, "{divisions} {root}");
            }
            assert!((third(0) - 386.3).abs() < 15.0);
        }
    }

    #[test]
    fn every_note_stays_near_its_name_in_every_tuning() {
        for tuning in [edo(12), edo(19), edo(24), edo(31), just_major()] {
            for chord in every_chord() {
                for note in voice(&[chord]).remove(0) {
                    let off = pitch(&tuning, &chord, note).0 - f64::from(note.midi) * 100.0;
                    assert!(off.abs() < 65.0, "{} is off by {off}", chord.name());
                }
            }
        }
    }

    #[test]
    fn just_chords_are_pure() {
        let tuning = just_major();
        for chord in [C, DM, B_FLAT, E] {
            let at = |midi, interval| pitch(&tuning, &chord, VoicedNote { midi, interval }).hz();
            let root = 60 + i32::from(chord.root);
            let fifth = at(root + 7, 7) / at(root, 0);
            assert!((fifth - 1.5).abs() < 1e-9, "{}", chord.name());
        }
        // Roots come from the scale: A is 5/3.
        let a = pitch(
            &tuning,
            &AM,
            VoicedNote {
                midi: 69,
                interval: 0,
            },
        );
        assert!((a.hz() / Cents::C4.hz() - 5.0 / 3.0).abs() < 1e-9);
    }
}
