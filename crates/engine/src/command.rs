//! Messages sent from the UI thread to the audio thread.
//!
//! Commands are heap-free, apart from the `Arc`s that hand over sample data
//! and the recorder: moving an `Arc` doesn't allocate, and the audio thread
//! sends anything it replaces back to the UI (see [`Garbage`]) so it is never
//! freed in the callback.

use std::sync::Arc;

use mononym_core::euclid::MAX_EUCLID_TRACKS;
use mononym_core::tuning::{Cents, TuningSystem};

use crate::recorder::Capture;
use crate::samples::SampleData;
use crate::synth::Waveform;

pub const MAX_STEPS: usize = 64;
pub const MAX_VELOCITY: u8 = 127;
/// Maximum number of tracks (piano rolls) the engine mixes.
pub const MAX_TRACKS: usize = 8;
/// Maximum Rhythm tracks.
pub const MAX_RHYTHM: usize = MAX_EUCLID_TRACKS;

/// A note on a track: a scale degree in the current tuning, a velocity, and a
/// length in steps. A length of 1 fills its own step; longer notes sustain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteEvent {
    pub start: u8,
    pub length: u8,
    pub degree: i16,
    pub velocity: u8,
}

impl NoteEvent {
    pub fn new(start: usize, length: usize, degree: i16, velocity: u8) -> Self {
        Self {
            start: start as u8,
            length: length.max(1) as u8,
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

/// One track's notes: a fixed-capacity, heap-free note list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackNotes {
    pub steps: u8,
    pub count: u8,
    pub notes: [NoteEvent; MAX_STEPS],
}

impl TrackNotes {
    pub fn empty(steps: usize) -> Self {
        Self {
            steps: steps.clamp(1, MAX_STEPS) as u8,
            count: 0,
            notes: [NoteEvent::new(0, 1, 0, 0); MAX_STEPS],
        }
    }

    pub fn from_notes(steps: usize, notes: &[NoteEvent]) -> Self {
        let steps = steps.clamp(1, MAX_STEPS);
        let mut update = Self::empty(steps);
        // Notes past the end stay in the project but don't play.
        for &note in notes
            .iter()
            .filter(|note| (note.start as usize) < steps)
            .take(MAX_STEPS)
        {
            // A note that runs past the end stops there, as drawn.
            let room = (steps - note.start as usize).max(1) as u8;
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

/// One Rhythm track as the engine sees it. Plain data, so it crosses the
/// queue without touching the heap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RhythmTrackParams {
    pub steps: u8,
    pub pulses: u8,
    pub rotation: u8,
    pub offset: u8,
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
        Self {
            steps: 8,
            pulses: 3,
            rotation: 0,
            offset: 0,
            sample: None,
            level: 0.8,
            rate: 1.0,
            muted: false,
            soloed: false,
        }
    }
}

impl RhythmTrackParams {
    /// Clamps every field into range (validation clamps, it doesn't reject).
    pub fn clamped(mut self) -> Self {
        self.steps = self.steps.clamp(1, 32);
        self.pulses = self.pulses.min(self.steps);
        self.rotation = self.rotation.min(self.steps - 1);
        self.offset = self.offset.min(31);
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

    /// Whether the fields that only change at the track's next step 0 differ.
    pub fn cycle_fields_differ(&self, other: &Self) -> bool {
        self.pulses != other.pulses
            || self.rotation != other.rotation
            || self.offset != other.offset
    }
}

/// A Rhythm panel edit. Tracks are addressed by slot, and a slot keeps its
/// track for the track's whole life, so deleting one track never moves
/// another. `None` slots are empty.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RhythmUpdate {
    pub tracks: [Option<RhythmTrackParams>; MAX_RHYTHM],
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
    Capture(Capture),
}

/// A fixed-capacity edit of one track, precomputed by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackUpdate {
    pub track: u8,
    pub notes: TrackNotes,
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
    SetTrack(TrackUpdate),
    SetTrackVoice {
        track: u8,
        voice: TrackVoice,
    },
    SetTuning(TuningTable),
    SetRhythm(RhythmUpdate),
    /// Restarts every Rhythm track and roll from step 0: on the next Rhythm
    /// step when playing, at once when stopped.
    ResetClock,
    /// Puts a sample into the engine's table, or clears the slot.
    SetSample {
        id: u16,
        data: Option<Arc<SampleData>>,
    },
    StartCapture(Capture),
    StopCapture,
    SetMasterVolume(f32),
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
