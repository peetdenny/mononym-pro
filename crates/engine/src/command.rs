//! Messages sent from the UI thread to the audio thread.
//!
//! Every command is heap-free so it can cross an SPSC ring buffer without
//! allocating in the audio callback.

use std::sync::Arc;

use mononym_core::euclid::{EuclidTrack, MAX_EUCLID_TRACKS};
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
        for &note in notes.iter().take(MAX_STEPS) {
            if (note.start as usize) < steps {
                update.notes[update.count as usize] = note;
                update.count += 1;
            }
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

/// A Rhythm panel edit: every track slot, plus the shared step length.
/// `None` slots delete tracks.
#[derive(Clone, Debug)]
pub struct RhythmUpdate {
    pub tracks: [Option<EuclidTrack>; MAX_RHYTHM],
    pub ticks_per_step: u16,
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
        waveform: Waveform,
    },
    SetTuning(TuningSystem),
    SetRhythm(RhythmUpdate),
    ResetClock,
    LoadBank(Vec<Arc<SampleData>>),
    StartCapture(Capture),
    StopCapture,
    SetMasterVolume(f32),
    PlayTake(Arc<SampleData>),
    StopTake,
    Audition {
        sample: Option<String>,
        rate: f64,
        velocity: f32,
    },
    StopAll,
}
