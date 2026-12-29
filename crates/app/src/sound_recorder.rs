//! Recording a sound from the microphone, trimming it and saving it as a
//! sample. The working-out at the top is pure and tested; the window is
//! below it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use mononym_engine::{
    CountInState, MAX_RECORDING_SECS, Mic, MicError, MicRecording, click_delay, microphones,
    output_name,
};

use super::*;
use crate::mic_permission::{self, Permission};
use crate::sound_delay::SoundDelays;

/// The folder sounds are saved in, inside the person's Music folder.
pub const FOLDER: &str = "Mononym samples";
const DEFAULT_NAME: &str = "My sound";
const DEFAULT_LOOP_NAME: &str = "My loop";
/// How many bars a recording in time can last.
const BARS: [u8; 3] = [1, 2, 4];
/// How many bars of clicks a timing check listens to.
const CHECK_BARS: u8 = 2;
/// How often to look for a change of sound output, such as headphones.
const OUTPUT_CHECK: Duration = Duration::from_secs(1);
/// Kept from before the count-in ends, for a sound made a little early. It's
/// shorter than the gap after the last click at any tempo.
const EARLY_SECS: f32 = 0.150;
/// If the audio system's clocks say the count-in ended further than this
/// from when it was seen to, they aren't believed.
const CLOCK_DOUBT_SECS: f32 = 0.6;
/// The fade at each cut end, so it doesn't click.
const FADE_SECS: f32 = 0.005;
/// The fade at the start of a recording in time. It's shorter, because a hit
/// on the first beat starts right there.
const LOOP_FADE_SECS: f32 = 0.001;
/// Left after the last loud moment, so a sound dies away naturally.
const TAIL_SECS: f32 = 0.050;
/// The shortest piece the trim handles allow.
const SHORTEST_SECS: f32 = 0.020;
/// Quieter than this at its loudest (-34 dB), a recording is mostly noise.
const QUIET_PEAK: f32 = 0.02;
const LOUD_PEAK: f32 = 0.99;
const WINDOW_WIDTH: f32 = 380.0;

fn frames(secs: f32, rate: u32) -> usize {
    (secs * rate as f32) as usize
}

/// Where the count-in ended in a recording. `measured` is by the audio
/// system's clock, and `seen` is how much had been recorded when the window
/// noticed.
fn count_in_end(measured: usize, seen: usize, rate: u32) -> usize {
    if measured.abs_diff(seen) > frames(CLOCK_DOUBT_SECS, rate) {
        seen
    } else {
        measured
    }
}

/// Moves a recording's start by the delay found by a timing check.
fn delayed(start: usize, delay: f32, rate: u32) -> usize {
    let moved = (f64::from(delay) * f64::from(rate)).round() as isize;
    start.saturating_add_signed(moved)
}

/// What a timing check found, in plain words.
fn delay_label(delay: Option<f32>) -> String {
    let Some(delay) = delay else {
        return "Not checked with this microphone and output".to_string();
    };
    match (delay * 1000.0).round() as i32 {
        0 => "Checked: already on the beat".to_string(),
        ms if ms > 0 => format!("Checked: corrects for {ms} ms late"),
        ms => format!("Checked: corrects for {} ms early", -ms),
    }
}

/// Where a sound starts: when the count-in ended, less a little.
fn start_frame(recording: &MicRecording, heard_at: u64, seen: usize) -> usize {
    let rate = recording.sample_rate;
    count_in_end(recording.frame_at(heard_at), seen, rate)
        .saturating_sub(frames(EARLY_SECS, rate))
        .min(recording.samples.len())
}

/// The part of a recording between the silence at each end. All of it, if
/// nothing stands out.
fn auto_trim(samples: &[f32], rate: u32) -> (usize, usize) {
    let window = frames(0.005, rate).max(1);
    let loudness: Vec<f32> = samples
        .chunks(window)
        .map(|chunk| (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32).sqrt())
        .collect();
    let loudest = loudness.iter().copied().fold(0.0, f32::max);
    if loudest <= 0.0 {
        return (0, samples.len());
    }
    // The room's own noise: a quiet moment, though not the very quietest.
    let mut sorted = loudness.clone();
    sorted.sort_by(f32::total_cmp);
    let noise = sorted[sorted.len() / 10];
    let start_level = (noise * 4.0).max(loudest * 0.03).min(loudest * 0.25);
    let end_level = (noise * 2.0).max(loudest * 0.01).min(loudest * 0.25);
    let first = loudness.iter().position(|level| *level >= start_level);
    let last = loudness.iter().rposition(|level| *level >= end_level);
    let (Some(first), Some(last)) = (first, last) else {
        return (0, samples.len());
    };
    // The fade in fits before the sound, so it doesn't soften its start.
    let start = (first * window).saturating_sub(frames(FADE_SECS, rate));
    let end = ((last + 1) * window + frames(TAIL_SECS, rate)).min(samples.len());
    (start, end.max(start))
}

/// The chosen part, faded at both ends.
fn cut(samples: &[f32], start: usize, end: usize, rate: u32, fade_in: f32) -> Vec<f32> {
    let end = end.min(samples.len());
    let mut part = samples[start.min(end)..end].to_vec();
    let half = part.len() / 2;
    let fade_in = frames(fade_in, rate).min(half);
    for (index, sample) in part.iter_mut().take(fade_in).enumerate() {
        *sample *= index as f32 / fade_in as f32;
    }
    let fade_out = frames(FADE_SECS, rate).min(half);
    for (index, sample) in part.iter_mut().rev().take(fade_out).enumerate() {
        *sample *= index as f32 / fade_out as f32;
    }
    part
}

/// The length and tempo of a recording in time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Timing {
    bars: u8,
    bpm: f64,
}

impl Timing {
    /// Its exact length in samples.
    fn frames(self, rate: u32) -> usize {
        (f64::from(self.bars) * 240.0 / self.bpm.max(1.0) * f64::from(rate)).round() as usize
    }

    /// The tempo to a tenth, without a needless ".0".
    fn tempo(self) -> String {
        format!("{} BPM", (self.bpm * 10.0).round() / 10.0)
    }

    /// The file's name, with its tempo, since it only fits that one.
    fn name(self, name: &str) -> String {
        let name = name.trim();
        let name = if name.is_empty() {
            DEFAULT_LOOP_NAME
        } else {
            name
        };
        format!("{name} {}", self.tempo())
    }
}

fn bars_label(bars: u8) -> String {
    match bars {
        1 => "1 bar".to_string(),
        bars => format!("{bars} bars"),
    }
}

/// A roll clip that plays a loop once each time round.
fn loop_clip(bars: u8) -> RollClipState {
    let steps = usize::from(bars) * 16;
    RollClipState {
        steps: steps as u32,
        notes: vec![NoteEvent::new(0, steps, 0, 100)],
    }
}

/// A file name nothing in the folder has: "clap", then "clap 2".
fn free_path(folder: &Path, name: &str) -> PathBuf {
    let stem = sanitize_file_name(name);
    let stem = if stem.is_empty() { DEFAULT_NAME } else { &stem };
    let first = folder.join(format!("{stem}.wav"));
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| folder.join(format!("{stem} {n}.wav")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// Writes a mono sample, whole or not at all.
fn write_sample(path: &Path, samples: &[f32], rate: u32) -> Result<(), String> {
    let write = |temporary: &Path| -> Result<(), String> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer =
            hound::WavWriter::create(temporary, spec).map_err(|err| err.to_string())?;
        for sample in samples {
            writer
                .write_sample(*sample)
                .map_err(|err| err.to_string())?;
        }
        writer.finalize().map_err(|err| err.to_string())?;
        // Windows only flushes a file opened for writing.
        std::fs::OpenOptions::new()
            .write(true)
            .open(temporary)
            .and_then(|file| file.sync_all())
            .and_then(|()| std::fs::rename(temporary, path))
            .map_err(|err| err.to_string())
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|err| err.to_string())?;
    }
    let temporary = mononym_engine::part_path(path);
    write(&temporary).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// The lowest and highest sample in each of `columns` slices, for drawing.
fn outline(samples: &[f32], columns: usize) -> Vec<(f32, f32)> {
    let columns = columns.max(1);
    (0..columns)
        .map(|column| {
            let from = column * samples.len() / columns;
            let to = ((column + 1) * samples.len() / columns).max(from + 1);
            samples
                .get(from..to.min(samples.len()))
                .unwrap_or_default()
                .iter()
                .fold((0.0f32, 0.0f32), |(low, high), s| {
                    (low.min(*s), high.max(*s))
                })
        })
        .collect()
}

/// What to say about a recording that may not be what was wanted.
fn remark(samples: &[f32]) -> Option<&'static str> {
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    if peak == 0.0 {
        Some("The microphone sent only silence. Check it’s the right one, and that it isn’t muted.")
    } else if peak < QUIET_PEAK {
        Some("That was very quiet, so it will sound hissy. Try again closer to the microphone.")
    } else if peak >= LOUD_PEAK {
        Some("That was too loud for the microphone. Try again a bit further away.")
    } else {
        None
    }
}

fn samples_folder(config_dir: &Path) -> PathBuf {
    directories::UserDirs::new()
        .map(|dirs| {
            dirs.audio_dir()
                .unwrap_or_else(|| dirs.home_dir())
                .join(FOLDER)
        })
        .unwrap_or_else(|| config_dir.join(FOLDER))
}

/// A finished recording, waiting to be trimmed and saved.
struct Review {
    samples: Vec<f32>,
    rate: u32,
    start: usize,
    end: usize,
    outline: Vec<(f32, f32)>,
    name: String,
    remark: Option<&'static str>,
    /// A recording in time keeps its exact length, so it isn't trimmed.
    timing: Option<Timing>,
    /// Which end is being dragged: true for the start.
    dragging: Option<bool>,
}

impl Review {
    fn new(samples: Vec<f32>, rate: u32, timing: Option<Timing>) -> Self {
        let (start, end) = match timing {
            Some(_) => (0, samples.len()),
            None => auto_trim(&samples, rate),
        };
        Self {
            outline: outline(&samples, WINDOW_WIDTH as usize),
            remark: remark(&samples),
            samples,
            rate,
            start,
            end,
            name: String::new(),
            timing,
            dragging: None,
        }
    }

    /// Moves one end, keeping them in order and a little apart.
    fn drag(&mut self, start: bool, frame: usize) {
        let gap = frames(SHORTEST_SECS, self.rate).min(self.samples.len());
        if start {
            self.start = frame.min(self.end.saturating_sub(gap));
        } else {
            self.end = frame
                .max(self.start + gap)
                .min(self.samples.len())
                .max(self.start);
        }
    }

    fn cut(&self) -> Vec<f32> {
        let fade_in = match self.timing {
            Some(_) => LOOP_FADE_SECS,
            None => FADE_SECS,
        };
        cut(&self.samples, self.start, self.end, self.rate, fade_in)
    }

    fn seconds(&self) -> f32 {
        (self.end - self.start) as f32 / self.rate.max(1) as f32
    }
}

enum Stage {
    Ready,
    /// The microphone is already listening, so the start can be found
    /// exactly afterwards.
    CountingIn {
        id: u32,
        timing: Option<Timing>,
    },
    Recording {
        /// When the count-in ended, and how much had been recorded when
        /// that was seen. `None` without a count-in.
        counted: Option<(u64, usize)>,
        /// For a recording in time, with its count's id.
        timing: Option<(u32, Timing)>,
    },
    Review(Review),
}

pub struct SoundRecorder {
    open: bool,
    mic: Option<Mic>,
    /// The microphone picked by name, or the system's choice.
    chosen: Option<String>,
    names: Vec<String>,
    /// Waiting for an answer to the system's question.
    asked: Option<Receiver<bool>>,
    refused: bool,
    problem: Option<String>,
    note: Option<String>,
    count_in: bool,
    /// Record a loop of `bars` rather than one sound.
    in_time: bool,
    bars: u8,
    keep_clicking: bool,
    delays: SoundDelays,
    /// The sound output's name, and when it was last looked up.
    output: String,
    output_at: Instant,
    /// How late this recording in time is expected to be, in seconds.
    delay: f32,
    /// The recording in time is a timing check, not something to keep.
    checking: bool,
    /// A finished check's answer: the delay, or `None` if the clicks
    /// couldn't be made out.
    checked: Option<Option<f32>>,
    stage: Stage,
    level: f32,
    level_at: Instant,
    listening_until: Option<Instant>,
}

impl Default for SoundRecorder {
    fn default() -> Self {
        Self {
            open: false,
            mic: None,
            chosen: None,
            names: Vec::new(),
            asked: None,
            refused: false,
            problem: None,
            note: None,
            count_in: true,
            in_time: false,
            bars: 2,
            keep_clicking: false,
            delays: SoundDelays::default(),
            output: String::new(),
            output_at: Instant::now(),
            delay: 0.0,
            checking: false,
            checked: None,
            stage: Stage::Ready,
            level: 0.0,
            level_at: Instant::now(),
            listening_until: None,
        }
    }
}

impl SoundRecorder {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether a recording in time is going on, which a new tempo would
    /// spoil.
    pub fn needs_the_tempo(&self) -> bool {
        match &self.stage {
            Stage::CountingIn { timing, .. } => timing.is_some(),
            Stage::Recording { timing, .. } => timing.is_some(),
            Stage::Ready | Stage::Review(_) => false,
        }
    }

    pub fn load_delays(&mut self, config_dir: &Path) {
        self.delays = SoundDelays::load(config_dir);
    }

    fn look_up_output(&mut self) {
        self.output = output_name();
        self.output_at = Instant::now();
    }

    /// The delay found for this microphone and output, if it's been checked.
    fn known_delay(&self) -> Option<f32> {
        self.delays.get(self.mic.as_ref()?.name(), &self.output)
    }

    fn try_again(&mut self) {
        self.look_up_output();
        self.mic = None;
        self.problem = None;
        self.refused = false;
        self.asked = None;
        self.names = microphones();
    }

    fn not_allowed(&mut self) {
        self.refused = true;
        self.problem = Some(if cfg!(target_os = "macos") {
            "Mononym isn’t allowed to use the microphone. Turn it on in System Settings, under Privacy & Security, Microphone, then press Try again. If you started Mononym from a terminal, turn on the terminal.".to_string()
        } else {
            "Mononym isn’t allowed to use the microphone. Allow it in your system’s privacy settings, then press Try again.".to_string()
        });
    }

    /// Opens the microphone once it's allowed.
    fn connect(&mut self, ctx: &egui::Context) {
        if self.mic.is_some() || self.problem.is_some() {
            return;
        }
        if let Some(answer) = &self.asked {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(true) => self.asked = None,
                Ok(false) | Err(TryRecvError::Disconnected) => {
                    self.asked = None;
                    self.not_allowed();
                    return;
                }
            }
        } else {
            match mic_permission::permission() {
                Permission::Allowed => {}
                Permission::Refused => {
                    self.not_allowed();
                    return;
                }
                Permission::NotAsked => {
                    let (sender, answer) = channel();
                    let ctx = ctx.clone();
                    mic_permission::ask(move |allowed| {
                        let _ = sender.send(allowed);
                        ctx.request_repaint();
                    });
                    self.asked = Some(answer);
                    return;
                }
            }
        }
        match Mic::open(self.chosen.as_deref()) {
            Ok(mic) => self.mic = Some(mic),
            Err(MicError::NotAllowed) => self.not_allowed(),
            Err(MicError::NoDevice) => {
                self.problem = Some(
                    "Mononym can’t find a microphone. Plug one in, then press Try again."
                        .to_string(),
                );
            }
            Err(MicError::Backend(err)) => {
                self.problem = Some(format!(
                    "Mononym couldn’t use the microphone: {err}. Pick another one, or press Try again."
                ));
            }
        }
    }

    /// Ends the recording and shows it for trimming.
    fn finish(&mut self) {
        let Stage::Recording { counted, timing } = &self.stage else {
            return;
        };
        let (counted, timing) = (*counted, timing.map(|(_, timing)| timing));
        self.stage = Stage::Ready;
        let Some(mic) = &mut self.mic else {
            return;
        };
        let recording = mic.stop();
        let rate = recording.sample_rate;
        if std::mem::take(&mut self.checking) {
            self.checked = Some(match (counted, timing) {
                (Some((heard_at, seen)), Some(timing)) => click_delay(
                    &recording.samples,
                    count_in_end(recording.frame_at(heard_at), seen, rate),
                    usize::from(timing.bars) * 4,
                    timing.bpm,
                    rate,
                ),
                _ => None,
            });
            return;
        }
        let longest = MAX_RECORDING_SECS * rate as usize;
        let (start, longest) = match (counted, timing) {
            (Some((heard_at, seen)), Some(timing)) => (
                delayed(
                    count_in_end(recording.frame_at(heard_at), seen, rate),
                    self.delay,
                    rate,
                ),
                timing.frames(rate),
            ),
            (Some((heard_at, seen)), None) => (start_frame(&recording, heard_at, seen), longest),
            (None, _) => (0, longest),
        };
        let mut samples = recording.samples;
        samples.drain(..start.min(samples.len()));
        samples.truncate(longest);
        if timing.is_some() && samples.len() < longest {
            self.note = Some(
                "The recording ended early, so it isn’t the right length. Press Record to try again."
                    .to_string(),
            );
            return;
        }
        if samples.is_empty() {
            self.note = Some("Nothing was recorded. Press Record to try again.".to_string());
            return;
        }
        self.stage = Stage::Review(Review::new(samples, rate, timing));
    }
}

impl MononymApp {
    pub(super) fn open_sound_recorder(&mut self) {
        if !self.sounds.open {
            self.sounds.open = true;
            self.sounds.note = None;
            self.sounds.try_again();
        }
    }

    fn close_sound_recorder(&mut self) {
        self.stop_listening_to_recording();
        if matches!(self.sounds.stage, Stage::CountingIn { .. }) || self.sounds.needs_the_tempo() {
            self.cancel_sound();
        }
        // What was being recorded is there to save when it's opened again.
        self.sounds.finish();
        self.sounds.mic = None;
        self.sounds.asked = None;
        self.sounds.open = false;
    }

    /// Records, either to keep or to check the timing.
    fn start_sound(&mut self, check: bool) {
        self.sounds.look_up_output();
        self.sounds.checking = false;
        self.sounds.delay = self.sounds.known_delay().unwrap_or(0.0);
        self.stop_listening_to_recording();
        self.stop_audition();
        self.sounds.note = None;
        let mut stage = Stage::Recording {
            counted: None,
            timing: None,
        };
        let timing = (self.sounds.in_time || check).then_some(Timing {
            bars: if check { CHECK_BARS } else { self.sounds.bars },
            bpm: self.bpm,
        });
        if timing.is_some() && self.engine.is_none() {
            self.sounds.note = Some(
                "Recording in time needs a sound output to count with. Connect one, then restart Mononym."
                    .to_string(),
            );
            return;
        }
        if (self.sounds.count_in || timing.is_some())
            && let Some(engine) = &mut self.engine
        {
            let bars = timing.map_or(0, |timing| timing.bars);
            match engine.count_in(bars, self.sounds.keep_clicking || check) {
                Ok(id) => stage = Stage::CountingIn { id, timing },
                Err(err) => {
                    self.sounds.note = Some(engine_error_message(&err));
                    return;
                }
            }
        }
        if let Some(mic) = &mut self.sounds.mic {
            mic.start();
            self.sounds.stage = stage;
            self.sounds.checking = check;
        }
    }

    fn cancel_sound(&mut self) {
        if let Some(engine) = &mut self.engine {
            let _ = engine.cancel_count_in();
        }
        if let Some(mic) = &mut self.sounds.mic {
            mic.stop();
        }
        self.sounds.checking = false;
        self.sounds.stage = Stage::Ready;
    }

    /// Remembers what a timing check found, and says so.
    fn finish_check(&mut self, delay: Option<f32>) {
        let Some(delay) = delay else {
            self.sounds.note = Some(
                "Mononym couldn’t hear its own clicks. Turn the speakers up, or hold a headphone against the microphone, keep quiet, and check again."
                    .to_string(),
            );
            return;
        };
        let Some(mic) = &self.sounds.mic else {
            return;
        };
        self.sounds
            .delays
            .set(mic.name(), &self.sounds.output, delay);
        self.sounds.note = Some(match self.sounds.delays.save(&self.config_dir) {
            Ok(()) => "Timing checked. Your next recordings in time will be corrected.".to_string(),
            Err(err) => format!(
                "Timing checked, but it couldn’t be saved: {err}. It works until you quit, so check there’s space on your disk and check again."
            ),
        });
    }

    /// Follows the microphone and the count-in. Called once a frame.
    fn poll_sound_recorder(&mut self, ctx: &egui::Context) {
        self.sounds.connect(ctx);
        let Some(mic) = &mut self.sounds.mic else {
            return;
        };
        let peak = mic.take_peak();
        update_hold(&mut self.sounds.level, &mut self.sounds.level_at, peak);
        let lost = mic.lost();
        let delay = if self.sounds.checking {
            0.0
        } else {
            self.sounds.delay
        };
        match &self.sounds.stage {
            Stage::CountingIn { id, timing } => {
                mic.poll();
                let state = self
                    .engine
                    .as_ref()
                    .map(|engine| engine.count_in_state().get(*id));
                match state {
                    Some(CountInState::Done { heard_at, .. }) => {
                        self.sounds.stage = Stage::Recording {
                            counted: Some((heard_at, mic.samples().len())),
                            timing: timing.map(|timing| (*id, timing)),
                        };
                    }
                    Some(CountInState::Cancelled) | None => {
                        self.cancel_sound();
                        self.sounds.note = Some(
                            "The music was started, stopped or reset, so the count-in ended. Press Record to try again."
                                .to_string(),
                        );
                    }
                    Some(_) => {}
                }
            }
            Stage::Recording {
                counted: Some((heard_at, seen)),
                timing: Some((id, timing)),
            } => {
                mic.poll();
                let rate = mic.sample_rate();
                let start = count_in_end(mic.frame_at(*heard_at), *seen, rate);
                let start = delayed(start, delay, rate);
                let done = mic.samples().len() >= start + timing.frames(rate);
                let cancelled = self.engine.as_ref().is_none_or(|engine| {
                    engine.count_in_state().get(*id) == CountInState::Cancelled
                });
                if done {
                    self.sounds.finish();
                } else if cancelled {
                    self.cancel_sound();
                    self.sounds.note = Some(
                        "The music was started, stopped or reset, so the recording ended. Press Record to try again."
                            .to_string(),
                    );
                }
            }
            Stage::Recording { counted, .. } => {
                mic.poll();
                let start = counted.map_or(0, |(_, seen)| seen);
                let recorded = mic.samples().len().saturating_sub(start);
                if recorded >= MAX_RECORDING_SECS * mic.sample_rate() as usize {
                    self.sounds.note =
                        Some("That’s the longest a sound can be, so it stopped.".to_string());
                    self.sounds.finish();
                }
            }
            Stage::Ready => {
                if self.sounds.output_at.elapsed() >= OUTPUT_CHECK {
                    self.sounds.look_up_output();
                }
            }
            Stage::Review(_) => {}
        }
        if let Some(delay) = self.sounds.checked.take() {
            self.finish_check(delay);
        }
        if lost {
            if matches!(self.sounds.stage, Stage::CountingIn { .. }) || self.sounds.checking {
                self.cancel_sound();
            }
            self.sounds.finish();
            self.sounds.mic = None;
            self.sounds.problem = Some(
                "The microphone was disconnected. Plug it in again, or pick another one, then press Try again."
                    .to_string(),
            );
        }
    }

    fn listen_to_recording(&mut self) {
        let Stage::Review(review) = &self.sounds.stage else {
            return;
        };
        let mut samples = review.cut();
        // As loud as it will be on a track.
        mononym_engine::normalize(&mut samples);
        let data = Arc::new(SampleData {
            name: "Recording".to_string(),
            samples: Arc::new(samples),
            sample_rate: review.rate,
            source: None,
        });
        self.stop_listening();
        self.audition = None;
        let until = Instant::now() + Duration::from_secs_f32(data.seconds());
        if let Some(engine) = &mut self.engine {
            match engine.preview(data) {
                Ok(()) => self.sounds.listening_until = Some(until),
                Err(err) => self.sounds.note = Some(engine_error_message(&err)),
            }
        }
    }

    fn stop_listening_to_recording(&mut self) {
        if self.sounds.listening_until.take().is_some()
            && let Some(engine) = &mut self.engine
        {
            let _ = engine.stop_preview();
        }
    }

    /// Saves the trimmed recording, and gives it to a track if asked.
    fn save_sound(&mut self, target: Option<SampleTarget>) {
        let Stage::Review(review) = &self.sounds.stage else {
            return;
        };
        let folder = samples_folder(&self.config_dir);
        let timing = review.timing;
        let path = match timing {
            Some(timing) => free_path(&folder, &timing.name(&review.name)),
            None => free_path(&folder, &review.name),
        };
        if let Err(err) = write_sample(&path, &review.cut(), review.rate) {
            self.sounds.note = Some(format!(
                "Couldn’t save that in {}: {err}. Your recording is still here, so check there’s space on your disk and save again.",
                folder.display()
            ));
            return;
        }
        self.stop_listening_to_recording();
        self.sounds.stage = Stage::Ready;
        // A deleted file may have had this name before.
        self.decoded.remove(&path);
        if !self.add_library_folder(folder) {
            self.rescan_library();
        }
        self.browser_selected = Some(path.clone());
        let name = file_label(&path);
        self.sounds.note = Some(match target {
            Some(target) => {
                self.assign_sample(target, SamplePick::File(path));
                let track = self.target_name(target).0;
                match (target, timing) {
                    (SampleTarget::Roll(index), Some(timing))
                        if !self.put_loop_on_roll(index, timing.bars) =>
                    {
                        format!(
                            "Saved “{name}”. {track} uses it for the notes it already has. To hear the whole loop, pick an empty clip and draw one long note on C4."
                        )
                    }
                    _ => format!("Saved “{name}”. {track} plays it now."),
                }
            }
            None => format!("Saved “{name}” in {FOLDER}."),
        });
    }

    /// Sets a roll up to play a loop at its own speed: one note as long as
    /// the loop, launched with it. A clip with notes in it is left alone;
    /// returns whether the note was drawn.
    fn put_loop_on_roll(&mut self, index: usize, bars: u8) -> bool {
        let Some(roll) = self.rolls.get_mut(index) else {
            return false;
        };
        // A note on C4 plays the loop at the speed it was recorded.
        roll.root_note = project::DEFAULT_ROOT_NOTE;
        let slot = roll.selected;
        let drawn = roll.notes().is_empty();
        if drawn {
            roll.clips[slot] = Some(loop_clip(bars));
            self.push_roll_clip(index, slot);
        }
        self.push_voice(index);
        self.selected_roll = Some(index);
        if drawn {
            self.perform(PerformAction::LaunchClip {
                lane: Lane::Roll(index),
                slot,
            });
        }
        drawn
    }

    /// Where a loop goes: the selected roll, or else the first. A roll ends
    /// its note when it's stopped; a Rhythm track would play on to the end.
    fn loop_target(&self) -> Option<SampleTarget> {
        let selected = self.selected_roll.filter(|index| *index < self.rolls.len());
        selected
            .or((!self.rolls.is_empty()).then_some(0))
            .map(SampleTarget::Roll)
    }

    pub(super) fn sound_recorder_window(&mut self, ctx: &egui::Context) {
        if !self.sounds.open {
            return;
        }
        self.poll_sound_recorder(ctx);
        // The level bar follows the microphone.
        ctx.request_repaint();
        if self
            .sounds
            .listening_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.sounds.listening_until = None;
        }
        let mut open = true;
        let right = ctx.screen_rect().right() - BROWSER_WIDTH - 60.0;
        egui::Window::new("Record a sound")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(egui::pos2(right - WINDOW_WIDTH, 80.0))
            .show(ctx, |ui| {
                ui.set_width(WINDOW_WIDTH);
                self.microphone_row(ui);
                ui.add_space(6.0);
                match &self.sounds.stage {
                    Stage::Ready => self.ready_controls(ui),
                    Stage::CountingIn { .. } | Stage::Recording { .. } => {
                        self.recording_controls(ui);
                    }
                    Stage::Review(_) => self.review_controls(ui),
                }
                if let Some(note) = &self.sounds.note {
                    ui.add_space(4.0);
                    ui.label(RichText::new(note).color(SECONDARY).size(12.0));
                }
            });
        if !open {
            self.close_sound_recorder();
        }
    }

    fn microphone_row(&mut self, ui: &mut egui::Ui) {
        let busy = matches!(
            self.sounds.stage,
            Stage::CountingIn { .. } | Stage::Recording { .. }
        );
        let current = match (&self.sounds.mic, &self.sounds.chosen) {
            (Some(mic), _) => mic.name().to_string(),
            (None, Some(name)) => name.clone(),
            (None, None) => "None".to_string(),
        };
        let mut picked = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Microphone").color(SECONDARY));
            ui.add_enabled_ui(!busy, |ui| {
                let shown = one_line(ui, &current, 13.0, TEXT, 150.0);
                egui::ComboBox::from_id_salt("microphone")
                    .selected_text(shown)
                    .width(170.0)
                    .show_ui(ui, |ui| {
                        for name in &self.sounds.names {
                            if ui.selectable_label(*name == current, name).clicked() {
                                picked = Some(name.clone());
                            }
                        }
                    });
            });
            let (rect, _) = ui.allocate_exact_size(egui::vec2(90.0, 8.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 2.0, INPUT);
            if self.sounds.mic.is_some() {
                let level = ((dbfs(self.sounds.level) + 60.0) / 60.0).clamp(0.0, 1.0);
                let mut bar = rect;
                bar.set_width(rect.width() * level);
                let color = if self.sounds.level >= LOUD_PEAK {
                    RECORD
                } else {
                    TRACK_COLORS[1]
                };
                ui.painter().rect_filled(bar, 2.0, color);
            }
        });
        if picked.is_some() {
            self.sounds.chosen = picked;
            self.sounds.try_again();
        }
        if self.sounds.asked.is_some() {
            ui.label(
                RichText::new("Your computer is asking if Mononym may use the microphone.")
                    .color(SECONDARY)
                    .size(12.0),
            );
        }
        if let Some(problem) = &self.sounds.problem {
            ui.label(RichText::new(problem).color(ERROR).size(12.0));
            ui.horizontal(|ui| {
                if self.sounds.refused
                    && mic_permission::HAS_SETTINGS
                    && ui.button("Open settings").clicked()
                {
                    mic_permission::open_settings();
                }
                if ui.button("Try again").clicked() {
                    self.sounds.try_again();
                }
            });
        }
    }

    fn ready_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.sounds.in_time, false, "A sound")
                .on_hover_text("A clap, a word, anything. The quiet at each end is trimmed off.");
            ui.selectable_value(&mut self.sounds.in_time, true, "In time")
                .on_hover_text("A loop that lasts an exact number of bars at the project’s tempo.");
            if self.sounds.in_time {
                ui.add_space(12.0);
                for bars in BARS {
                    ui.selectable_value(&mut self.sounds.bars, bars, bars_label(bars));
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let record = egui::Button::new(RichText::new("Record").color(BG).strong())
                .fill(RECORD)
                .min_size(egui::vec2(90.0, 28.0));
            if ui.add_enabled(self.sounds.mic.is_some(), record).clicked() {
                self.start_sound(false);
            }
            if self.sounds.in_time {
                ui.checkbox(&mut self.sounds.keep_clicking, "Keep clicking (use headphones)")
                    .on_hover_text(
                        "Clicks all through the recording. Without headphones, the microphone records the clicks too.",
                    );
            } else {
                ui.checkbox(&mut self.sounds.count_in, "Count-in")
                    .on_hover_text("Four clicks at the project’s tempo, then recording starts");
            }
        });
        if self.sounds.in_time {
            ui.horizontal(|ui| {
                let ready = self.sounds.mic.is_some() && !self.playing;
                let check = ui
                    .add_enabled(ready, egui::Button::new("Check timing"))
                    .on_hover_text(
                        "Plays two bars of clicks through the speakers and listens to how late they arrive. Keep quiet while it does.",
                    )
                    .on_disabled_hover_text("Stop the music first");
                let known = delay_label(self.sounds.known_delay());
                ui.label(RichText::new(known).color(SECONDARY).size(12.0));
                if check.clicked() {
                    self.start_sound(true);
                }
            });
        }
        if self.playing {
            ui.label(
                RichText::new(
                    "The microphone will hear the music too, unless you wear headphones.",
                )
                .color(SECONDARY)
                .size(12.0),
            );
        }
    }

    fn recording_controls(&mut self, ui: &mut egui::Ui) {
        let count = |id: u32| {
            self.engine
                .as_ref()
                .map(|engine| engine.count_in_state().get(id))
        };
        // The beats left to count, and what's being recorded if it's in time.
        let (beats_left, timing, counting) = match &self.sounds.stage {
            Stage::CountingIn { id, .. } => match count(*id) {
                Some(CountInState::Counting { beats_left }) => (beats_left, None, true),
                _ => (0, None, true),
            },
            Stage::Recording {
                timing: Some((id, timing)),
                ..
            } => match count(*id) {
                Some(CountInState::Done { beats_left, .. }) => (beats_left, Some(*timing), false),
                _ => (0, Some(*timing), false),
            },
            _ => (0, None, false),
        };
        ui.horizontal(|ui| {
            let unfinished = counting || timing.is_some();
            let label = if unfinished { "Cancel" } else { "Stop" };
            let button = egui::Button::new(label).min_size(egui::vec2(90.0, 28.0));
            if ui.add(button).clicked() {
                if unfinished {
                    self.cancel_sound();
                } else {
                    self.sounds.finish();
                }
                return;
            }
            ui.add_space(8.0);
            if unfinished {
                // One light for each beat of the bar; the one sounding is lit.
                let lit = beat_light(beats_left, counting);
                let color = if counting { PLAYHEAD } else { RECORD };
                for light in 0..4u32 {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                    let lit = lit == Some(light);
                    ui.painter().circle_filled(
                        rect.center(),
                        if lit { 12.0 } else { 9.0 },
                        if lit { color } else { INPUT },
                    );
                }
            }
            if counting {
                let text = if self.sounds.checking {
                    "Keep quiet…"
                } else {
                    "Get ready…"
                };
                ui.label(RichText::new(text).color(SECONDARY));
            } else if self.sounds.checking {
                ui.label(RichText::new("Listening to the clicks").color(SECONDARY));
            } else if let Some(timing) = timing {
                let bar = u32::from(timing.bars) - beats_left.saturating_sub(1) / 4;
                ui.label(RichText::new(format!("Bar {bar} of {}", timing.bars)).color(RECORD));
            } else if let (Some(mic), Stage::Recording { counted, .. }) =
                (&self.sounds.mic, &self.sounds.stage)
            {
                let start = counted.map_or(0, |(_, seen)| seen);
                let recorded = mic.samples().len().saturating_sub(start);
                let secs = recorded / mic.sample_rate().max(1) as usize;
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 12.0, RECORD);
                ui.label(
                    RichText::new(format!("{}:{:02}", secs / 60, secs % 60))
                        .color(RECORD)
                        .monospace(),
                );
                ui.label(RichText::new("Make some noise!").color(SECONDARY));
            }
        });
    }

    fn review_controls(&mut self, ui: &mut egui::Ui) {
        let in_time =
            matches!(&self.sounds.stage, Stage::Review(review) if review.timing.is_some());
        let target = if in_time {
            self.loop_target()
        } else {
            self.browser_target()
        };
        let target = target.map(|target| (target, self.target_name(target)));
        let playing = self.sounds.listening_until.is_some();
        let Stage::Review(review) = &mut self.sounds.stage else {
            return;
        };
        let moved = waveform(ui, review);
        let mut listen = false;
        let mut save = None;
        let mut again = false;
        ui.horizontal(|ui| {
            listen = ui
                .button(if playing { "■ Stop" } else { "▶ Listen" })
                .clicked();
            ui.label(
                RichText::new(format!("{:.2} s", review.seconds()))
                    .monospace()
                    .color(SECONDARY),
            );
            let hint = match review.timing {
                Some(timing) => format!("{} at {}", bars_label(timing.bars), timing.tempo()),
                None => "Drag either end to trim".to_string(),
            };
            ui.label(RichText::new(hint).color(SECONDARY).size(12.0));
        });
        if let Some(remark) = review.remark {
            ui.label(RichText::new(remark).color(PLAYHEAD).size(12.0));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Name").color(SECONDARY));
            ui.add(
                egui::TextEdit::singleline(&mut review.name)
                    .char_limit(project::MAX_NAME_CHARS)
                    .hint_text(if in_time {
                        DEFAULT_LOOP_NAME
                    } else {
                        DEFAULT_NAME
                    })
                    .desired_width(200.0),
            );
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                save = Some(None);
            }
            if let Some((target, (name, color))) = target {
                let text = one_line(ui, &format!("Save and use on {name}"), 13.0, color, 200.0);
                if ui.button(text).clicked() {
                    save = Some(Some(target));
                }
            }
            again = ui
                .button("Try again")
                .on_hover_text("Throws this one away")
                .clicked();
        });
        if moved {
            self.stop_listening_to_recording();
        }
        if listen {
            if playing {
                self.stop_listening_to_recording();
            } else {
                self.listen_to_recording();
            }
        }
        if let Some(target) = save {
            self.save_sound(target);
        } else if again {
            self.stop_listening_to_recording();
            self.sounds.note = None;
            self.sounds.stage = Stage::Ready;
        }
    }
}

/// Which of the four beat lights is lit. While counting to a bar line more
/// than a bar off, none is yet.
fn beat_light(beats_left: u32, counting: bool) -> Option<u32> {
    if beats_left == 0 || (counting && beats_left > 4) {
        None
    } else {
        Some((4 - beats_left % 4) % 4)
    }
}

/// Draws the recording with its two trim handles, or with its beats if it
/// was recorded in time. Returns whether one moved.
fn waveform(ui: &mut egui::Ui, review: &mut Review) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(WINDOW_WIDTH, 84.0),
        egui::Sense::click_and_drag(),
    );
    let length = review.samples.len().max(1) as f32;
    let x_of = |frame: usize| rect.left() + rect.width() * frame as f32 / length;
    let mut moved = false;
    if review.timing.is_none()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let frame = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * length;
        let from_start = (pos.x - x_of(review.start)).abs();
        let from_end = (pos.x - x_of(review.end)).abs();
        let start = *review.dragging.get_or_insert(from_start <= from_end);
        let before = (review.start, review.end);
        review.drag(start, frame as usize);
        moved = before != (review.start, review.end);
    } else {
        review.dragging = None;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, INPUT);
    let (left, right) = (x_of(review.start), x_of(review.end));
    let loudest = review
        .outline
        .iter()
        .fold(0.001f32, |peak, (low, high)| peak.max(-low).max(*high));
    let half = rect.height() / 2.0 - 4.0;
    for (column, (low, high)) in review.outline.iter().enumerate() {
        let x = rect.left() + column as f32 + 0.5;
        let top = rect.center().y - high / loudest * half;
        let bottom = rect.center().y - low / loudest * half;
        let color = if x >= left && x <= right {
            TRACK_COLORS[1]
        } else {
            HINT
        };
        painter.line_segment(
            [egui::pos2(x, top - 0.5), egui::pos2(x, bottom + 0.5)],
            Stroke::new(1.0_f32, color),
        );
    }
    if let Some(timing) = review.timing {
        let beats = u32::from(timing.bars) * 4;
        for beat in 1..beats {
            let x = rect.left() + rect.width() * beat as f32 / beats as f32;
            let color = if beat % 4 == 0 { TEXT } else { HINT };
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, color),
            );
        }
        return false;
    }
    for x in [left.max(rect.left() + 1.5), right.min(rect.right() - 1.5)] {
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            Stroke::new(3.0_f32, TEXT),
        );
    }
    response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Quiet noise with a loud burst from `from` to `to`.
    fn clap(length: usize, from: usize, to: usize, noise: f32) -> Vec<f32> {
        (0..length)
            .map(|index| {
                let sign = if index / 20 % 2 == 0 { 1.0 } else { -1.0 };
                sign * if (from..to).contains(&index) {
                    0.6
                } else {
                    noise
                }
            })
            .collect()
    }

    #[test]
    fn trims_the_quiet_from_both_ends() {
        for noise in [0.0, 0.002, 0.02] {
            let samples = clap(96_000, 30_000, 40_000, noise);
            let (start, end) = auto_trim(&samples, RATE);
            // Within a window and the fade before it: about 10 ms.
            assert!((29_500..=30_000).contains(&start), "{noise}: {start}");
            assert!((40_000..=43_000).contains(&end), "{noise}: {end}");
        }
    }

    #[test]
    fn keeps_all_of_a_silent_or_steady_recording() {
        assert_eq!(auto_trim(&[0.0; 1000], RATE), (0, 1000));
        assert_eq!(auto_trim(&[], RATE), (0, 0));
        assert_eq!(auto_trim(&clap(9600, 0, 9600, 0.0), RATE), (0, 9600));
    }

    #[test]
    fn a_cut_starts_and_ends_at_nothing() {
        let part = cut(&[0.5; 48_000], 1000, 20_000, RATE, FADE_SECS);
        assert_eq!(part.len(), 19_000);
        assert_eq!((part[0], part[18_999]), (0.0, 0.0));
        assert_eq!(part[9_000], 0.5);
        assert!(cut(&[0.5; 10], 5, 5, RATE, FADE_SECS).is_empty());
        assert!(cut(&[0.5; 10], 50, 60, RATE, FADE_SECS).is_empty());
    }

    #[test]
    fn a_recording_starts_just_before_the_count_in_ends() {
        let recording = MicRecording {
            samples: vec![0.0; 480_000],
            sample_rate: RATE,
            first_at: 10_000_000_000,
        };
        // Two seconds in, less 150 ms.
        assert_eq!(start_frame(&recording, 12_000_000_000, 97_000), 88_800);
        // Clocks that don't agree: go by what the window saw.
        assert_eq!(start_frame(&recording, 3, 97_000), 89_800);
        assert_eq!(start_frame(&recording, u64::MAX, 97_000), 89_800);
    }

    #[test]
    fn a_recording_in_time_is_exactly_its_bars_long() {
        for (bars, bpm, rate, wanted) in [
            (1, 120.0, 48_000, 96_000),
            (4, 120.0, 44_100, 352_800),
            (2, 90.0, 48_000, 256_000),
            (1, 173.0, 44_100, 61_179),
        ] {
            assert_eq!(Timing { bars, bpm }.frames(rate), wanted);
        }
        let timing = |bars, bpm| Timing { bars, bpm };
        // The slowest four bars still fit in the longest recording.
        assert!(timing(4, 20.0).frames(RATE) <= MAX_RECORDING_SECS * RATE as usize);
        // Quiet ends stay, and only the very edges are softened.
        let samples = clap(96_000, 0, 10_000, 0.0);
        let part = Review::new(samples, RATE, Some(timing(1, 120.0))).cut();
        assert_eq!(part.len(), 96_000);
        assert_eq!(part[0], 0.0);
        assert_eq!(part[48].abs(), 0.6, "full by a millisecond");
    }

    #[test]
    fn a_checked_delay_moves_where_a_recording_starts() {
        assert_eq!(delayed(10_000, 0.035, RATE), 11_680);
        assert_eq!(delayed(10_000, -0.010, RATE), 9_520);
        assert_eq!(delayed(100, -0.010, RATE), 0);
        assert_eq!(delayed(10_000, 0.0, RATE), 10_000);
        assert_eq!(
            delay_label(Some(0.0346)),
            "Checked: corrects for 35 ms late"
        );
        assert_eq!(
            delay_label(Some(-0.004)),
            "Checked: corrects for 4 ms early"
        );
        assert_eq!(delay_label(Some(0.0002)), "Checked: already on the beat");
    }

    #[test]
    fn a_loop_is_named_with_its_tempo() {
        let timing = |bpm| Timing { bars: 1, bpm };
        assert_eq!(timing(120.0).name("beatbox"), "beatbox 120 BPM");
        assert_eq!(timing(92.54).name(" "), "My loop 92.5 BPM");
    }

    #[test]
    fn a_loop_fills_its_clip_with_one_note() {
        for bars in BARS {
            let clip = loop_clip(bars);
            assert!(clip.steps as usize <= MAX_STEPS);
            assert_eq!(clip.notes.len(), 1);
            assert_eq!(clip.notes[0].end(), clip.steps as usize);
        }
    }

    #[test]
    fn the_lights_follow_the_beat() {
        let lit = |beats: &[u32], counting| -> Vec<Option<u32>> {
            beats
                .iter()
                .map(|left| beat_light(*left, counting))
                .collect()
        };
        let bar = [Some(0), Some(1), Some(2), Some(3)];
        assert_eq!(lit(&[4, 3, 2, 1], true), bar);
        assert_eq!(lit(&[6, 5, 0], true), [None; 3]);
        assert_eq!(lit(&[8, 7, 6, 5], false), bar);
        assert_eq!(lit(&[4, 3, 2, 1], false), bar);
    }

    #[test]
    fn trim_handles_never_cross() {
        let mut review = Review::new(clap(48_000, 10_000, 20_000, 0.0), RATE, None);
        review.drag(true, 47_999);
        assert_eq!(review.end - review.start, 960);
        review.drag(false, 0);
        assert_eq!(review.end - review.start, 960);
        review.drag(false, 1_000_000);
        assert_eq!(review.end, 48_000);
        // One shorter than the shortest allowed doesn't break.
        let mut tiny = Review::new(vec![0.5; 10], RATE, None);
        tiny.drag(true, 9);
        tiny.drag(false, 0);
        assert!(tiny.start <= tiny.end && tiny.end <= 10);
    }

    #[test]
    fn saving_never_overwrites_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("mononym-sounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut names = Vec::new();
        for name in ["clap", "clap", " a/b ", "", "clap"] {
            let path = free_path(&dir, name);
            write_sample(&path, &[0.0, 0.25, -0.5], 44_100).unwrap();
            names.push(file_label(&path));
        }
        assert_eq!(names, ["clap", "clap 2", "a-b", "My sound", "clap 3"]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5, "no leftovers");
        let sample = mononym_engine::load_take(&dir.join("clap 2.wav")).unwrap();
        assert_eq!(*sample.samples, [0.0, 0.25, -0.5]);
        assert_eq!(sample.sample_rate, 44_100);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn remarks_on_recordings_that_went_wrong() {
        assert!(remark(&[0.0; 10]).unwrap().contains("silence"));
        assert!(remark(&[0.01; 10]).unwrap().contains("quiet"));
        assert!(remark(&[1.0; 10]).unwrap().contains("loud"));
        assert_eq!(remark(&[0.3; 10]), None);
    }
}
