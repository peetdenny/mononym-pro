//! mononym-engine: real-time audio, sequencing and (soon) MIDI output.

pub mod clock;
pub mod command;
pub mod engine;
pub mod master;
pub mod recorder;
pub mod rhythm;
pub mod sampler;
pub mod samples;
pub mod sequencer;
pub mod synth;

pub use clock::{
    Clock, DEFAULT_RHYTHM_TICKS_PER_STEP, PPQ, RHYTHM_STEP_LENGTHS, ROLL_TICKS_PER_STEP,
};
pub use command::{
    Garbage, MAX_SAMPLES, RhythmTrackParams, TuningTable,
    Command, MAX_RHYTHM, MAX_STEPS, MAX_TRACKS, MAX_VELOCITY, NoteEvent, RhythmUpdate, TrackNotes,
    TrackUpdate,
};
pub use engine::{Engine, EngineError};
pub use master::{PeakMeter, dbfs};
pub use recorder::{Take, TakeShared, part_path};
pub use rhythm::{Phase, Rhythm, RhythmShared, SlotView};
pub use sampler::Sampler;
pub use samples::{SampleData, SampleLoadError, load_bank, load_sample, load_take};
pub use sequencer::{Sequencer, StepActivity};
pub use synth::{Synth, Waveform};
