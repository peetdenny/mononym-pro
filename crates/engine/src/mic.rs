//! Recording from a microphone, to make samples.
//!
//! The microphone has its own stream, open only while it's needed. Its
//! callback copies sound into a lock-free queue big enough for the longest
//! recording, so a busy window never loses any.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rtrb::{Consumer, Producer, RingBuffer};

/// The longest recording kept.
pub const MAX_RECORDING_SECS: usize = 60;
/// Room for the longest count-in as well: six beats at the slowest tempo.
const QUEUE_SECS: usize = MAX_RECORDING_SECS + 20;

#[derive(Debug, thiserror::Error)]
pub enum MicError {
    #[error("no microphone")]
    NoDevice,
    #[error("the microphone isn’t allowed")]
    NotAllowed,
    #[error("{0}")]
    Backend(String),
}

impl From<cpal::Error> for MicError {
    fn from(err: cpal::Error) -> Self {
        match err.kind() {
            cpal::ErrorKind::PermissionDenied => Self::NotAllowed,
            cpal::ErrorKind::DeviceNotAvailable => Self::NoDevice,
            _ => Self::Backend(err.to_string()),
        }
    }
}

#[derive(Default)]
struct Shared {
    recording: AtomicBool,
    /// When the first recorded frame was captured, in nanoseconds on the
    /// audio system's clock. Zero until there is one.
    first_at: AtomicU64,
    peak: AtomicU32,
    lost: AtomicBool,
}

/// The callback's end. Never allocates or blocks.
struct Input {
    queue: Producer<f32>,
    shared: Arc<Shared>,
    channels: usize,
}

impl Input {
    fn process<T>(&mut self, data: &[T], captured_at: u64)
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let recording = self.shared.recording.load(Ordering::Acquire);
        if recording && self.shared.first_at.load(Ordering::Relaxed) == 0 {
            self.shared
                .first_at
                .store(captured_at.max(1), Ordering::Release);
        }
        let mut peak = 0.0f32;
        for frame in data.chunks_exact(self.channels) {
            let sum: f32 = frame.iter().map(|value| f32::from_sample_(*value)).sum();
            let value = sum / self.channels as f32;
            peak = peak.max(value.abs());
            if recording {
                // A full queue is past the longest recording.
                let _ = self.queue.push(value);
            }
        }
        // Bits of a positive float sort as the float does.
        self.shared
            .peak
            .fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
}

/// An open microphone.
pub struct Mic {
    _stream: cpal::Stream,
    recorder: MicRecorder,
    name: String,
}

/// The UI's end of the queue.
struct MicRecorder {
    queue: Consumer<f32>,
    shared: Arc<Shared>,
    sample_rate: u32,
    samples: Vec<f32>,
}

impl MicRecorder {
    fn start(&mut self) {
        self.shared.recording.store(false, Ordering::Release);
        while self.queue.pop().is_ok() {}
        self.samples.clear();
        self.shared.first_at.store(0, Ordering::Release);
        self.shared.recording.store(true, Ordering::Release);
    }

    fn poll(&mut self) {
        while let Ok(sample) = self.queue.pop() {
            self.samples.push(sample);
        }
    }

    fn stop(&mut self) -> MicRecording {
        self.shared.recording.store(false, Ordering::Release);
        self.poll();
        MicRecording {
            samples: std::mem::take(&mut self.samples),
            sample_rate: self.sample_rate,
            first_at: self.shared.first_at.load(Ordering::Acquire),
        }
    }
}

/// Everything heard from pressing Record to pressing Stop.
#[derive(Clone, Debug, PartialEq)]
pub struct MicRecording {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// When the first sample was captured, on the audio system's clock.
    pub first_at: u64,
}

impl MicRecording {
    /// The sample captured at a moment on the audio system's clock.
    pub fn frame_at(&self, nanos: u64) -> usize {
        frame_at(self.first_at, self.sample_rate, nanos)
    }
}

fn frame_at(first_at: u64, sample_rate: u32, nanos: u64) -> usize {
    let after = u128::from(nanos.saturating_sub(first_at));
    let frame = after * u128::from(sample_rate) / 1_000_000_000;
    usize::try_from(frame).unwrap_or(usize::MAX)
}

/// The names of the microphones and other inputs plugged in.
pub fn microphones() -> Vec<String> {
    let Ok(devices) = cpal::default_host().input_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for device in devices {
        if let Ok(description) = device.description() {
            let name = description.name().to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The name of the system's sound output, or nothing if there isn't one.
pub fn output_name() -> String {
    cpal::default_host()
        .default_output_device()
        .and_then(|device| device.description().ok())
        .map(|description| description.name().to_string())
        .unwrap_or_default()
}

impl Mic {
    /// Opens a microphone by name, or the system's own choice.
    pub fn open(name: Option<&str>) -> Result<Self, MicError> {
        let host = cpal::default_host();
        let device = match name {
            None => host.default_input_device(),
            Some(name) => host.input_devices()?.find(|device| {
                device
                    .description()
                    .is_ok_and(|description| description.name() == name)
            }),
        }
        .ok_or(MicError::NoDevice)?;
        let name = device
            .description()
            .map(|description| description.name().to_string())
            .unwrap_or_else(|_| "Microphone".to_string());
        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let sample_rate = config.sample_rate;
        let (producer, queue) = RingBuffer::new(sample_rate as usize * QUEUE_SECS);
        let shared = Arc::new(Shared::default());
        let input = Input {
            queue: producer,
            shared: Arc::clone(&shared),
            channels: usize::from(config.channels).max(1),
        };
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, config, input)?,
            SampleFormat::F64 => build::<f64>(&device, config, input)?,
            SampleFormat::I16 => build::<i16>(&device, config, input)?,
            SampleFormat::I32 => build::<i32>(&device, config, input)?,
            SampleFormat::U16 => build::<u16>(&device, config, input)?,
            other => return Err(MicError::Backend(format!("it sends {other} sound"))),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            recorder: MicRecorder {
                queue,
                shared,
                sample_rate,
                samples: Vec::new(),
            },
            name,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The loudest sound since the last call, from 0 to 1 and over.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.recorder.shared.peak.swap(0, Ordering::Relaxed))
    }

    /// True once the microphone has stopped working, such as by being
    /// unplugged.
    pub fn lost(&self) -> bool {
        self.recorder.shared.lost.load(Ordering::Relaxed)
    }

    /// Starts keeping what the microphone hears.
    pub fn start(&mut self) {
        self.recorder.start();
    }

    /// Collects what has arrived. Call once a frame while recording.
    pub fn poll(&mut self) {
        self.recorder.poll();
    }

    /// Everything kept so far.
    pub fn samples(&self) -> &[f32] {
        &self.recorder.samples
    }

    /// The kept sample captured at a moment on the audio system's clock.
    pub fn frame_at(&self, nanos: u64) -> usize {
        let first_at = self.recorder.shared.first_at.load(Ordering::Acquire);
        frame_at(first_at, self.recorder.sample_rate, nanos)
    }

    pub fn sample_rate(&self) -> u32 {
        self.recorder.sample_rate
    }

    pub fn stop(&mut self) -> MicRecording {
        self.recorder.stop()
    }
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut input: Input,
) -> Result<cpal::Stream, MicError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let shared = Arc::clone(&input.shared);
    Ok(device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let captured_at = u64::try_from(info.timestamp().capture.as_nanos()).unwrap_or(0);
            input.process(data, captured_at);
        },
        move |err: cpal::Error| {
            // It may have moved to another microphone or crackled.
            if !matches!(
                err.kind(),
                cpal::ErrorKind::RealtimeDenied
                    | cpal::ErrorKind::Xrun
                    | cpal::ErrorKind::DeviceChanged
            ) {
                shared.lost.store(true, Ordering::Relaxed);
            }
            eprintln!("mononym microphone error: {err}");
        },
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(channels: usize, capacity: usize) -> (Input, MicRecorder) {
        let (producer, queue) = RingBuffer::new(capacity);
        let shared = Arc::new(Shared::default());
        (
            Input {
                queue: producer,
                shared: Arc::clone(&shared),
                channels,
            },
            MicRecorder {
                queue,
                shared,
                sample_rate: 48_000,
                samples: Vec::new(),
            },
        )
    }

    #[test]
    fn keeps_only_what_is_heard_while_recording_in_mono() {
        let (mut input, mut recorder) = pair(2, 100);
        input.process(&[1.0f32, 1.0], 500);
        recorder.start();
        input.process(&[0.5f32, 0.0, -0.5, -0.5], 1_000);
        input.process(&[0.25f32, 0.25], 2_000);
        let recording = recorder.stop();
        input.process(&[1.0f32, 1.0], 3_000);
        assert_eq!(recording.samples, [0.25, -0.5, 0.25]);
        assert_eq!(recording.first_at, 1_000);
        // The next recording starts afresh.
        recorder.start();
        input.process(&[0.125f32, 0.125], 9_000);
        let recording = recorder.stop();
        assert_eq!(recording.samples, [0.125]);
        assert_eq!(recording.first_at, 9_000);
    }

    #[test]
    fn a_full_queue_keeps_the_start() {
        let (mut input, mut recorder) = pair(1, 4);
        recorder.start();
        input.process(&[0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6], 1);
        assert_eq!(recorder.stop().samples, [0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn finds_the_sample_heard_at_a_moment() {
        let recording = MicRecording {
            samples: vec![0.0; 48_000],
            sample_rate: 48_000,
            first_at: 5_000_000_000,
        };
        assert_eq!(recording.frame_at(5_500_000_000), 24_000);
        assert_eq!(recording.frame_at(4_000_000_000), 0);
    }
}
