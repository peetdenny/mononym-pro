//! cpal output stream. The audio callback is the master clock: it drains
//! UI commands from a lock-free queue, advances the PPQ clock one sample at a
//! time, and drives the piano-roll sequencer and the Rhythm tracks.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use mononym_core::tuning::{Cents, TuningSystem};
use rtrb::{Consumer, Producer, RingBuffer};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::clock::Clock;
use crate::command::{
    Command, Garbage, MAX_RHYTHM, MAX_TRACKS, RhythmUpdate, RollMix, SCENE_STOP, TrackNotes,
    TrackVoice, TuningTable, pad_pitch,
};
use crate::count_in::{CountIn, CountInShared};
use crate::live::{self, KeyEvent, KeyMap, KeySender, LiveKeys, LiveNote};
use crate::master::PeakMeter;
use crate::metronome::Metronome;
use crate::note_take::{ClipPlace, NoteTake, NoteTakeShared, RecordedNote, TakeTarget};
use crate::recorder::{self, Capture, Take};
use crate::rhythm::{Rhythm, RhythmShared};
use crate::sampler::{ChordNote, Sampler, pitch_rate};
use crate::samples::SampleData;
use crate::sequencer::{RollShared, Sequencer, StepActivity};
use crate::synth::Synth;

const NO_STEP: usize = usize::MAX;
const MUTE_RAMP_SECS: f32 = 0.005;
const LEVEL_RAMP_SECS: f32 = 0.010;
const MASTER_RAMP_SECS: f32 = 0.010;
/// Room for everything the audio thread hands back between two UI frames.
const GARBAGE_CAPACITY: usize = 1024;
/// Room for the notes recorded between two UI frames, or while the window
/// is minimised.
const RECORDED_CAPACITY: usize = 4096;
/// The longest sound delay believed; some systems report nonsense.
const MAX_LATENCY_SECS: f64 = 0.5;

/// Hands something the audio thread has finished with back to the UI. If
/// the queue is ever full, the item is leaked rather than freed here.
fn retire(garbage: &mut Producer<Garbage>, item: Garbage) {
    if let Err(rtrb::PushError::Full(item)) = garbage.push(item) {
        std::mem::forget(item);
    }
}

/// Whether an audio error means the output has gone, or the sound carries on.
fn ends_the_sound(kind: cpal::ErrorKind) -> bool {
    !matches!(
        kind,
        // These two can crackle.
        cpal::ErrorKind::RealtimeDenied
            | cpal::ErrorKind::Xrun
            // Headphones were plugged in or out, or another output was
            // chosen, and the sound has moved there by itself.
            | cpal::ErrorKind::DeviceChanged
    )
}

/// A linear gain that ramps to its target over a fixed number of samples.
#[derive(Clone, Copy)]
struct Ramp {
    current: f32,
    target: f32,
    step: f32,
}

impl Ramp {
    fn new(value: f32) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
        }
    }

    fn set_target(&mut self, target: f32, samples: f32) {
        self.target = target;
        self.step = if samples > 0.0 {
            (target - self.current) / samples
        } else {
            target - self.current
        };
    }

    fn next(&mut self) -> f32 {
        if self.current == self.target {
            return self.current;
        }
        if (self.target - self.current).abs() <= self.step.abs() {
            self.current = self.target;
        } else {
            self.current += self.step;
        }
        self.current
    }

    fn finished(&self) -> bool {
        self.current == self.target
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no default audio output device")]
    NoOutputDevice,
    #[error("audio backend error: {0}")]
    Backend(String),
    #[error("unsupported sample format: {0}")]
    UnsupportedSampleFormat(String),
    #[error("audio command queue is full")]
    QueueFull,
    #[error("track {0} is out of range")]
    TrackOutOfRange(usize),
}

/// Handle to the running audio engine. Commands are queued to the audio
/// thread; nothing here blocks on it.
pub struct Engine {
    _stream: Stream,
    queue: Producer<Command>,
    keys: KeySender,
    recorded: Consumer<RecordedNote>,
    take_state: Arc<NoteTakeShared>,
    positions: [Arc<AtomicUsize>; MAX_TRACKS],
    tick: Arc<AtomicU64>,
    meter: Arc<PeakMeter>,
    rhythm: Arc<RhythmShared>,
    rolls: Arc<RollShared>,
    count_in: Arc<CountInShared>,
    count_in_id: u32,
    garbage: Consumer<Garbage>,
    sample_rate: f64,
    device_lost: Arc<AtomicBool>,
}

impl Engine {
    pub fn start() -> Result<Self, EngineError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(EngineError::NoOutputDevice)?;
        let supported = device
            .default_output_config()
            .map_err(|e| EngineError::Backend(e.to_string()))?;
        let sample_format = supported.sample_format();
        let buffer_range = *supported.buffer_size();
        let mut config: StreamConfig = supported.into();
        // A short buffer keeps a MIDI keyboard responsive, but a debug-build
        // callback needs headroom.
        let frames: u32 = if cfg!(debug_assertions) { 512 } else { 256 };
        if let cpal::SupportedBufferSize::Range { min, max } = buffer_range {
            config.buffer_size = cpal::BufferSize::Fixed(frames.clamp(min, max));
        }
        let sample_rate = config.sample_rate as f64;

        let (producer, consumer) = RingBuffer::new(1024);
        let positions: [Arc<AtomicUsize>; MAX_TRACKS] =
            std::array::from_fn(|_| Arc::new(AtomicUsize::new(NO_STEP)));
        let processor_positions = std::array::from_fn(|track| Arc::clone(&positions[track]));
        let tick = Arc::new(AtomicU64::new(0));
        let meter = Arc::new(PeakMeter::new());
        let (garbage_producer, garbage) = RingBuffer::new(GARBAGE_CAPACITY);
        let (keys, key_events) = live::key_queue();
        let (recorded_producer, recorded) = RingBuffer::new(RECORDED_CAPACITY);
        let take_state = Arc::new(NoteTakeShared::default());
        let processor = AudioProcessor::new(
            consumer,
            key_events,
            NoteTake::new(recorded_producer, Arc::clone(&take_state)),
            garbage_producer,
            sample_rate,
            config.channels as usize,
            processor_positions,
            Arc::clone(&tick),
            Arc::clone(&meter),
        );
        let rhythm = processor.rhythm.shared();
        let rolls = processor.sequencer.shared();
        let count_in = processor.count_in_state();

        let device_lost = Arc::new(AtomicBool::new(false));
        let lost_flag = Arc::clone(&device_lost);
        let err_fn = move |err: cpal::Error| {
            if ends_the_sound(err.kind()) {
                lost_flag.store(true, Ordering::Relaxed);
            }
            eprintln!("mononym audio error: {err}");
        };
        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(&device, config, processor, err_fn)?,
            SampleFormat::F64 => build_stream::<f64>(&device, config, processor, err_fn)?,
            SampleFormat::I16 => build_stream::<i16>(&device, config, processor, err_fn)?,
            SampleFormat::U16 => build_stream::<u16>(&device, config, processor, err_fn)?,
            other => return Err(EngineError::UnsupportedSampleFormat(other.to_string())),
        };
        stream
            .play()
            .map_err(|e| EngineError::Backend(e.to_string()))?;

        Ok(Self {
            _stream: stream,
            queue: producer,
            keys,
            recorded,
            take_state,
            positions,
            tick,
            meter,
            rhythm,
            rolls,
            count_in,
            count_in_id: 0,
            garbage,
            sample_rate,
            device_lost,
        })
    }

    /// Where a MIDI keyboard's key events go: straight to the audio thread.
    pub fn key_sender(&self) -> KeySender {
        self.keys.clone()
    }

    /// Records what the MIDI keyboard plays into a roll's clip, from when
    /// that clip plays, or stops recording.
    pub fn record_notes(&mut self, target: Option<TakeTarget>) -> Result<(), EngineError> {
        self.send(Command::RecordNotes(target))
    }

    /// The next recorded note, once it's finished.
    pub fn recorded_note(&mut self) -> Option<RecordedNote> {
        self.recorded.pop().ok()
    }

    /// Whether notes are being recorded, as the audio thread last saw it.
    pub fn take_state(&self) -> Arc<NoteTakeShared> {
        Arc::clone(&self.take_state)
    }

    /// What the Rhythm tracks are playing, as the audio thread last saw it.
    pub fn rhythm_state(&self) -> Arc<RhythmShared> {
        Arc::clone(&self.rhythm)
    }

    /// What the rolls are playing, as the audio thread last saw it.
    pub fn roll_state(&self) -> Arc<RollShared> {
        Arc::clone(&self.rolls)
    }

    /// Drops whatever the audio thread has handed back. Call once a frame.
    pub fn collect_garbage(&mut self) {
        while self.garbage.pop().is_ok() {}
    }

    /// True once the audio backend has reported an error, such as the output
    /// device being unplugged. It never goes back to false.
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Relaxed)
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn meter(&self) -> Arc<PeakMeter> {
        Arc::clone(&self.meter)
    }

    /// The master clock tick as of the last audio callback.
    pub fn current_tick(&self) -> u64 {
        self.tick.load(Ordering::Relaxed)
    }

    /// The step currently sounding on a roll, or `None` while stopped.
    pub fn current_step(&self, track: usize) -> Option<usize> {
        let position = self.positions.get(track)?;
        match position.load(Ordering::Relaxed) {
            NO_STEP => None,
            step => Some(step),
        }
    }

    pub fn send(&mut self, command: Command) -> Result<(), EngineError> {
        self.queue.push(command).map_err(|_| EngineError::QueueFull)
    }

    pub fn play(&mut self) -> Result<(), EngineError> {
        self.send(Command::SetPlaying(true))
    }

    pub fn stop(&mut self) -> Result<(), EngineError> {
        self.send(Command::SetPlaying(false))
    }

    pub fn set_tempo(&mut self, bpm: f64) -> Result<(), EngineError> {
        self.send(Command::SetTempo { bpm })
    }

    /// Stores a roll clip (or empties the slot).
    pub fn set_roll_clip(
        &mut self,
        track: usize,
        slot: usize,
        notes: Option<TrackNotes>,
    ) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::SetRollClip {
            track: track as u8,
            slot: slot as u8,
            notes: notes.map(Box::new),
        })
    }

    pub fn launch_roll_clip(&mut self, track: usize, slot: usize) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::LaunchRollClip {
            track: track as u8,
            slot: slot as u8,
        })
    }

    pub fn stop_roll(&mut self, track: usize) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::StopRoll { track: track as u8 })
    }

    pub fn set_roll_mix(&mut self, mix: [RollMix; MAX_TRACKS]) -> Result<(), EngineError> {
        self.send(Command::SetRollMix(mix))
    }

    pub fn set_track_voice(&mut self, track: usize, voice: TrackVoice) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::SetTrackVoice {
            track: track as u8,
            voice,
        })
    }

    pub fn set_rhythm(&mut self, update: RhythmUpdate) -> Result<(), EngineError> {
        self.send(Command::SetRhythm(update))
    }

    pub fn set_clip(
        &mut self,
        lane: usize,
        slot: usize,
        clip: Option<crate::command::Clip>,
    ) -> Result<(), EngineError> {
        self.send(Command::SetClip {
            lane: lane as u8,
            slot: slot as u8,
            clip,
        })
    }

    pub fn launch_clip(&mut self, lane: usize, slot: usize) -> Result<(), EngineError> {
        self.send(Command::LaunchClip {
            lane: lane as u8,
            slot: slot as u8,
        })
    }

    pub fn stop_lane(&mut self, lane: usize) -> Result<(), EngineError> {
        self.send(Command::StopLane { lane: lane as u8 })
    }

    pub fn stop_all_clips(&mut self) -> Result<(), EngineError> {
        self.send(Command::StopAllClips)
    }

    /// Launches a scene: lane slot i plays clip `picks[i]` and roll i plays
    /// `roll_picks[i]`, or stops for `None`.
    pub fn launch_scene(
        &mut self,
        picks: [Option<usize>; MAX_RHYTHM],
        roll_picks: [Option<usize>; MAX_TRACKS],
    ) -> Result<(), EngineError> {
        let encode = |pick: Option<usize>| pick.map_or(SCENE_STOP, |slot| slot as u8);
        self.send(Command::LaunchScene {
            picks: picks.map(encode),
            roll_picks: roll_picks.map(encode),
        })
    }

    pub fn reset_clock(&mut self) -> Result<(), EngineError> {
        self.send(Command::ResetClock)
    }

    pub fn set_tuning(&mut self, tuning: &TuningSystem) -> Result<(), EngineError> {
        self.send(Command::SetTuning(TuningTable::new(tuning)))
    }

    /// Chooses the roll a MIDI keyboard plays and the note on each key.
    pub fn set_keyboard(&mut self, track: Option<usize>, map: KeyMap) -> Result<(), EngineError> {
        if let Some(track) = track.filter(|track| *track >= MAX_TRACKS) {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::SetKeyboard {
            track: track.map(|track| track as u8),
            map,
        })
    }

    /// Puts a sample into the engine's table under `id` (or clears it).
    pub fn set_sample(
        &mut self,
        id: u16,
        data: Option<Arc<SampleData>>,
    ) -> Result<(), EngineError> {
        self.send(Command::SetSample { id, data })
    }

    pub fn note_on(&mut self, pitch: Cents, velocity: f32) -> Result<(), EngineError> {
        self.send(Command::NoteOn { pitch, velocity })
    }

    pub fn note_off(&mut self, pitch: Cents) -> Result<(), EngineError> {
        self.send(Command::NoteOff { pitch })
    }

    pub fn set_master_volume(&mut self, db: f32) -> Result<(), EngineError> {
        self.send(Command::SetMasterVolume(db))
    }

    /// Turns the metronome on or off, at a level from 0 to 1.
    pub fn set_metronome(&mut self, on: bool, level: f32) -> Result<(), EngineError> {
        self.send(Command::SetMetronome { on, level })
    }

    /// Counts in for a recording from the microphone. Returns the id to look
    /// up in [`Self::count_in_state`]. For a recording in time, `bars` is how
    /// long it lasts and `keep_clicking` clicks all through it; otherwise
    /// `bars` is zero.
    pub fn count_in(&mut self, bars: u8, keep_clicking: bool) -> Result<u32, EngineError> {
        let id = self.count_in_id.wrapping_add(1).max(1);
        self.send(Command::CountIn {
            id,
            bars,
            keep_clicking,
        })?;
        self.count_in_id = id;
        Ok(id)
    }

    pub fn cancel_count_in(&mut self) -> Result<(), EngineError> {
        self.send(Command::CancelCountIn)
    }

    pub fn count_in_state(&self) -> Arc<CountInShared> {
        Arc::clone(&self.count_in)
    }

    /// Starts writing the master output to `path`. The returned take shares
    /// its status with the writer thread.
    pub fn start_capture(&mut self, path: PathBuf) -> Result<Take, EngineError> {
        let (capture, take) = recorder::start_capture(&path, self.sample_rate as u32)
            .map_err(|err| EngineError::Backend(err.to_string()))?;
        self.send(Command::StartCapture(capture))?;
        Ok(take)
    }

    pub fn stop_capture(&mut self) -> Result<(), EngineError> {
        self.send(Command::StopCapture)
    }

    pub fn play_take(&mut self, sample: Arc<SampleData>) -> Result<(), EngineError> {
        self.send(Command::PlayTake(sample))
    }

    pub fn stop_take(&mut self) -> Result<(), EngineError> {
        self.send(Command::StopTake)
    }

    /// Auditions a sample over whatever is playing. It is heard but not
    /// recorded, and a new audition replaces the last one.
    pub fn preview(&mut self, sample: Arc<SampleData>) -> Result<(), EngineError> {
        self.send(Command::Preview(sample))
    }

    pub fn stop_preview(&mut self) -> Result<(), EngineError> {
        self.send(Command::StopPreview)
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut processor: AudioProcessor,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream, EngineError>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                let time = info.timestamp();
                processor.heard_at = u64::try_from(time.playback.as_nanos()).unwrap_or(0);
                processor.latency = time.playback.duration_since(time.callback).as_secs_f64();
                processor.process(data)
            },
            err_fn,
            None,
        )
        .map_err(|e| EngineError::Backend(e.to_string()))
}

struct AudioProcessor {
    commands: Consumer<Command>,
    key_events: Consumer<KeyEvent>,
    live: LiveKeys,
    note_take: NoteTake,
    /// Seconds from rendering a sound to hearing it.
    latency: f64,
    /// When this block's first frame is heard, in nanoseconds on the audio
    /// system's clock.
    heard_at: u64,
    count_in: CountIn,
    count_in_shared: Arc<CountInShared>,
    garbage: Producer<Garbage>,
    synth: Synth,
    sampler: Sampler,
    sequencer: Sequencer,
    rhythm: Rhythm,
    clock: Clock,
    tuning: TuningTable,
    root: i32,
    voices: [TrackVoice; MAX_TRACKS],
    channels: usize,
    positions: [Arc<AtomicUsize>; MAX_TRACKS],
    tick: Arc<AtomicU64>,
    meter: Arc<PeakMeter>,
    bus_gate: [Ramp; MAX_TRACKS],
    bus_level: [Ramp; MAX_TRACKS],
    bus_gains: [f32; MAX_TRACKS],
    gate_killed: [bool; MAX_TRACKS],
    roll_mix: [RollMix; MAX_TRACKS],
    roll_gate: [Ramp; MAX_TRACKS],
    roll_level: [Ramp; MAX_TRACKS],
    roll_gains: [f32; MAX_TRACKS],
    master: Ramp,
    metronome: Metronome,
    capture: Option<Capture>,
    take: Option<Arc<SampleData>>,
    take_position: f64,
    take_step: f64,
    sample_rate: f64,
}

impl AudioProcessor {
    #[allow(clippy::too_many_arguments)]
    fn new(
        commands: Consumer<Command>,
        key_events: Consumer<KeyEvent>,
        note_take: NoteTake,
        garbage: Producer<Garbage>,
        sample_rate: f64,
        channels: usize,
        positions: [Arc<AtomicUsize>; MAX_TRACKS],
        tick: Arc<AtomicU64>,
        meter: Arc<PeakMeter>,
    ) -> Self {
        let sequencer = Sequencer::new(sample_rate);
        let count_in_shared = Arc::new(CountInShared::default());

        Self {
            commands,
            key_events,
            live: LiveKeys::default(),
            note_take,
            latency: 0.0,
            heard_at: 0,
            count_in: CountIn::new(sample_rate, Arc::clone(&count_in_shared)),
            count_in_shared,
            garbage,
            synth: Synth::new(sample_rate as f32),
            sampler: Sampler::new(sample_rate as f32),
            sequencer,
            rhythm: Rhythm::default(),
            clock: Clock::new(sample_rate),
            // 19-EDO makes the microtonal character audible immediately.
            tuning: TuningTable::new(&TuningSystem::EqualTemperament {
                divisions: 19,
                reference_hz: Cents::C4.hz(),
            }),
            root: 0,
            voices: [TrackVoice::default(); MAX_TRACKS],
            channels: channels.max(1),
            positions,
            tick,
            meter,
            bus_gate: [Ramp::new(0.0); MAX_TRACKS],
            bus_level: [Ramp::new(0.0); MAX_TRACKS],
            bus_gains: [0.0; MAX_TRACKS],
            gate_killed: [true; MAX_TRACKS],
            roll_mix: [RollMix::default(); MAX_TRACKS],
            roll_gate: [Ramp::new(1.0); MAX_TRACKS],
            roll_level: [Ramp::new(1.0); MAX_TRACKS],
            roll_gains: [1.0; MAX_TRACKS],
            master: Ramp::new(1.0),
            metronome: Metronome::new(sample_rate as f32),
            capture: None,
            take: None,
            take_position: 0.0,
            take_step: 1.0,
            sample_rate,
        }
    }

    fn count_in_state(&self) -> Arc<CountInShared> {
        Arc::clone(&self.count_in_shared)
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::NoteOn { pitch, velocity } => self.synth.note_on(pitch, velocity),
            Command::NoteOff { pitch } => self.synth.note_off(pitch),
            Command::SetTempo { bpm } => {
                self.clock.set_tempo(bpm);
                self.sequencer.set_tempo(bpm);
                self.count_in.set_tempo(bpm);
            }
            Command::SetPlaying(playing) => {
                self.count_in.cancel();
                if !playing {
                    self.stop_notes();
                } else if let Some(take) = self.take.take() {
                    // Playing Mononym stops any take audition.
                    retire(&mut self.garbage, Garbage::Sample(take));
                }
                self.rhythm.set_playing(playing);
                self.clock.set_playing(playing);
                self.sequencer.set_playing(playing);
                self.update_bus_targets();
            }
            Command::SetRollClip { track, slot, notes } => {
                self.sequencer
                    .set_clip(track as usize, slot as usize, notes.as_deref());
                if let Some(notes) = notes {
                    // Copied in; the box is freed on the UI thread.
                    retire(&mut self.garbage, Garbage::Notes(notes));
                }
            }
            Command::LaunchRollClip { track, slot } => {
                self.sequencer.launch(track as usize, slot as usize)
            }
            Command::StopRoll { track } => self.sequencer.stop(track as usize),
            Command::SetRollMix(mix) => {
                self.roll_mix = mix;
                self.update_bus_targets();
            }
            Command::SetTrackVoice { track, voice } => {
                self.sequencer
                    .set_chord_lane(track as usize, voice.is_chords());
                // Notes already sounding finish on the voice they started on.
                // Ones played by hand end now: Sustain could hold them under
                // the new sound for good.
                if let Some(slot) = self.voices.get_mut(track as usize) {
                    let old = std::mem::replace(slot, voice);
                    if !old.same_sound(voice) {
                        let synth = &mut self.synth;
                        let sampler = &mut self.sampler;
                        self.live.end_track(track, &mut |note| {
                            if let LiveNote::Off { track, key } = note {
                                synth.note_off_key(track, key);
                                sampler.key_off(track, key);
                            }
                        });
                    }
                }
            }
            Command::SetRhythm(update) => {
                self.rhythm.apply(update);
                self.update_bus_targets();
            }
            Command::SetClip { lane, slot, clip } => {
                self.rhythm.set_clip(lane as usize, slot as usize, clip)
            }
            Command::LaunchClip { lane, slot } => self.rhythm.launch(lane as usize, slot as usize),
            Command::StopLane { lane } => self.rhythm.stop_lane(lane as usize),
            Command::StopAllClips => {
                self.rhythm.stop_all();
                self.sequencer.stop_all();
            }
            Command::LaunchScene { picks, roll_picks } => {
                let decode = |pick: u8| (pick != SCENE_STOP).then_some(pick);
                self.rhythm.launch_scene(picks.map(decode));
                self.sequencer.launch_scene(roll_picks.map(decode));
            }
            Command::ResetClock => {
                self.count_in.cancel();
                self.rhythm.request_reset();
                if !self.clock.is_playing() {
                    self.clock.reset();
                    self.restart_rolls();
                }
            }
            Command::SetTuning(tuning) => {
                self.tuning = tuning;
                self.release_rolls();
            }
            Command::SetKeyboard { track, map } => self.live.set_target(track, map),
            Command::RecordNotes(target) => {
                self.note_take.set_target(target);
                self.follow_take();
            }
            Command::SetSample { id, data } => {
                if let Some(previous) = self.sampler.set_sample(id, data) {
                    retire(&mut self.garbage, Garbage::Sample(previous));
                }
            }
            Command::StartCapture(capture) => {
                if let Some(previous) = self.capture.replace(capture) {
                    retire(&mut self.garbage, Garbage::Capture(previous));
                }
            }
            Command::StopCapture => {
                if let Some(capture) = &mut self.capture {
                    capture.request_stop();
                }
            }
            Command::SetMasterVolume(db) => {
                let target = 10f32.powf(db.clamp(-60.0, 12.0) / 20.0);
                self.master
                    .set_target(target, MASTER_RAMP_SECS * self.sample_rate as f32);
            }
            Command::SetMetronome { on, level } => self.metronome.set(on, level),
            Command::CountIn {
                id,
                bars,
                keep_clicking,
            } => {
                let playing = self.clock.is_playing().then(|| self.clock.tick_count());
                self.count_in.start(id, playing, bars, keep_clicking);
            }
            Command::CancelCountIn => self.count_in.cancel(),
            Command::PlayTake(sample) => {
                self.stop_notes();
                self.sequencer.set_playing(false);
                self.take_step = sample.sample_rate as f64 / self.sample_rate.max(1.0);
                self.take_position = 0.0;
                if let Some(previous) = self.take.replace(sample) {
                    retire(&mut self.garbage, Garbage::Sample(previous));
                }
            }
            Command::StopTake => {
                if let Some(take) = self.take.take() {
                    retire(&mut self.garbage, Garbage::Sample(take));
                }
            }
            Command::Preview(sample) => {
                let garbage = &mut self.garbage;
                self.sampler
                    .preview(sample, &mut |old| retire(garbage, Garbage::Sample(old)));
            }
            Command::StopPreview => self.sampler.stop_preview(),
        }
    }

    /// Releases every roll note and starts the rolls again from step 0.
    fn restart_rolls(&mut self) {
        let synth = &mut self.synth;
        let sampler = &mut self.sampler;
        self.sequencer.restart(&mut |activity| {
            if let StepActivity::Release { track, degree } = activity {
                synth.note_off_degree(track as u8, degree);
                sampler.note_off(track as u8, degree);
            }
        });
        for position in &self.positions {
            position.store(NO_STEP, Ordering::Relaxed);
        }
    }

    fn update_bus_targets(&mut self) {
        // Solo is one group across rolls and Rhythm tracks.
        let roll_solo = self.roll_mix.iter().any(|mix| mix.soloed);
        let any_solo = roll_solo || self.rhythm.any_solo();
        for (index, mix) in self.roll_mix.iter().enumerate() {
            let audible = !mix.muted && (!any_solo || mix.soloed);
            self.roll_gate[index].set_target(
                if audible { 1.0 } else { 0.0 },
                MUTE_RAMP_SECS * self.sample_rate as f32,
            );
            self.roll_level[index].set_target(
                mix.level.clamp(0.0, 1.0),
                LEVEL_RAMP_SECS * self.sample_rate as f32,
            );
        }
        let (gates, levels) = self.rhythm.gains(roll_solo);
        for index in 0..MAX_RHYTHM.min(MAX_TRACKS) {
            self.bus_gate[index].set_target(gates[index], MUTE_RAMP_SECS * self.sample_rate as f32);
            self.bus_level[index]
                .set_target(levels[index], LEVEL_RAMP_SECS * self.sample_rate as f32);
            // A closing gate kills its voices once the fade has finished, so
            // unmuting can't resume a sample half-way through.
            self.gate_killed[index] = gates[index] != 0.0;
        }
    }

    /// Releases roll notes, whose degrees mean new pitches in a new
    /// tuning. Chords hold until the next one, which is in the new tuning.
    fn release_rolls(&mut self) {
        for (track, voice) in self.voices.iter().enumerate() {
            if !voice.is_chords() {
                self.synth.release_source(track as u8);
            }
        }
        self.sampler.release_rolls();
        self.live.clear_sounding();
    }

    fn stop_notes(&mut self) {
        self.synth.all_notes_off();
        self.live.clear_sounding();
        self.sampler.release_rolls();
        self.sampler.release_chords();
        for position in &self.positions {
            position.store(NO_STEP, Ordering::Relaxed);
        }
    }

    fn take_place(&self) -> ClipPlace {
        self.note_take.target().map_or(ClipPlace::Silent, |target| {
            self.sequencer.place(
                usize::from(target.track),
                target.slot,
                self.clock.tick_count(),
            )
        })
    }

    fn follow_take(&mut self) {
        let place = self.take_place();
        self.note_take.follow(place);
    }

    /// Plays and ends the notes of a MIDI keyboard. `late` is how many ticks
    /// behind the player is.
    fn handle_key(&mut self, event: KeyEvent, late: f64) {
        let place = self.take_place();
        let take = &mut self.note_take;
        let take_track = take.target().map(|target| target.track);
        let tuning = &self.tuning;
        let base = self.root;
        let synth = &mut self.synth;
        let sampler = &mut self.sampler;
        let garbage = &mut self.garbage;
        let voices = &self.voices;
        self.live.handle(event, &mut |note| match note {
            LiveNote::On {
                track,
                key,
                degree,
                velocity,
            } => {
                if take_track == Some(track) {
                    take.press(key, degree, velocity, place, late);
                }
                let pitch = tuning.pitch(base + i32::from(degree));
                let velocity = f32::from(velocity) / 127.0;
                match voices.get(usize::from(track)) {
                    Some(TrackVoice::Synth(waveform)) => {
                        synth.note_on_key(track, key, pitch, velocity, *waveform);
                    }
                    Some(TrackVoice::Sample { id: Some(id), root }) => {
                        let rate = pitch_rate(pitch, *root);
                        sampler.key_on(track, key, *id, rate, velocity, &mut |old| {
                            retire(garbage, Garbage::Sample(old))
                        });
                    }
                    // No sample chosen, or a chord track, which keys don't
                    // play.
                    _ => {}
                }
            }
            LiveNote::Off { track, key } => {
                if take_track == Some(track) {
                    take.release(key, late);
                }
                // Both, since the voice may have changed while it sounded.
                synth.note_off_key(track, key);
                sampler.key_off(track, key);
            }
        });
    }

    fn advance_sequencer(&mut self, tick: Option<u64>) {
        let tuning = &self.tuning;
        let root = self.root;
        let synth = &mut self.synth;
        let sampler = &mut self.sampler;
        let garbage = &mut self.garbage;
        let voices = &self.voices;
        let positions = &self.positions;
        self.sequencer
            .process_tick(tick, &mut |activity| match activity {
                StepActivity::Step { track, step } => {
                    positions[track].store(step, Ordering::Relaxed);
                }
                StepActivity::Onset {
                    track,
                    degree,
                    velocity,
                } => {
                    let pitch = tuning.pitch(root + degree as i32);
                    let velocity = velocity as f32 / 127.0;
                    match voices[track] {
                        TrackVoice::Synth(waveform) => {
                            synth.note_on_degree(track as u8, degree, pitch, velocity, waveform);
                        }
                        TrackVoice::Sample { id: Some(id), root } => {
                            sampler.note_on(
                                track as u8,
                                degree,
                                id,
                                pitch_rate(pitch, root),
                                velocity,
                                &mut |old| retire(garbage, Garbage::Sample(old)),
                            );
                        }
                        TrackVoice::Sample { id: None, .. } => {}
                        TrackVoice::Pad(sound) => {
                            synth.pad_on(track as u8, degree, pad_pitch(degree), velocity, sound);
                        }
                        TrackVoice::SamplePad {
                            id: Some(id),
                            root,
                            hold,
                        } => {
                            let note = ChordNote {
                                track: track as u8,
                                degree,
                                id,
                                rate: pitch_rate(pad_pitch(degree), root),
                                velocity,
                                hold,
                            };
                            sampler
                                .chord_on(note, &mut |old| retire(garbage, Garbage::Sample(old)));
                        }
                        TrackVoice::SamplePad { id: None, .. } => {}
                    }
                }
                StepActivity::Release { track, degree } => {
                    // Both, since the voice may have changed while it sounded.
                    synth.note_off_degree(track as u8, degree);
                    sampler.note_off(track as u8, degree);
                }
            });
    }

    fn render_take(&mut self) -> f32 {
        let Some(take) = &self.take else {
            return 0.0;
        };
        let index = self.take_position as usize;
        if index >= take.samples.len() {
            if let Some(take) = self.take.take() {
                retire(&mut self.garbage, Garbage::Sample(take));
            }
            return 0.0;
        }
        let fraction = (self.take_position - index as f64) as f32;
        let current = take.samples[index];
        let next = take.samples.get(index + 1).copied().unwrap_or(0.0);
        self.take_position += self.take_step;
        current + (next - current) * fraction
    }

    fn process<T>(&mut self, output: &mut [T])
    where
        T: Sample + FromSample<f32>,
    {
        while let Ok(command) = self.commands.pop() {
            self.handle(command);
        }
        // A command may have stopped the music or switched the clip.
        self.follow_take();
        // The player plays to what they hear, which was rendered a while
        // ago, and their key waited half a block on average.
        let block = output.len() as f64 / self.channels as f64 / self.sample_rate;
        let late = (self.latency + block / 2.0).min(MAX_LATENCY_SECS);
        let late = late * self.clock.ticks_per_second();
        while let Ok(event) = self.key_events.pop() {
            self.handle_key(event, late);
        }
        let sample_rate = self.sample_rate;
        let heard_at = self.heard_at;
        for (index, frame) in output.chunks_mut(self.channels).enumerate() {
            let mut tick = self.clock.next_tick();
            if tick.is_some() {
                if self.rhythm.take_reset_at_boundary() {
                    // Reset lands on a Rhythm step: this tick becomes tick 0
                    // for the Rhythm tracks and the rolls alike.
                    self.clock.restart_from_current_tick();
                    self.rhythm.restart();
                    self.restart_rolls();
                    tick = Some(0);
                }
                let sampler = &mut self.sampler;
                let garbage = &mut self.garbage;
                self.rhythm.on_tick(&mut |slot, track| {
                    if let Some(sample) = track.sample {
                        sampler.trigger(slot as u8, sample, track.rate as f64, 1.0, &mut |old| {
                            retire(garbage, Garbage::Sample(old))
                        });
                    }
                });
            }
            if let Some(tick) = tick {
                self.tick.store(tick, Ordering::Relaxed);
            }
            let heard_at = || heard_at + (index as f64 * 1e9 / sample_rate) as u64;
            if let Some(bar) = self.count_in.frame(tick, heard_at) {
                self.metronome.click(bar);
            }
            if let Some(tick) = tick
                && !self.count_in.hushes_the_metronome()
            {
                self.metronome.on_tick(tick);
            }
            self.advance_sequencer(tick);
            if tick.is_some() {
                self.note_take.tick();
                self.follow_take();
            }

            for index in 0..MAX_TRACKS {
                let gate = self.bus_gate[index].next();
                let level = self.bus_level[index].next();
                self.bus_gains[index] = gate * level;
                if !self.gate_killed[index]
                    && self.bus_gate[index].target == 0.0
                    && self.bus_gate[index].finished()
                {
                    let garbage = &mut self.garbage;
                    self.sampler.kill_bus(index as u8, &mut |old| {
                        retire(garbage, Garbage::Sample(old))
                    });
                    self.gate_killed[index] = true;
                }
            }

            for index in 0..MAX_TRACKS {
                self.roll_gains[index] =
                    self.roll_gate[index].next() * self.roll_level[index].next();
            }

            let synth = self.synth.render_sample_with(&self.roll_gains);
            let garbage = &mut self.garbage;
            let samples =
                self.sampler
                    .render_frame(&self.bus_gains, &self.roll_gains, &mut |old| {
                        retire(garbage, Garbage::Sample(old))
                    });
            let take = self.render_take();
            let gain = self.master.next();
            // Auditions, the metronome and count-ins are heard and metered but left out
            // of recordings.
            let master = (synth + samples.mix + take) * gain;
            let heard = master + (samples.preview + self.metronome.next_sample()) * gain;

            self.meter.push_frame(heard, heard);
            let close = match &mut self.capture {
                Some(capture) => capture.push_frame(master, master, sample_rate),
                None => false,
            };
            if close && let Some(capture) = self.capture.take() {
                // Dropping the producer (on the UI thread) lets the writer
                // drain and close the file.
                retire(&mut self.garbage, Garbage::Capture(capture));
            }

            let value = T::from_sample(heard.clamp(-1.0, 1.0));
            for slot in frame {
                *slot = value;
            }
        }
        let playing = self.sequencer.is_playing();
        self.note_take.send_ready(playing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{NoteEvent, RhythmTrackParams};
    use crate::count_in::CountInState;
    use crate::note_take::TakeState;
    use crate::synth::PadSound;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Counts heap traffic on threads that have switched counting on, so a
    /// test can prove the callback never allocates or frees.
    struct Counting;

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static EVENTS: Cell<usize> = const { Cell::new(0) };
    }

    fn note_event() {
        let _ = COUNTING.try_with(|counting| {
            if counting.get() {
                let _ = EVENTS.try_with(|events| events.set(events.get() + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_event();
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            note_event();
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            note_event();
            unsafe { System.realloc(ptr, layout, size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn heap_events_during(run: impl FnOnce()) -> usize {
        EVENTS.with(|events| events.set(0));
        COUNTING.with(|counting| counting.set(true));
        run();
        COUNTING.with(|counting| counting.set(false));
        EVENTS.with(|events| events.get())
    }

    struct Harness {
        processor: AudioProcessor,
        commands: Producer<Command>,
        keys: KeySender,
        recorded: Consumer<RecordedNote>,
        take_state: Arc<NoteTakeShared>,
        garbage: Consumer<Garbage>,
    }

    impl Harness {
        fn new() -> Self {
            let (commands, consumer) = RingBuffer::new(256);
            let (garbage_producer, garbage) = RingBuffer::new(GARBAGE_CAPACITY);
            let positions = std::array::from_fn(|_| Arc::new(AtomicUsize::new(NO_STEP)));
            let (keys, key_events) = live::key_queue();
            let (recorded_producer, recorded) = RingBuffer::new(256);
            let take_state = Arc::new(NoteTakeShared::default());
            let processor = AudioProcessor::new(
                consumer,
                key_events,
                NoteTake::new(recorded_producer, Arc::clone(&take_state)),
                garbage_producer,
                48_000.0,
                1,
                positions,
                Arc::new(AtomicU64::new(0)),
                Arc::new(PeakMeter::new()),
            );
            Self {
                processor,
                commands,
                keys,
                recorded,
                take_state,
                garbage,
            }
        }

        fn send(&mut self, command: Command) {
            assert!(self.commands.push(command).is_ok());
        }

        fn send_all(&mut self, commands: Vec<Command>) {
            for command in commands {
                self.send(command);
            }
        }

        /// Renders `frames` frames in 512-frame buffers; returns the peak.
        fn peak(&mut self, frames: usize) -> f32 {
            let mut buffer = vec![0.0f32; 512];
            let mut peak = 0.0f32;
            for _ in 0..frames.div_ceil(512) {
                self.processor.process(&mut buffer);
                peak = buffer
                    .iter()
                    .fold(peak, |peak, value| peak.max(value.abs()));
            }
            peak
        }
    }

    fn sample(level: f32) -> Arc<SampleData> {
        Arc::new(SampleData {
            name: "test".to_string(),
            samples: Arc::new(vec![level; 48_000]),
            sample_rate: 48_000,
            source: None,
        })
    }

    /// Each track as a lane with its pattern in clip slot 0, launched.
    /// Lanes left out are deleted.
    fn rhythm(tracks: &[(usize, RhythmTrackParams)]) -> Vec<Command> {
        let mut lanes = [None; MAX_RHYTHM];
        for (slot, params) in tracks {
            lanes[*slot] = Some(params.lane());
        }
        let mut commands = vec![Command::SetRhythm(RhythmUpdate {
            lanes,
            ticks_per_step: 24,
        })];
        for (slot, params) in tracks {
            commands.push(Command::SetClip {
                lane: *slot as u8,
                slot: 0,
                clip: Some(params.clip()),
            });
            commands.push(Command::LaunchClip {
                lane: *slot as u8,
                slot: 0,
            });
        }
        commands
    }

    /// A roll with `notes` in clip slot 0, launched.
    fn roll(track: u8, notes: TrackNotes) -> Vec<Command> {
        vec![
            Command::SetRollClip {
                track,
                slot: 0,
                notes: Some(Box::new(notes)),
            },
            Command::LaunchRollClip { track, slot: 0 },
        ]
    }

    fn every_step(sample: u16, level: f32) -> RhythmTrackParams {
        RhythmTrackParams {
            steps: 4,
            pulses: 4,
            sample: Some(sample),
            level,
            ..RhythmTrackParams::default()
        }
    }

    #[test]
    fn each_track_has_its_own_mute_and_level() {
        let mut harness = Harness::new();
        harness.send(Command::SetSample {
            id: 0,
            data: Some(sample(0.1)),
        });
        harness.send(Command::SetSample {
            id: 1,
            data: Some(sample(0.1)),
        });
        let mut muted = every_step(0, 1.0);
        muted.muted = true;
        harness.send_all(rhythm(&[(0, muted), (1, every_step(1, 1.0))]));
        harness.send(Command::SetPlaying(true));
        let peak = harness.peak(48_000);
        assert!(
            peak > 0.05,
            "track 2 still plays when track 1 is muted ({peak})"
        );

        let mut harness = Harness::new();
        harness.send(Command::SetSample {
            id: 1,
            data: Some(sample(0.1)),
        });
        harness.send_all(rhythm(&[(0, every_step(0, 1.0)), (1, every_step(1, 0.5))]));
        harness.send(Command::SetPlaying(true));
        // One hit per 6000 samples on a 48 000-sample sample: up to 8 voices
        // overlap, each at 0.1 x 0.5.
        let peak = harness.peak(48_000);
        assert!(peak <= 0.4 + 1e-3, "track 2's level applies ({peak})");
    }

    #[test]
    fn muting_fades_and_kills_the_voices() {
        let mut harness = Harness::new();
        harness.send(Command::SetSample {
            id: 0,
            data: Some(sample(0.5)),
        });
        let mut once = every_step(0, 1.0);
        once.steps = 32;
        once.pulses = 1;
        harness.send_all(rhythm(&[(0, once)]));
        harness.send(Command::SetPlaying(true));
        assert!(harness.peak(1024) > 0.4);
        let mut muted = once;
        muted.muted = true;
        harness.send_all(rhythm(&[(0, muted)]));
        // A 5 ms fade, then silence; unmuting doesn't bring the voice back.
        harness.peak(1024);
        assert_eq!(harness.peak(2048), 0.0);
        harness.send_all(rhythm(&[(0, once)]));
        assert_eq!(harness.peak(2048), 0.0);
    }

    #[test]
    fn plugging_in_headphones_does_not_end_the_sound() {
        assert!(!ends_the_sound(cpal::ErrorKind::DeviceChanged));
        assert!(ends_the_sound(cpal::ErrorKind::DeviceNotAvailable));
        assert!(ends_the_sound(cpal::ErrorKind::StreamInvalidated));
    }

    /// Renders until something is heard, and returns the frame it began at.
    fn first_sound(harness: &mut Harness, frames: usize) -> Option<usize> {
        let mut frame = [0.0f32; 1];
        (0..frames).find(|_| {
            harness.processor.process(&mut frame);
            frame[0].abs() > 1e-4
        })
    }

    #[test]
    fn the_metronome_clicks_on_the_beat_and_only_while_playing() {
        let mut harness = Harness::new();
        harness.send(Command::SetMetronome {
            on: true,
            level: 0.5,
        });
        assert_eq!(harness.peak(48_000), 0.0, "stopped");
        harness.send(Command::SetPlaying(true));
        // 24 000 samples to a beat at 120 BPM.
        let first = first_sound(&mut harness, 24_000).unwrap();
        assert!(first < 260, "{first}");
        harness.peak(4096);
        let second = first_sound(&mut harness, 24_000).unwrap() + 4097;
        assert!(second.abs_diff(24_000) <= 2, "{second}");
        // Reset lands on the next 16th and clicks there.
        harness.peak(4096);
        harness.send(Command::ResetClock);
        let reset = first_sound(&mut harness, 24_000).unwrap() + 4096;
        assert!(reset <= 6_002, "{reset}");
        harness.peak(4096);
        harness.send(Command::SetPlaying(false));
        assert_eq!(harness.peak(48_000), 0.0, "stopped again");
    }

    #[test]
    fn the_metronome_is_heard_but_not_recorded() {
        let dir = std::env::temp_dir().join(format!("mononym-click-{}", std::process::id()));
        let mut harness = Harness::new();
        let (capture, take) = recorder::start_capture(&dir.join("take 1.wav"), 48_000).unwrap();
        harness.send(Command::StartCapture(capture));
        harness.send(Command::SetMetronome {
            on: true,
            level: 0.5,
        });
        harness.send(Command::SetPlaying(true));
        assert!(harness.peak(24_000) > 0.1);
        assert!(take.shared.frames() >= 24_000);
        assert_eq!(take.shared.peak(), 0.0);
        drop(harness);
        for _ in 0..400 {
            if take.shared.finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_count_in_clicks_with_the_metronome_off_and_the_music_stopped() {
        let mut harness = Harness::new();
        harness.send(Command::SetMetronome {
            on: false,
            level: 0.5,
        });
        let state = harness.processor.count_in_state();
        harness.send(Command::CountIn {
            id: 1,
            bars: 1,
            keep_clicking: false,
        });
        assert!(harness.peak(24_000) > 0.1);
        // Four beats of 24 000 samples, then silence from where it says.
        harness.processor.heard_at = 1_000_000_000;
        let mut frame = vec![0.0f32; 96_000];
        harness.processor.process(&mut frame);
        let CountInState::Done { heard_at, .. } = state.get(1) else {
            panic!("{:?}", state.get(1));
        };
        // 47 blocks of 512 had gone by.
        let end = 96_000 - 47 * 512;
        let at = (heard_at - 1_000_000_000) * 48 / 1_000_000;
        assert!(at.abs_diff(end) < 260, "{at} against {end}");
        assert_eq!(harness.peak(96_000), 0.0);
        assert!(!harness.processor.clock.is_playing());
    }

    #[test]
    fn a_recording_in_time_hushes_the_metronome_until_it_ends() {
        let mut harness = Harness::new();
        harness.send(Command::SetMetronome {
            on: true,
            level: 0.5,
        });
        harness.send(Command::SetPlaying(true));
        harness.peak(512);
        harness.send(Command::CountIn {
            id: 1,
            bars: 1,
            keep_clicking: false,
        });
        // Clicks through the rest of the first bar...
        for _ in 0..3 {
            assert!(harness.peak(24_000) > 0.1);
        }
        harness.peak(20_000);
        // ...then nothing for the bar being recorded...
        assert_eq!(harness.peak(94_000), 0.0);
        // ...and carries on after it.
        assert!(harness.peak(24_000) > 0.1);
    }

    #[test]
    fn starting_or_stopping_the_music_cancels_a_count_in() {
        for command in [
            Command::SetPlaying(true),
            Command::SetPlaying(false),
            Command::ResetClock,
        ] {
            let mut harness = Harness::new();
            let state = harness.processor.count_in_state();
            harness.send(Command::CountIn {
                id: 1,
                bars: 1,
                keep_clicking: false,
            });
            harness.peak(1024);
            harness.send(command);
            harness.peak(200_000);
            assert_eq!(state.get(1), CountInState::Cancelled);
        }
    }

    #[test]
    fn the_counter_sees_allocations() {
        let events = heap_events_during(|| {
            std::hint::black_box(vec![1u8; 64]);
        });
        assert!(events >= 2);
    }

    #[test]
    fn the_callback_never_allocates_or_frees() {
        let mut harness = Harness::new();
        harness.send(Command::SetSample {
            id: 0,
            data: Some(sample(0.2)),
        });
        harness.send(Command::SetSample {
            id: 1,
            data: Some(sample(0.2)),
        });
        harness.send_all(roll(
            0,
            TrackNotes::from_notes(
                16,
                &[NoteEvent::new(0, 2, 3, 100), NoteEvent::new(4, 1, 7, 90)],
            ),
        ));
        harness.send_all(rhythm(&[(0, every_step(0, 1.0)), (1, every_step(1, 0.5))]));
        harness.send(Command::SetPlaying(true));
        // Warm up outside the measurement (first-use lazies in std, if any).
        harness.peak(4096);

        // Queue a burst of edits that used to allocate or free in the callback.
        let mut edited = every_step(1, 0.5);
        edited.steps = 7;
        edited.pulses = 3;
        harness.send_all(rhythm(&[(0, every_step(0, 1.0)), (1, edited)]));
        harness.send_all(rhythm(&[(1, edited)])); // delete track 1
        harness.send(Command::LaunchScene {
            picks: [0, 1, 255, 255, 255, 255, 255, 255],
            roll_picks: [0, 255, 255, 255, 255, 255, 255, 255],
        });
        harness.send(Command::SetRollMix(
            [RollMix {
                level: 0.5,
                muted: false,
                soloed: true,
            }; MAX_TRACKS],
        ));
        harness.send(Command::StopRoll { track: 0 });
        harness.send(Command::LaunchRollClip { track: 0, slot: 0 });
        harness.send(Command::SetRollClip {
            track: 0,
            slot: 1,
            notes: Some(Box::new(TrackNotes::from_notes(
                8,
                &[NoteEvent::new(0, 1, 2, 100)],
            ))),
        });
        harness.send(Command::StopAllClips);
        harness.send(Command::SetSample {
            id: 0,
            data: Some(sample(0.3)),
        });
        harness.send(Command::SetTuning(TuningTable::new(
            &TuningSystem::EqualTemperament {
                divisions: 31,
                reference_hz: 261.6,
            },
        )));
        harness.send(Command::PlayTake(sample(0.1)));
        harness.send(Command::StopTake);
        harness.send(Command::SetMetronome {
            on: true,
            level: 0.5,
        });
        harness.send(Command::CountIn {
            id: 1,
            bars: 1,
            keep_clicking: false,
        });
        harness.send(Command::SetTrackVoice {
            track: 0,
            voice: TrackVoice::Sample {
                id: Some(1),
                root: Cents::C4,
            },
        });
        harness.send(Command::Preview(sample(0.1)));
        harness.send(Command::Preview(sample(0.1)));
        harness.send(Command::StopPreview);
        harness.send(Command::ResetClock);

        let mut buffer = vec![0.0f32; 512];
        let events = heap_events_during(|| {
            for _ in 0..200 {
                harness.processor.process(&mut buffer);
            }
        });
        assert_eq!(events, 0, "allocations or frees in the audio callback");
        // Everything replaced came back to be dropped here.
        let mut returned = 0;
        while harness.garbage.pop().is_ok() {
            returned += 1;
        }
        assert!(returned >= 2);
    }

    fn down(key: u8) -> KeyEvent {
        KeyEvent::Down { key, velocity: 127 }
    }

    /// Keys on roll 0, one per degree, playing a held sample or the synth.
    fn keyboard(sampled: bool) -> Harness {
        let mut harness = Harness::new();
        harness.send(Command::SetSample {
            id: 1,
            data: Some(sample(0.5)),
        });
        if sampled {
            harness.send(Command::SetTrackVoice {
                track: 0,
                voice: TrackVoice::Sample {
                    id: Some(1),
                    root: Cents::C4,
                },
            });
        }
        harness.send(Command::SetKeyboard {
            track: Some(0),
            map: KeyMap::every_step(),
        });
        harness
    }

    #[test]
    fn keys_play_the_roll_while_stopped_and_end_when_let_go() {
        for sampled in [false, true] {
            let mut harness = keyboard(sampled);
            harness.keys.send(down(60));
            assert!(harness.peak(2048) > 0.05);
            harness.keys.send(KeyEvent::Up { key: 60 });
            harness.peak(24_000);
            assert_eq!(harness.peak(512), 0.0);
        }
    }

    #[test]
    fn a_harder_press_is_louder() {
        let mut peaks = [30, 120].map(|velocity| {
            let mut harness = keyboard(true);
            harness.keys.send(KeyEvent::Down { key: 60, velocity });
            harness.peak(1024)
        });
        peaks[0] *= 3.0;
        assert!(peaks[0] < peaks[1]);
    }

    #[test]
    fn keys_follow_the_rolls_mute() {
        for sampled in [false, true] {
            let mut harness = keyboard(sampled);
            let mut mix = [RollMix::default(); MAX_TRACKS];
            mix[0].muted = true;
            harness.send(Command::SetRollMix(mix));
            harness.peak(512);
            harness.keys.send(down(60));
            assert_eq!(harness.peak(1024), 0.0);
        }
    }

    #[test]
    fn a_clip_note_ending_leaves_the_same_key_held() {
        for sampled in [false, true] {
            let mut harness = keyboard(sampled);
            let notes = [NoteEvent::new(0, 1, 0, 100)];
            harness.send_all(roll(0, TrackNotes::from_notes(16, &notes)));
            harness.keys.send(down(60));
            harness.send(Command::SetPlaying(true));
            // The clip's note ends after 6000 samples and fades out by 15000.
            harness.peak(18_000);
            assert!(harness.peak(512) > 0.05);
        }
    }

    #[test]
    fn stop_and_a_new_tuning_end_held_keys() {
        let tuning = TuningTable::new(&TuningSystem::default());
        for command in [Command::SetPlaying(false), Command::SetTuning(tuning)] {
            let mut harness = keyboard(true);
            harness.keys.send(down(60));
            harness.peak(512);
            harness.send(command);
            harness.peak(4096);
            assert_eq!(harness.peak(512), 0.0);
        }
    }

    #[test]
    fn keys_on_a_sampled_roll_play_only_the_sample() {
        let mut harness = keyboard(true);
        // Roll 1 has a synth sound, as in a new project.
        harness.send(Command::SetPlaying(true));
        for key in 48..72 {
            harness.keys.send(down(key));
            harness.peak(512);
            assert_eq!(harness.processor.synth.held_voices(), 0);
            harness.keys.send(KeyEvent::Up { key });
        }
    }

    #[test]
    fn black_keys_are_silent_in_a_scale() {
        let tuning = TuningSystem::EqualTemperament {
            divisions: 19,
            reference_hz: Cents::C4.hz(),
        };
        let scale = mononym_core::scale::Scale::nearest_major(&tuning).unwrap();
        for sampled in [false, true] {
            let mut harness = keyboard(sampled);
            harness.send(Command::SetKeyboard {
                track: Some(0),
                map: KeyMap::scale(&scale, 19),
            });
            for key in [61, 63, 66, 68, 70] {
                harness.keys.send(down(key));
            }
            assert_eq!(harness.peak(4096), 0.0);
            harness.keys.send(down(62));
            assert!(harness.peak(2048) > 0.05);
        }
    }

    const TAKE: TakeTarget = TakeTarget {
        id: 7,
        track: 0,
        slot: 0,
    };

    fn recorded(harness: &mut Harness) -> Vec<NoteEvent> {
        std::iter::from_fn(|| harness.recorded.pop().ok())
            .map(|recorded| recorded.note)
            .collect()
    }

    #[test]
    fn keys_are_recorded_where_they_were_played() {
        let mut harness = keyboard(true);
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        harness.send(Command::RecordNotes(Some(TAKE)));
        harness.peak(512);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Waiting));
        harness.send(Command::SetPlaying(true));
        // 6000 samples to a step, so these land on steps 4 and 7.
        harness.peak(6000 * 4);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Recording));
        harness.keys.send(down(65));
        harness.peak(6000 * 3);
        harness.keys.send(KeyEvent::Up { key: 65 });
        harness.peak(1024);
        assert_eq!(recorded(&mut harness), [NoteEvent::new(4, 3, 5, 127)]);
        // Stop ends the take, with the held key's note in it.
        harness.keys.send(down(60));
        harness.peak(6000);
        harness.send(Command::SetPlaying(false));
        harness.peak(512);
        assert_eq!(recorded(&mut harness), [NoteEvent::new(7, 1, 0, 127)]);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Off));
    }

    #[test]
    fn recording_ends_when_the_roll_switches_clip() {
        let mut harness = keyboard(true);
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        harness.send(Command::SetRollClip {
            track: 0,
            slot: 1,
            notes: Some(Box::new(TrackNotes::from_notes(16, &[]))),
        });
        harness.send(Command::SetPlaying(true));
        harness.send(Command::RecordNotes(Some(TAKE)));
        harness.peak(6000);
        harness.send(Command::LaunchRollClip { track: 0, slot: 1 });
        harness.peak(6000 * 14);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Recording));
        harness.peak(6000 * 2);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Off));
    }

    #[test]
    fn recording_waits_for_a_queued_clip() {
        let mut harness = keyboard(true);
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        harness.send(Command::SetRollClip {
            track: 0,
            slot: 1,
            notes: Some(Box::new(TrackNotes::from_notes(16, &[]))),
        });
        harness.send(Command::SetPlaying(true));
        harness.peak(6000);
        harness.send(Command::LaunchRollClip { track: 0, slot: 1 });
        harness.send(Command::RecordNotes(Some(TakeTarget { slot: 1, ..TAKE })));
        harness.peak(6000 * 8);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Waiting));
        // A whisker before the bar, at 96,000 samples.
        harness.peak(94_000 - 6000 * 9 - 1024);
        harness.keys.send(down(60));
        harness.peak(6000 * 2);
        assert_eq!(harness.take_state.state(7), Some(TakeState::Recording));
        harness.keys.send(KeyEvent::Up { key: 60 });
        harness.peak(1024);
        let notes = recorded(&mut harness);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].start, 0);
    }

    #[test]
    fn choosing_another_sound_ends_sustained_notes_of_the_old_one() {
        let mut harness = keyboard(false);
        harness.keys.send(KeyEvent::Sustain(true));
        harness.keys.send(down(60));
        harness.keys.send(KeyEvent::Up { key: 60 });
        harness.peak(512);
        assert_eq!(harness.processor.synth.held_voices(), 1);
        harness.send(Command::SetTrackVoice {
            track: 0,
            voice: TrackVoice::Sample {
                id: Some(1),
                root: Cents::C4,
            },
        });
        harness.keys.send(down(64));
        harness.peak(512);
        assert_eq!(harness.processor.synth.held_voices(), 0);
    }

    #[test]
    fn playing_keys_never_touches_the_heap() {
        for sampled in [false, true] {
            let mut harness = keyboard(sampled);
            // More notes than there are voices, so some are stolen.
            for key in 20..110 {
                harness.keys.send(down(key));
            }
            harness.keys.send(KeyEvent::Sustain(true));
            harness.keys.send(KeyEvent::Up { key: 60 });
            harness.keys.send(down(60));
            harness.keys.send(KeyEvent::AllOff);
            harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
            harness.send(Command::RecordNotes(Some(TAKE)));
            harness.send(Command::SetPlaying(true));
            let mut buffer = vec![0.0f32; 512];
            let events = heap_events_during(|| {
                for _ in 0..20 {
                    harness.processor.process(&mut buffer);
                }
            });
            assert_eq!(events, 0);
        }
    }

    #[test]
    fn reset_restarts_rolls_with_the_rhythm_on_a_step() {
        let mut harness = Harness::new();
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        harness.send_all(rhythm(&[(0, every_step(0, 1.0))]));
        harness.send(Command::SetPlaying(true));
        // 120 BPM at 48 kHz: 250 samples a tick, 6000 a 16th step.
        harness.peak(6000 * 3 + 1000);
        harness.send(Command::ResetClock);
        harness.peak(512);
        let shared = harness.processor.rhythm.shared();
        assert!(shared.global_step() >= 3, "no reset until the step ends");
        harness.peak(6000);
        assert_eq!(shared.global_step(), 0);
        assert_eq!(harness.processor.positions[0].load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_chord_on_one_roll_holds_every_note() {
        let mut harness = Harness::new();
        let chord = [
            NoteEvent::new(0, 8, 0, 100),
            NoteEvent::new(0, 8, 6, 100),
            NoteEvent::new(0, 8, 11, 100),
        ];
        harness.send_all(roll(0, TrackNotes::from_notes(16, &chord)));
        harness.send(Command::SetPlaying(true));
        // Into step 1 of the chord's 8.
        harness.peak(6000 + 1000);
        assert_eq!(harness.processor.synth.held_voices(), 3);
    }

    fn sampled_roll(harness: &mut Harness, notes: &[NoteEvent]) {
        harness.send(Command::SetSample {
            id: 0,
            data: Some(sample(0.2)),
        });
        harness.send(Command::SetTrackVoice {
            track: 0,
            voice: TrackVoice::Sample {
                id: Some(0),
                root: Cents::C4,
            },
        });
        harness.send_all(roll(0, TrackNotes::from_notes(16, notes)));
    }

    #[test]
    fn a_sampled_roll_plays_chords_and_fades_at_the_note_end() {
        let mut harness = Harness::new();
        // A two-step chord, then nothing for the rest of the roll.
        sampled_roll(
            &mut harness,
            &[NoteEvent::new(0, 2, 0, 127), NoteEvent::new(0, 2, 6, 127)],
        );
        harness.send(Command::SetPlaying(true));
        // Both notes sound: two voices at 0.2, through the roll gain of 0.5.
        let peak = harness.peak(6000);
        assert!((peak - 0.2).abs() < 0.01, "chord peak {peak}");
        assert!(
            harness.processor.synth.held_voices() == 0,
            "no synth voices"
        );
        // The notes end at step 2 (12 000 samples), then fade over 50 ms.
        harness.peak(6000 + 2400 + 512);
        assert_eq!(harness.peak(2048), 0.0, "silent after the release");
    }

    #[test]
    fn a_sampled_roll_without_a_sample_is_silent() {
        let mut harness = Harness::new();
        harness.send(Command::SetTrackVoice {
            track: 0,
            voice: TrackVoice::Sample {
                id: None,
                root: Cents::C4,
            },
        });
        harness.send_all(roll(
            0,
            TrackNotes::from_notes(16, &[NoteEvent::new(0, 4, 0, 127)]),
        ));
        harness.send(Command::SetPlaying(true));
        assert_eq!(harness.peak(12_000), 0.0);
    }

    #[test]
    fn stop_fades_sampled_roll_notes() {
        let mut harness = Harness::new();
        sampled_roll(&mut harness, &[NoteEvent::new(0, 16, 0, 127)]);
        harness.send(Command::SetPlaying(true));
        assert!(harness.peak(2048) > 0.05);
        harness.send(Command::SetPlaying(false));
        harness.peak(2400 + 512);
        assert_eq!(harness.peak(1024), 0.0);
    }

    #[test]
    fn an_audition_plays_over_the_music_without_stopping_it() {
        let mut harness = Harness::new();
        harness.send_all(roll(
            0,
            TrackNotes::from_notes(16, &[NoteEvent::new(0, 16, 0, 127)]),
        ));
        harness.send(Command::SetPlaying(true));
        harness.peak(1024);
        harness.send(Command::Preview(sample(0.25)));
        harness.peak(1024);
        assert!(harness.processor.clock.is_playing());
        assert_eq!(harness.processor.synth.held_voices(), 1);
        harness.send(Command::StopPreview);
        harness.send(Command::SetPlaying(false));
        // 5 ms audition fade and the synth's release, then silence.
        harness.peak(48_000);
        assert_eq!(harness.peak(1024), 0.0);
    }

    #[test]
    fn solo_is_shared_by_rolls_and_rhythm_tracks() {
        let mut harness = Harness::new();
        harness.send_all(rhythm(&[(0, every_step(0, 1.0))]));
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        let soloed = |soloed: bool| RollMix {
            soloed,
            ..RollMix::default()
        };
        let mut mix = [RollMix::default(); MAX_TRACKS];
        mix[0] = soloed(true);
        harness.send(Command::SetRollMix(mix));
        harness.peak(1024);
        assert_eq!(
            harness.processor.bus_gains[0], 0.0,
            "a soloed roll silences drums"
        );
        assert_eq!(harness.processor.roll_gains[0], 1.0);
        assert_eq!(harness.processor.roll_gains[1], 0.0, "and other rolls");

        mix[0] = soloed(false);
        harness.send(Command::SetRollMix(mix));
        let mut drums = every_step(0, 1.0);
        drums.soloed = true;
        harness.send_all(rhythm(&[(0, drums)]));
        harness.peak(1024);
        assert_eq!(harness.processor.bus_gains[0], 1.0);
        assert_eq!(
            harness.processor.roll_gains[0], 0.0,
            "soloed drums silence rolls"
        );
    }

    #[test]
    fn a_roll_level_and_mute_ramp() {
        let mut harness = Harness::new();
        let mut mix = [RollMix::default(); MAX_TRACKS];
        mix[0].level = 0.5;
        harness.send(Command::SetRollMix(mix));
        harness.peak(1024);
        assert!((harness.processor.roll_gains[0] - 0.5).abs() < 1e-6);
        mix[0].muted = true;
        harness.send(Command::SetRollMix(mix));
        // One sample in, the 5 ms ramp has only just begun.
        let mut one = [0.0f32; 1];
        harness.processor.process(&mut one);
        assert!(harness.processor.roll_gains[0] > 0.4);
        harness.peak(1024);
        assert_eq!(harness.processor.roll_gains[0], 0.0);
    }

    #[test]
    fn a_scene_switches_rolls_and_rhythm_on_the_same_bar() {
        let mut harness = Harness::new();
        harness.send_all(rhythm(&[(0, every_step(0, 1.0))]));
        harness.send(Command::SetClip {
            lane: 0,
            slot: 1,
            clip: Some(every_step(0, 1.0).clip()),
        });
        harness.send_all(roll(0, TrackNotes::from_notes(16, &[])));
        harness.send(Command::SetRollClip {
            track: 0,
            slot: 2,
            notes: Some(Box::new(TrackNotes::from_notes(16, &[]))),
        });
        harness.send(Command::SetPlaying(true));
        harness.peak(6000 * 5);
        harness.send(Command::LaunchScene {
            picks: [1, 255, 255, 255, 255, 255, 255, 255],
            roll_picks: [2, 255, 255, 255, 255, 255, 255, 255],
        });
        let rhythm = harness.processor.rhythm.shared();
        let rolls = harness.processor.sequencer.shared();
        // Just short of the bar (96 000 samples), nothing has switched.
        harness.peak(6000 * 10);
        assert_eq!(rhythm.slot(0).and_then(|view| view.playing), Some(0));
        assert_eq!(rolls.roll(0).playing, Some(0));
        harness.peak(6000);
        assert_eq!(rhythm.slot(0).and_then(|view| view.playing), Some(1));
        assert_eq!(rolls.roll(0).playing, Some(2));
    }

    /// Two bars of chords on lane 7: `low` then `high`, in pad degrees.
    fn pad_clip(low: i16, high: i16) -> TrackNotes {
        TrackNotes::from_notes(
            32,
            &[
                NoteEvent::new(0, 16, low, 100),
                NoteEvent::new(0, 16, low + 4000, 100),
                NoteEvent::new(16, 16, high, 100),
            ],
        )
    }

    fn pad_lane(notes: TrackNotes) -> Vec<Command> {
        let mut commands = vec![Command::SetTrackVoice {
            track: 7,
            voice: TrackVoice::Pad(PadSound::Warm),
        }];
        commands.extend(roll(7, notes));
        commands
    }

    #[test]
    fn a_chord_holds_through_a_tuning_change() {
        let mut harness = Harness::new();
        harness.send_all(pad_lane(pad_clip(0, 800)));
        harness.send(Command::SetPlaying(true));
        harness.peak(24_000);
        harness.send(Command::SetTuning(TuningTable::new(
            &TuningSystem::EqualTemperament {
                divisions: 12,
                reference_hz: 261.6,
            },
        )));
        harness.peak(512);
        assert_eq!(harness.processor.synth.held_voices(), 2);
    }

    #[test]
    fn chords_play_a_sample_for_as_long_as_they_last() {
        use crate::analysis::{analyse, tests};
        let data = Arc::new(tests::data(48_000, 0.5, |time| tests::tone(261.6, time)));
        for (hold, sounds) in [(analyse(&data).hold, true), (None, false)] {
            let mut harness = Harness::new();
            harness.send(Command::SetSample {
                id: 3,
                data: Some(Arc::clone(&data)),
            });
            let mut commands = pad_lane(pad_clip(0, 800));
            commands[0] = Command::SetTrackVoice {
                track: 7,
                voice: TrackVoice::SamplePad {
                    id: Some(3),
                    root: Cents::C4,
                    hold,
                },
            };
            harness.send_all(commands);
            harness.send(Command::SetPlaying(true));
            assert!(harness.peak(4800) > 0.05);
            harness.peak(48_000);
            assert_eq!(harness.peak(4800) > 0.05, sounds, "a second in");
            // Launching, editing and looping it never allocates.
            harness.send(Command::SetRollClip {
                track: 7,
                slot: 0,
                notes: Some(Box::new(pad_clip(400, 1200))),
            });
            harness.send(Command::SetTempo { bpm: 300.0 });
            let mut buffer = vec![0.0f32; 512];
            let events = heap_events_during(|| {
                for _ in 0..400 {
                    harness.processor.process(&mut buffer);
                }
            });
            assert_eq!(events, 0);
        }
    }

    #[test]
    fn soloing_a_rhythm_track_silences_the_chords() {
        let mut harness = Harness::new();
        harness.send_all(pad_lane(pad_clip(0, 800)));
        harness.send(Command::SetPlaying(true));
        assert!(harness.peak(24_000) > 0.05);
        let mut soloed = every_step(0, 1.0);
        soloed.soloed = true;
        harness.send_all(rhythm(&[(0, soloed)]));
        harness.peak(1024);
        assert_eq!(harness.peak(24_000), 0.0);
    }

    #[test]
    fn chord_lanes_never_allocate_in_the_callback() {
        let mut harness = Harness::new();
        harness.send_all(pad_lane(pad_clip(0, 800)));
        harness.send(Command::SetPlaying(true));
        harness.peak(4096);
        harness.send(Command::SetRollClip {
            track: 7,
            slot: 0,
            notes: Some(Box::new(pad_clip(400, 1200))),
        });
        harness.send(Command::SetTempo { bpm: 300.0 });
        harness.send(Command::StopRoll { track: 7 });
        harness.send(Command::LaunchRollClip { track: 7, slot: 0 });
        let mut buffer = vec![0.0f32; 512];
        let events = heap_events_during(|| {
            for _ in 0..200 {
                harness.processor.process(&mut buffer);
            }
        });
        assert_eq!(events, 0);
    }
}
