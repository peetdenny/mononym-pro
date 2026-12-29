//! Recording a sound from the microphone, trimming it and saving it as a
//! sample. The working-out at the top is pure and tested; the window is
//! below it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use mononym_engine::{CountInState, MAX_RECORDING_SECS, Mic, MicError, MicRecording, microphones};

use super::*;
use crate::mic_permission::{self, Permission};

/// The folder sounds are saved in, inside the person's Music folder.
pub const FOLDER: &str = "Mononym samples";
const DEFAULT_NAME: &str = "My sound";
/// Kept from before the count-in ends, for a sound made a little early. It's
/// shorter than the gap after the last click at any tempo.
const EARLY_SECS: f32 = 0.150;
/// If the audio system's clocks say the count-in ended further than this
/// from when it was seen to, they aren't believed.
const CLOCK_DOUBT_SECS: f32 = 0.6;
/// The fade at each cut end, so it doesn't click.
const FADE_SECS: f32 = 0.005;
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

/// Where a recording starts: when the count-in ended, less a little. `seen`
/// is how much had been recorded when the window noticed it end.
fn start_frame(recording: &MicRecording, heard_at: u64, seen: usize) -> usize {
    let rate = recording.sample_rate;
    let measured = recording.frame_at(heard_at);
    let start = if measured.abs_diff(seen) > frames(CLOCK_DOUBT_SECS, rate) {
        seen
    } else {
        measured
    };
    start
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
fn cut(samples: &[f32], start: usize, end: usize, rate: u32) -> Vec<f32> {
    let end = end.min(samples.len());
    let mut part = samples[start.min(end)..end].to_vec();
    let fade = frames(FADE_SECS, rate).min(part.len() / 2);
    let length = part.len();
    for index in 0..fade {
        let gain = index as f32 / fade as f32;
        part[index] *= gain;
        part[length - 1 - index] *= gain;
    }
    part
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
    /// Which end is being dragged: true for the start.
    dragging: Option<bool>,
}

impl Review {
    fn new(samples: Vec<f32>, rate: u32) -> Self {
        let (start, end) = auto_trim(&samples, rate);
        Self {
            outline: outline(&samples, WINDOW_WIDTH as usize),
            remark: remark(&samples),
            samples,
            rate,
            start,
            end,
            name: String::new(),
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
        cut(&self.samples, self.start, self.end, self.rate)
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
    },
    Recording {
        /// When the count-in ended, and how much had been recorded when
        /// that was seen. `None` without a count-in.
        counted: Option<(u64, usize)>,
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

    fn try_again(&mut self) {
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
        let Stage::Recording { counted } = &self.stage else {
            return;
        };
        let counted = *counted;
        self.stage = Stage::Ready;
        let Some(mic) = &mut self.mic else {
            return;
        };
        let recording = mic.stop();
        let start = counted.map_or(0, |(heard_at, seen)| {
            start_frame(&recording, heard_at, seen)
        });
        let rate = recording.sample_rate;
        let mut samples = recording.samples;
        samples.drain(..start);
        samples.truncate(MAX_RECORDING_SECS * rate as usize);
        if samples.is_empty() {
            self.note = Some("Nothing was recorded. Press Record to try again.".to_string());
            return;
        }
        self.stage = Stage::Review(Review::new(samples, rate));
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
        if matches!(self.sounds.stage, Stage::CountingIn { .. }) {
            self.cancel_sound();
        }
        // What was being recorded is there to save when it's opened again.
        self.sounds.finish();
        self.sounds.mic = None;
        self.sounds.asked = None;
        self.sounds.open = false;
    }

    fn start_sound(&mut self) {
        self.stop_listening_to_recording();
        self.stop_audition();
        self.sounds.note = None;
        let mut stage = Stage::Recording { counted: None };
        if self.sounds.count_in
            && let Some(engine) = &mut self.engine
        {
            match engine.count_in() {
                Ok(id) => stage = Stage::CountingIn { id },
                Err(err) => {
                    self.sounds.note = Some(engine_error_message(&err));
                    return;
                }
            }
        }
        if let Some(mic) = &mut self.sounds.mic {
            mic.start();
            self.sounds.stage = stage;
        }
    }

    fn cancel_sound(&mut self) {
        if let Some(engine) = &mut self.engine {
            let _ = engine.cancel_count_in();
        }
        if let Some(mic) = &mut self.sounds.mic {
            mic.stop();
        }
        self.sounds.stage = Stage::Ready;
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
        match &self.sounds.stage {
            Stage::CountingIn { id } => {
                mic.poll();
                let state = self
                    .engine
                    .as_ref()
                    .map(|engine| engine.count_in_state().get(*id));
                match state {
                    Some(CountInState::Done { heard_at }) => {
                        let counted = Some((heard_at, mic.samples().len()));
                        self.sounds.stage = Stage::Recording { counted };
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
            Stage::Recording { counted } => {
                mic.poll();
                let start = counted.map_or(0, |(_, seen)| seen);
                let recorded = mic.samples().len().saturating_sub(start);
                if recorded >= MAX_RECORDING_SECS * mic.sample_rate() as usize {
                    self.sounds.note =
                        Some("That’s the longest a sound can be, so it stopped.".to_string());
                    self.sounds.finish();
                }
            }
            Stage::Ready | Stage::Review(_) => {}
        }
        if lost {
            if matches!(self.sounds.stage, Stage::CountingIn { .. }) {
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
        let path = free_path(&folder, &review.name);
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
                format!(
                    "Saved “{name}”. {} plays it now.",
                    self.target_name(target).0
                )
            }
            None => format!("Saved “{name}” in {FOLDER}."),
        });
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
            let record = egui::Button::new(RichText::new("Record").color(BG).strong())
                .fill(RECORD)
                .min_size(egui::vec2(90.0, 28.0));
            if ui.add_enabled(self.sounds.mic.is_some(), record).clicked() {
                self.start_sound();
            }
            ui.checkbox(&mut self.sounds.count_in, "Count-in")
                .on_hover_text("Four clicks at the project’s tempo, then recording starts");
        });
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
        let counting = match &self.sounds.stage {
            Stage::CountingIn { id } => Some(
                match self
                    .engine
                    .as_ref()
                    .map(|engine| engine.count_in_state().get(*id))
                {
                    Some(CountInState::Counting { beats_left }) => beats_left,
                    _ => 0,
                },
            ),
            _ => None,
        };
        ui.horizontal(|ui| {
            let label = if counting.is_some() { "Cancel" } else { "Stop" };
            let button = egui::Button::new(label).min_size(egui::vec2(90.0, 28.0));
            if ui.add(button).clicked() {
                if counting.is_some() {
                    self.cancel_sound();
                } else {
                    self.sounds.finish();
                }
                return;
            }
            ui.add_space(8.0);
            if let Some(beats_left) = counting {
                // One light for each beat of the bar; the one sounding is lit.
                for light in 0..4u32 {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                    let lit = beats_left == 4 - light;
                    ui.painter().circle_filled(
                        rect.center(),
                        if lit { 12.0 } else { 9.0 },
                        if lit { PLAYHEAD } else { INPUT },
                    );
                }
                ui.label(RichText::new("Get ready…").color(SECONDARY));
            } else if let (Some(mic), Stage::Recording { counted }) =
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
        let target = self
            .browser_target()
            .map(|target| (target, self.target_name(target)));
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
            ui.label(
                RichText::new("Drag either end to trim")
                    .color(SECONDARY)
                    .size(12.0),
            );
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
                    .hint_text(DEFAULT_NAME)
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

/// Draws the recording with its two trim handles. Returns whether one moved.
fn waveform(ui: &mut egui::Ui, review: &mut Review) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(WINDOW_WIDTH, 84.0),
        egui::Sense::click_and_drag(),
    );
    let length = review.samples.len().max(1) as f32;
    let x_of = |frame: usize| rect.left() + rect.width() * frame as f32 / length;
    let mut moved = false;
    if let Some(pos) = response.interact_pointer_pos() {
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
        let part = cut(&[0.5; 48_000], 1000, 20_000, RATE);
        assert_eq!(part.len(), 19_000);
        assert_eq!((part[0], part[18_999]), (0.0, 0.0));
        assert_eq!(part[9_000], 0.5);
        assert!(cut(&[0.5; 10], 5, 5, RATE).is_empty());
        assert!(cut(&[0.5; 10], 50, 60, RATE).is_empty());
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
    fn trim_handles_never_cross() {
        let mut review = Review::new(clap(48_000, 10_000, 20_000, 0.0), RATE);
        review.drag(true, 47_999);
        assert_eq!(review.end - review.start, 960);
        review.drag(false, 0);
        assert_eq!(review.end - review.start, 960);
        review.drag(false, 1_000_000);
        assert_eq!(review.end, 48_000);
        // One shorter than the shortest allowed doesn't break.
        let mut tiny = Review::new(vec![0.5; 10], RATE);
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
