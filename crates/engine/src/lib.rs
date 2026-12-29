//! mononym-engine: real-time audio, sequencing and (soon) MIDI output.

pub mod analysis;
pub mod click_delay;
pub mod clock;
pub mod command;
pub mod count_in;
pub mod engine;
pub mod live;
pub mod master;
pub mod metronome;
pub mod mic;
pub mod note_take;
pub mod recorder;
pub mod render;
pub mod rhythm;
pub mod sampler;
pub mod samples;
pub mod sequencer;
pub mod synth;

pub use analysis::{HoldLoop, SampleAnalysis, analyse};
pub use click_delay::click_delay;
pub use clock::{
    BAR_TICKS, Clock, DEFAULT_RHYTHM_TICKS_PER_STEP, PPQ, RHYTHM_STEP_LENGTHS, ROLL_TICKS_PER_STEP,
};
pub use command::{
    Clip, Command, Garbage, LaneParams, MAX_CLIP_STEPS, MAX_CLIPS, MAX_NOTES, MAX_RHYTHM,
    MAX_SAMPLES, MAX_STEPS, MAX_TRACKS, MAX_VELOCITY, NoteEvent, RhythmTrackParams, RhythmUpdate,
    RollMix, TrackNotes, TrackVoice, TuningTable, pad_degree, pad_pitch,
};
pub use count_in::{CountInShared, CountInState};
pub use engine::{Engine, EngineError};
pub use live::{KEYS, KeyEvent, KeyMap, KeySender, LiveKeys, LiveNote};
pub use master::{PeakMeter, dbfs};
pub use mic::{MAX_RECORDING_SECS, Mic, MicError, MicRecording, microphones, output_name};
pub use note_take::{NoteTakeShared, RecordedNote, TakeState, TakeTarget};
pub use recorder::{Take, TakeShared, part_path};
pub use render::{ClipSound, render_clip};
pub use rhythm::{Phase, Queued, Rhythm, RhythmShared, SlotView};
pub use sampler::{Sampler, pitch_rate};
pub use samples::{
    SampleData, SampleLoadError, is_sample_file, load_bank, load_sample, load_take, normalize,
};
pub use sequencer::{RollShared, RollView, Sequencer, StepActivity};
pub use synth::{PadSound, Synth, Waveform};
