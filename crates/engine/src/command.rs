//! Messages sent from the UI thread to the audio thread.
//!
//! Commands are heap-free, apart from the `Arc`s that hand over sample data
//! and the recorder: moving an `Arc` doesn't allocate, and the audio thread
//! sends anything it replaces back to the UI (see [`Garbage`]) so it is never
//! freed in the callback.

use std::sync::Arc;

use mononym_core::euclid::MAX_EUCLID_TRACKS;
use mononym_core::tuning::{Cents, TuningSystem};

use crate::analysis::HoldLoop;
use crate::live::KeyMap;
use crate::note_take::TakeTarget;
use crate::recorder::Capture;
use crate::samples::SampleData;
use crate::synth::{PadSound, Waveform};

/// The longest a roll clip gets in the editor, in 16th steps.
pub const MAX_STEPS: usize = 64;
/// The longest clip the sequencer plays: 8 chords of 4 bars each.
pub const MAX_CLIP_STEPS: usize = 512;
pub const MAX_VELOCITY: u8 = 127;
/// Maximum number of tracks (piano rolls) the engine mixes.
pub const MAX_TRACKS: usize = 8;
/// Maximum Rhythm tracks.
pub const MAX_RHYTHM: usize = MAX_EUCLID_TRACKS;

/// A note on a track: a scale degree in the current tuning (or, on a chord
/// lane, an exact pitch: see [`pad_degree`]), a velocity, and a length in
/// steps. A length of 1 fills its own step; longer notes sustain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteEvent {
    pub start: u16,
    pub length: u16,
    pub degree: i16,
    pub velocity: u8,
}

impl NoteEvent {
    pub fn new(start: usize, length: usize, degree: i16, velocity: u8) -> Self {
        Self {
            start: start.min(u16::MAX as usize) as u16,
            length: length.clamp(1, u16::MAX as usize) as u16,
            degree,
            velocity: velocity.min(MAX_VELOCITY),
        }
    }

    pub fn gain(self) -> f32 {
        self.velocity as f32 / MAX_VELOCITY as f32
    }

    pub fn end(self) -> usize {
        self.start as usize + self.length as usize
    }

    pub fn contains(self, step: usize) -> bool {
        step >= self.start as usize && step < self.end()
    }
}

/// The most notes one roll clip holds: a note in every cell of a 64-step
/// roll 32 rows tall. Past this, notes stay in the project but don't play.
pub const MAX_NOTES: usize = 2048;

/// One track's notes: a fixed-capacity note list. It's large, so it
/// crosses the queue boxed and the audio thread copies it into storage it
/// already owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackNotes {
    pub steps: u16,
    pub count: u16,
    pub notes: [NoteEvent; MAX_NOTES],
}

impl TrackNotes {
    pub fn empty(steps: usize) -> Self {
        Self {
            steps: steps.clamp(1, MAX_CLIP_STEPS) as u16,
            count: 0,
            notes: [NoteEvent::new(0, 1, 0, 0); MAX_NOTES],
        }
    }

    pub fn from_notes(steps: usize, notes: &[NoteEvent]) -> Self {
        let steps = steps.clamp(1, MAX_CLIP_STEPS);
        let mut update = Self::empty(steps);
        // Notes past the end stay in the project but don't play.
        for &note in notes
            .iter()
            .filter(|note| (note.start as usize) < steps)
            .take(MAX_NOTES)
        {
            // A note that runs past the end stops there, as drawn.
            let room = (steps - note.start as usize).max(1) as u16;
            update.notes[update.count as usize] = NoteEvent {
                length: note.length.min(room),
                ..note
            };
            update.count += 1;
        }
        update
    }

    pub fn iter(&self) -> impl Iterator<Item = NoteEvent> + '_ {
        self.notes[..self.count as usize].iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Maximum samples the engine holds at once (every sample any track uses).
pub const MAX_SAMPLES: usize = 512;

/// A scene pick that stops the lane.
pub const SCENE_STOP: u8 = u8::MAX;

/// Clip slots per Rhythm lane or roll.
pub const MAX_CLIPS: usize = 8;

/// A Rhythm clip: one pattern, Euclidean or placed by hand. Plain data, so it
/// crosses the queue without touching the heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub steps: u8,
    pub pulses: u8,
    pub rotation: u8,
    pub offset: u8,
    /// Hits placed by hand (bit i = step i), played instead of the Euclidean
    /// pattern. Bits past `steps` are kept but silent, so a clip that's
    /// shortened and lengthened again gets its hits back.
    pub hand: Option<u32>,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            steps: 8,
            pulses: 3,
            rotation: 0,
            offset: 0,
            hand: None,
        }
    }
}

impl Clip {
    /// Clamps every field into range (validation clamps, it doesn't reject).
    pub fn clamped(mut self) -> Self {
        self.steps = self.steps.clamp(1, 32);
        self.pulses = self.pulses.min(self.steps);
        self.rotation = self.rotation.min(self.steps - 1);
        self.offset = self.offset.min(31);
        self
    }
}

/// What a Rhythm lane owns whatever clip it plays: its sound and its mix.
/// These apply at once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneParams {
    /// Index into the engine's sample table.
    pub sample: Option<u16>,
    /// Gain, 0 to 1, ramped on the lane's bus.
    pub level: f32,
    /// Playback rate: 2^(pitch / 12).
    pub rate: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for LaneParams {
    fn default() -> Self {
        Self {
            sample: None,
            level: 0.8,
            rate: 1.0,
            muted: false,
            soloed: false,
        }
    }
}

impl LaneParams {
    pub fn clamped(mut self) -> Self {
        self.level = if self.level.is_finite() {
            self.level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.rate = if self.rate.is_finite() {
            self.rate.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self
    }
}

/// One Rhythm track as the engine plays it: a lane and its playing clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RhythmTrackParams {
    pub steps: u8,
    pub pulses: u8,
    pub rotation: u8,
    pub offset: u8,
    /// Hits placed by hand (see [`Clip::hand`]).
    pub hand: Option<u32>,
    /// Index into the engine's sample table.
    pub sample: Option<u16>,
    /// Gain, 0 to 1, ramped on the track's bus.
    pub level: f32,
    /// Playback rate: 2^(pitch / 12).
    pub rate: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for RhythmTrackParams {
    fn default() -> Self {
        Self::new(LaneParams::default(), Clip::default())
    }
}

impl RhythmTrackParams {
    pub fn new(lane: LaneParams, clip: Clip) -> Self {
        let lane = lane.clamped();
        let clip = clip.clamped();
        Self {
            steps: clip.steps,
            pulses: clip.pulses,
            rotation: clip.rotation,
            offset: clip.offset,
            hand: clip.hand,
            sample: lane.sample,
            level: lane.level,
            rate: lane.rate,
            muted: lane.muted,
            soloed: lane.soloed,
        }
    }

    pub fn lane(&self) -> LaneParams {
        LaneParams {
            sample: self.sample,
            level: self.level,
            rate: self.rate,
            muted: self.muted,
            soloed: self.soloed,
        }
    }

    pub fn clip(&self) -> Clip {
        Clip {
            steps: self.steps,
            pulses: self.pulses,
            rotation: self.rotation,
            offset: self.offset,
            hand: self.hand,
        }
    }

    /// Clamps every field into range (validation clamps, it doesn't reject).
    pub fn clamped(self) -> Self {
        Self::new(self.lane(), self.clip())
    }

    /// Whether the fields that only change at the track's next step 0 differ:
    /// offset, Euclidean or by hand, and a Euclidean clip's hits and rotation.
    /// Steps clicked in a by-hand clip don't wait, so they don't count.
    pub fn cycle_fields_differ(&self, other: &Self) -> bool {
        self.offset != other.offset
            || match (self.hand, other.hand) {
                (None, None) => self.pulses != other.pulses || self.rotation != other.rotation,
                (Some(_), Some(_)) => false,
                _ => true,
            }
    }
}

/// The Rhythm lanes' sound and mix, and the shared step length. Lanes are
/// addressed by slot, and a slot keeps its lane for the lane's whole life,
/// so deleting one lane never moves another. `None` slots are empty, and
/// emptying a slot deletes its clips too. Patterns travel separately, as
/// clips (see [`Command::SetClip`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RhythmUpdate {
    pub lanes: [Option<LaneParams>; MAX_RHYTHM],
    pub ticks_per_step: u16,
}

/// What a roll plays its notes with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrackVoice {
    Synth(Waveform),
    /// A sample from the engine's table, recorded at `root`. Other pitches
    /// play it faster or slower. `id` is `None` until a sample is chosen (or
    /// while it's missing): the roll is silent then.
    Sample {
        id: Option<u16>,
        root: Cents,
    },
    /// A chord lane: soft held chords. Its notes carry exact pitches (see
    /// [`pad_degree`]), and edits to its playing clip land on the next
    /// chord.
    Pad(PadSound),
    /// A chord lane played with a sample recorded at `root`. With a `hold`
    /// loop its notes last as long as the chord; without, they ring out.
    /// Silent while `id` is `None`.
    SamplePad {
        id: Option<u16>,
        root: Cents,
        hold: Option<HoldLoop>,
    },
}

impl TrackVoice {
    /// Whether this is the same sound, whatever its root note.
    pub fn same_sound(self, other: Self) -> bool {
        match (self, other) {
            (Self::Sample { id: a, .. }, Self::Sample { id: b, .. }) => a == b,
            _ => self == other,
        }
    }

    /// Whether this plays a chord lane, with exact pitches.
    pub fn is_chords(self) -> bool {
        matches!(self, Self::Pad(_) | Self::SamplePad { .. })
    }
}

/// Chord-lane degrees count eighths of a cent from C4.
const PAD_UNITS_PER_CENT: f64 = 8.0;

/// An exact pitch as a chord lane's note degree. Chords are tuned one by
/// one, so their notes aren't always steps of the tuning.
pub fn pad_degree(pitch: Cents) -> i16 {
    ((pitch.0 - Cents::C4.0) * PAD_UNITS_PER_CENT).round() as i16
}

/// The pitch of a chord lane's note degree.
pub fn pad_pitch(degree: i16) -> Cents {
    Cents(Cents::C4.0 + f64::from(degree) / PAD_UNITS_PER_CENT)
}

impl Default for TrackVoice {
    fn default() -> Self {
        Self::Synth(Waveform::Sine)
    }
}

/// Scale degrees to pitches, as a fixed table, so looking up a note in the
/// audio thread doesn't allocate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TuningTable {
    steps: [f64; Self::CAPACITY],
    len: usize,
    reference: Cents,
}

impl TuningTable {
    pub const CAPACITY: usize = 128;

    pub fn new(tuning: &TuningSystem) -> Self {
        let mut steps = [0.0; Self::CAPACITY];
        let source = tuning.steps();
        let len = source.len().min(Self::CAPACITY);
        steps[..len].copy_from_slice(&source[..len]);
        Self {
            steps,
            len,
            reference: Cents::from_hz(tuning.reference_hz()),
        }
    }

    /// The pitch of a scale degree, as `TuningSystem::pitch` gives it.
    pub fn pitch(&self, degree: i32) -> Cents {
        if self.len == 0 {
            return self.reference;
        }
        let len = self.len as i32;
        let octave = degree.div_euclid(len);
        let index = degree.rem_euclid(len) as usize;
        self.reference + Cents(octave as f64 * 1200.0 + self.steps[index])
    }
}

/// Things the audio thread has finished with. It sends them back to the UI
/// thread to be dropped there, so no memory is freed in the callback.
pub enum Garbage {
    Sample(Arc<SampleData>),
    /// A roll clip, once the audio thread has copied it.
    Notes(Box<TrackNotes>),
    Capture(Capture),
}

/// A roll's mix: level, mute and solo. Solo is shared with the Rhythm
/// tracks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RollMix {
    pub level: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for RollMix {
    fn default() -> Self {
        Self {
            level: 1.0,
            muted: false,
            soloed: false,
        }
    }
}

// Commands carry fixed-size track data by value so the audio callback never
// touches the heap; the enum is intentionally larger than a note.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    NoteOn {
        pitch: Cents,
        velocity: f32,
    },
    NoteOff {
        pitch: Cents,
    },
    SetTempo {
        bpm: f64,
    },
    SetPlaying(bool),
    /// Stores a roll clip in a slot, or empties it. Editing the playing
    /// clip is heard from the next time its steps come round; emptying the
    /// playing slot stops the roll on the next bar.
    SetRollClip {
        track: u8,
        slot: u8,
        notes: Option<Box<TrackNotes>>,
    },
    /// Starts a roll's clip from its step 0 on the next bar (at once when
    /// stopped).
    LaunchRollClip {
        track: u8,
        slot: u8,
    },
    /// Silences a roll from the next bar, releasing its notes.
    StopRoll {
        track: u8,
    },
    SetRollMix([RollMix; MAX_TRACKS]),
    SetTrackVoice {
        track: u8,
        voice: TrackVoice,
    },
    SetTuning(TuningTable),
    /// The roll a MIDI keyboard plays, and the note each key plays on it.
    /// Notes already held finish on the roll they started on.
    SetKeyboard {
        track: Option<u8>,
        map: KeyMap,
    },
    SetRhythm(RhythmUpdate),
    /// Stores a clip in a lane's slot, or empties the slot. Editing the
    /// playing clip follows the live-edit rules; any other clip is silent
    /// until it's launched. Emptying the playing slot stops the lane on the
    /// next bar.
    SetClip {
        lane: u8,
        slot: u8,
        clip: Option<Clip>,
    },
    /// Starts a lane's clip from its step 0 on the next bar (at once when
    /// stopped). An empty slot is ignored.
    LaunchClip {
        lane: u8,
        slot: u8,
    },
    /// Silences a lane from the next bar.
    StopLane {
        lane: u8,
    },
    /// Silences every lane and roll from the next bar; the clock keeps
    /// running.
    StopAllClips,
    /// Lane i plays clip slot `picks[i]` from the next bar, and roll i plays
    /// `roll_picks[i]`; [`SCENE_STOP`] (or an empty slot) stops it. One
    /// command, so nothing can miss the bar.
    LaunchScene {
        picks: [u8; MAX_RHYTHM],
        roll_picks: [u8; MAX_TRACKS],
    },
    /// Restarts every Rhythm track and roll from step 0: on the next Rhythm
    /// step when playing, at once when stopped.
    ResetClock,
    /// Records what the MIDI keyboard plays on a roll as notes for its
    /// clip, or stops recording.
    RecordNotes(Option<TakeTarget>),
    /// Puts a sample into the engine's table, or clears the slot.
    SetSample {
        id: u16,
        data: Option<Arc<SampleData>>,
    },
    StartCapture(Capture),
    StopCapture,
    SetMasterVolume(f32),
    /// Clicks on each beat while playing (heard, not recorded). The level
    /// is from 0 to 1.
    SetMetronome {
        on: bool,
        level: f32,
    },
    /// Clicks for a bar, or to a bar line while playing, before a recording
    /// from the microphone. See `count_in`.
    CountIn {
        id: u32,
    },
    CancelCountIn,
    PlayTake(Arc<SampleData>),
    StopTake,
    /// Auditions a sample over whatever is playing (not recorded).
    Preview(Arc<SampleData>),
    StopPreview,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_holds_a_note_in_every_cell_of_a_dense_roll() {
        let notes: Vec<NoteEvent> = (0..64)
            .flat_map(|step| (0..24).map(move |degree| NoteEvent::new(step, 1, degree, 100)))
            .collect();
        let clip = TrackNotes::from_notes(64, &notes);
        assert_eq!(clip.iter().count(), notes.len());
    }

    #[test]
    fn pad_degrees_hold_a_pitch_to_a_sixteenth_of_a_cent() {
        for cents in [3600.0, 5432.1, 6000.0, 7600.06] {
            let back = pad_pitch(pad_degree(Cents(cents)));
            assert!((back.0 - cents).abs() <= 0.0625 + 1e-9);
        }
    }

    #[test]
    fn tuning_table_matches_the_tuning() {
        let tunings = [
            TuningSystem::EqualTemperament {
                divisions: 19,
                reference_hz: 261.6,
            },
            TuningSystem::JustIntonation {
                ratios: vec![
                    mononym_core::tuning::Ratio::new(1, 1),
                    mononym_core::tuning::Ratio::new(5, 4),
                    mononym_core::tuning::Ratio::new(3, 2),
                ],
                reference_hz: 220.0,
            },
        ];
        for tuning in tunings {
            let table = TuningTable::new(&tuning);
            for degree in -40..40 {
                assert!((table.pitch(degree).0 - tuning.pitch(degree).0).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn params_clamp() {
        let params = RhythmTrackParams {
            steps: 0,
            pulses: 9,
            rotation: 9,
            offset: 99,
            level: f32::NAN,
            ..Default::default()
        }
        .clamped();
        assert_eq!(
            (params.steps, params.pulses, params.rotation, params.offset),
            (1, 1, 0, 31)
        );
        assert_eq!(params.level, 0.0);
    }
}
