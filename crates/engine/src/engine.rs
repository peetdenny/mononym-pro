//! cpal output stream. The audio callback is the master clock: it drains
//! UI commands from a lock-free queue, advances the PPQ clock one sample at a
//! time, and drives the piano-roll sequencer and the Rhythm tracks.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use mononym_core::rhythm::euclidean;
use mononym_core::tuning::{Cents, TuningSystem};
use rtrb::{Consumer, Producer, RingBuffer};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::clock::Clock;
use crate::command::{Command, MAX_RHYTHM, MAX_TRACKS, NoteEvent, RhythmUpdate, TrackNotes, TrackUpdate};
use crate::master::PeakMeter;
use crate::recorder::{self, Capture, Take};
use crate::rhythm::Rhythm;
use crate::sampler::Sampler;
use crate::samples::SampleData;
use crate::sequencer::{Sequencer, StepActivity};
use crate::synth::{Synth, Waveform};

const NO_STEP: usize = usize::MAX;
const MUTE_RAMP_SECS: f32 = 0.005;
const LEVEL_RAMP_SECS: f32 = 0.010;
const MASTER_RAMP_SECS: f32 = 0.010;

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
    positions: [Arc<AtomicUsize>; MAX_TRACKS],
    tick: Arc<AtomicU64>,
    meter: Arc<PeakMeter>,
    sample_rate: f64,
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
        // A short buffer keeps playing responsive, but a debug-build callback
        // needs headroom; 512 frames is a good compromise for a lab.
        if let cpal::SupportedBufferSize::Range { min, max } = buffer_range {
            config.buffer_size = cpal::BufferSize::Fixed(512.clamp(min, max));
        }
        let sample_rate = config.sample_rate as f64;

        let (producer, consumer) = RingBuffer::new(1024);
        let positions: [Arc<AtomicUsize>; MAX_TRACKS] =
            std::array::from_fn(|_| Arc::new(AtomicUsize::new(NO_STEP)));
        let processor_positions = std::array::from_fn(|track| Arc::clone(&positions[track]));
        let tick = Arc::new(AtomicU64::new(0));
        let meter = Arc::new(PeakMeter::new());
        let processor = AudioProcessor::new(
            consumer,
            sample_rate,
            config.channels as usize,
            processor_positions,
            Arc::clone(&tick),
            Arc::clone(&meter),
        );

        let err_fn = |err: cpal::Error| eprintln!("mononym audio error: {err}");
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
            positions,
            tick,
            meter,
            sample_rate,
        })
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

    pub fn set_track(&mut self, track: usize, notes: TrackNotes) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::SetTrack(TrackUpdate {
            track: track as u8,
            notes,
        }))
    }

    pub fn set_track_voice(&mut self, track: usize, waveform: Waveform) -> Result<(), EngineError> {
        if track >= MAX_TRACKS {
            return Err(EngineError::TrackOutOfRange(track));
        }
        self.send(Command::SetTrackVoice {
            track: track as u8,
            waveform,
        })
    }

    pub fn set_rhythm(&mut self, update: RhythmUpdate) -> Result<(), EngineError> {
        self.send(Command::SetRhythm(update))
    }

    pub fn reset_clock(&mut self) -> Result<(), EngineError> {
        self.send(Command::ResetClock)
    }

    pub fn set_tuning(&mut self, tuning: TuningSystem) -> Result<(), EngineError> {
        self.send(Command::SetTuning(tuning))
    }

    pub fn load_bank(&mut self, bank: Vec<Arc<SampleData>>) -> Result<(), EngineError> {
        self.send(Command::LoadBank(bank))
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
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| processor.process(data),
            err_fn,
            None,
        )
        .map_err(|e| EngineError::Backend(e.to_string()))
}

struct AudioProcessor {
    commands: Consumer<Command>,
    synth: Synth,
    sampler: Sampler,
    sequencer: Sequencer,
    rhythm: Rhythm,
    clock: Clock,
    tuning: TuningSystem,
    root: i32,
    last_pitch: [Option<Cents>; MAX_TRACKS],
    waveforms: [Waveform; MAX_TRACKS],
    channels: usize,
    positions: [Arc<AtomicUsize>; MAX_TRACKS],
    tick: Arc<AtomicU64>,
    meter: Arc<PeakMeter>,
    bus_gate: [Ramp; MAX_TRACKS],
    bus_level: [Ramp; MAX_TRACKS],
    bus_gains: [f32; MAX_TRACKS],
    gate_killed: [bool; MAX_TRACKS],
    master: Ramp,
    capture: Option<Capture>,
    take: Option<Arc<SampleData>>,
    take_position: f64,
    take_step: f64,
    sample_rate: f64,
}

impl AudioProcessor {
    fn new(
        commands: Consumer<Command>,
        sample_rate: f64,
        channels: usize,
        positions: [Arc<AtomicUsize>; MAX_TRACKS],
        tick: Arc<AtomicU64>,
        meter: Arc<PeakMeter>,
    ) -> Self {
        let mut sequencer = Sequencer::new(sample_rate);
        let default_notes: Vec<NoteEvent> = euclidean(16, 4, 0)
            .into_iter()
            .enumerate()
            .filter(|(_, on)| *on)
            .enumerate()
            .map(|(ordinal, (step, _))| NoteEvent::new(step, 1, ordinal as i16, 100))
            .collect();
        sequencer.set_track(0, TrackNotes::from_notes(16, &default_notes));

        Self {
            commands,
            synth: Synth::new(sample_rate as f32),
            sampler: Sampler::new(sample_rate as f32),
            sequencer,
            rhythm: Rhythm::new(),
            clock: Clock::new(sample_rate),
            // 19-EDO makes the microtonal character audible immediately.
            tuning: TuningSystem::EqualTemperament {
                divisions: 19,
                reference_hz: Cents::C4.hz(),
            },
            root: 0,
            last_pitch: [None; MAX_TRACKS],
            waveforms: [Waveform::Sine; MAX_TRACKS],
            channels: channels.max(1),
            positions,
            tick,
            meter,
            bus_gate: [Ramp::new(0.0); MAX_TRACKS],
            bus_level: [Ramp::new(0.0); MAX_TRACKS],
            bus_gains: [0.0; MAX_TRACKS],
            gate_killed: [true; MAX_TRACKS],
            master: Ramp::new(1.0),
            capture: None,
            take: None,
            take_position: 0.0,
            take_step: 1.0,
            sample_rate,
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::NoteOn { pitch, velocity } => self.synth.note_on(pitch, velocity),
            Command::NoteOff { pitch } => self.synth.note_off(pitch),
            Command::SetTempo { bpm } => {
                self.clock.set_tempo(bpm);
                self.sequencer.set_tempo(bpm);
            }
            Command::SetPlaying(playing) => {
                if !playing {
                    self.stop_notes();
                    self.rhythm.reset();
                } else {
                    self.rhythm.reset();
                    // Playing Mononym stops any take audition.
                    self.take = None;
                }
                self.clock.set_playing(playing);
                self.sequencer.set_playing(playing);
            }
            Command::SetTrack(update) => {
                self.sequencer.set_track(update.track as usize, update.notes)
            }
            Command::SetTrackVoice { track, waveform } => {
                if let Some(slot) = self.waveforms.get_mut(track as usize) {
                    *slot = waveform;
                }
            }
            Command::SetRhythm(update) => {
                self.rhythm.apply(update);
                if !self.clock.is_playing() {
                    self.rhythm.reset();
                }
                self.update_bus_targets();
            }
            Command::ResetClock => {
                self.clock.reset();
                self.rhythm.reset();
                for position in &self.positions {
                    position.store(NO_STEP, Ordering::Relaxed);
                }
            }
            Command::SetTuning(tuning) => {
                self.tuning = tuning;
                self.stop_notes();
            }
            Command::LoadBank(bank) => self.sampler.set_bank(bank),
            Command::Audition {
                sample,
                rate,
                velocity,
            } => self.sampler.trigger_named(sample.as_deref(), rate, velocity),
            Command::StartCapture(capture) => {
                if let Some(previous) = &mut self.capture {
                    previous.request_stop();
                }
                self.capture = Some(capture);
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
            Command::PlayTake(sample) => {
                self.stop_notes();
                self.sequencer.set_playing(false);
                self.take_step =
                    sample.sample_rate as f64 / self.sample_rate.max(1.0);
                self.take_position = 0.0;
                self.take = Some(sample);
            }
            Command::StopTake => self.take = None,
            Command::StopAll => self.stop_notes(),
        }
    }

    fn update_bus_targets(&mut self) {
        let (gates, levels) = self.rhythm.gains();
        for index in 0..MAX_RHYTHM.min(MAX_TRACKS) {
            self.bus_gate[index]
                .set_target(gates[index], MUTE_RAMP_SECS * self.sample_rate as f32);
            self.bus_level[index]
                .set_target(levels[index], LEVEL_RAMP_SECS * self.sample_rate as f32);
            self.gate_killed[index] = gates[index] == 0.0;
        }
    }

    fn stop_notes(&mut self) {
        self.synth.all_notes_off();
        self.last_pitch = [None; MAX_TRACKS];
        for position in &self.positions {
            position.store(NO_STEP, Ordering::Relaxed);
        }
    }

    fn advance_sequencer(&mut self, tick: Option<u64>) {
        let tuning = &self.tuning;
        let root = self.root;
        let synth = &mut self.synth;
        let last_pitch = &mut self.last_pitch;
        let waveforms = &self.waveforms;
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
                    if let Some(previous) = last_pitch[track].replace(pitch)
                        && previous != pitch
                    {
                        synth.note_off_from(track as u8, previous);
                    }
                    synth.note_on_with(
                        track as u8,
                        pitch,
                        velocity as f32 / 127.0,
                        waveforms[track],
                    );
                }
                StepActivity::Release { track, degree } => {
                    let pitch = tuning.pitch(root + degree as i32);
                    synth.note_off_from(track as u8, pitch);
                    if last_pitch[track] == Some(pitch) {
                        last_pitch[track] = None;
                    }
                }
            });
    }

    fn render_take(&mut self) -> f32 {
        let Some(take) = &self.take else {
            return 0.0;
        };
        let index = self.take_position as usize;
        if index >= take.samples.len() {
            self.take = None;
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
        let sample_rate = self.sample_rate;
        for frame in output.chunks_mut(self.channels) {
            let tick = self.clock.next_tick();
            if let Some(tick) = tick {
                self.tick.store(tick, Ordering::Relaxed);
                let sampler = &mut self.sampler;
                self.rhythm.on_tick(tick, &mut |_, track| {
                    sampler.trigger_named(
                        track.sample.as_deref(),
                        track.playback_rate(),
                        1.0,
                    );
                });
            }
            self.advance_sequencer(tick);

            for index in 0..MAX_TRACKS {
                let gate = self.bus_gate[index].next();
                let level = self.bus_level[index].next();
                self.bus_gains[index] = gate * level;
                if !self.gate_killed[index]
                    && self.bus_gate[index].target == 0.0
                    && self.bus_gate[index].finished()
                {
                    self.sampler.kill_bus(index as u8);
                    self.gate_killed[index] = true;
                }
            }

            let synth = self.synth.render_sample();
            let samples = self.sampler.render_with(&self.bus_gains);
            let take = self.render_take();
            let master = (synth + samples + take) * self.master.next();

            self.meter.push_frame(master, master);
            let close = match &mut self.capture {
                Some(capture) => capture.push_frame(master, master, sample_rate),
                None => false,
            };
            if close {
                // Dropping the producer lets the writer drain and close the file.
                self.capture = None;
            }

            let value = T::from_sample(master.clamp(-1.0, 1.0));
            for slot in frame {
                *slot = value;
            }
        }
    }
}
