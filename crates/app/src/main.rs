//! Mononym desktop shell: Rhythm view (rings, track rows, lanes), piano rolls
//! and sample banks.

// Without this, Windows opens a console window behind the app. Debug builds
// keep it, for messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chords;
mod keyboard;
mod launchpad;
mod library;
mod metronome;
mod mic_permission;
mod note_takes;
mod project;
mod registry;
mod roll_edit;
mod sequences;
mod sound_recorder;
mod timeline;
mod tuning_choice;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, KeyboardShortcut, RichText, Stroke};
use egui_extras::{Column, Size, StripBuilder, TableBuilder};

use chords::{ChordTrackState, chord_lane};
use keyboard::{KeyLayout, Keyboard, KeyboardSettings};
use launchpad::{Board, BoardLane, Launchpad, PAD_COLUMNS};
use metronome::MetronomeSettings;
use mononym_core::euclid::{self, EuclidTrack, MAX_EUCLID_TRACKS};
use mononym_core::scale::{SCALE_NOTES, Scale};
use mononym_core::tuning::{Cents, TuningSystem};
use mononym_engine::{
    BAR_TICKS, Clip, Engine, LaneParams, MAX_CLIPS, MAX_NOTES, MAX_RHYTHM, MAX_STEPS, MAX_TRACKS,
    NoteEvent, PPQ, Phase, Queued, RHYTHM_STEP_LENGTHS, RhythmShared, RhythmUpdate, RollMix,
    RollShared, SampleData, Take, TakeState, TakeTarget, TrackNotes, TrackVoice, Waveform, dbfs,
};
use note_takes::NoteTake;
use project::{
    PROJECT_VERSION, Project, ProjectView, RhythmSettings, Roll, RollClip, RollNote, SampleToStore,
};
use registry::SampleRegistry;
use timeline::Cycle;
use tuning_choice::{Tuning, TuningKind};

// ------------------------------------------------------------------ palette

const BG: Color32 = Color32::from_rgb(0x13, 0x18, 0x23);
const TOP_BAR: Color32 = Color32::from_rgb(0x0F, 0x13, 0x1C);
const PANEL: Color32 = Color32::from_rgb(0x19, 0x20, 0x30);
const RAISED: Color32 = Color32::from_rgb(0x21, 0x2A, 0x3C);
const INPUT: Color32 = Color32::from_rgb(0x2A, 0x34, 0x48);
const BORDER: Color32 = Color32::from_rgb(0x2A, 0x34, 0x47);
const TEXT: Color32 = Color32::from_rgb(0xEC, 0xE9, 0xE2);
const SECONDARY: Color32 = Color32::from_rgb(0x97, 0xA0, 0xB2);
const HINT: Color32 = Color32::from_rgb(0x5C, 0x66, 0x7A);
const PLAYHEAD: Color32 = Color32::from_rgb(0xF2, 0xB8, 0x4B);
/// The app version from Cargo.toml, and the commit it was built from.
const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const BUILD: &str = concat!(
    "Mononym v",
    env!("CARGO_PKG_VERSION"),
    ", build ",
    env!("MONONYM_BUILD")
);
const RECORD: Color32 = Color32::from_rgb(0xE0, 0x5A, 0x5A);
const ERROR: Color32 = Color32::from_rgb(0xFF, 0x76, 0x76);
const TRACK_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x5A, 0xA9, 0xE6),
    Color32::from_rgb(0x5C, 0xC9, 0x9A),
    Color32::from_rgb(0xF2, 0xB8, 0x4B),
    Color32::from_rgb(0xE8, 0x79, 0xA6),
    Color32::from_rgb(0xA7, 0x8B, 0xFA),
    Color32::from_rgb(0x4F, 0xD1, 0xC5),
    Color32::from_rgb(0xF2, 0x83, 0x6B),
    Color32::from_rgb(0xB5, 0xD8, 0x6A),
];

const KEY_WIDTH: f32 = 76.0;
const ROW_HEIGHT: f32 = 13.0;
/// The Rhythm track table's width, columns and padding included.
const TRACK_TABLE_WIDTH: f32 = 755.0;
const TRACK_ROW_HEIGHT: f32 = 44.0;
/// The step strip under the track table, with its header and spacing.
const STEP_STRIP_HEIGHT: f32 = 72.0;
const STEP_HEIGHT: f32 = 30.0;
/// The sample browser's starting (and narrowest) width.
const BROWSER_WIDTH: f32 = 240.0;
const ALIGNMENT_CAP: u64 = 4096;

fn waveform_id(waveform: Waveform) -> String {
    waveform.label().to_lowercase()
}

fn waveform_from_id(id: &str) -> Waveform {
    Waveform::ALL
        .into_iter()
        .find(|waveform| waveform_id(*waveform) == id)
        .unwrap_or(Waveform::Sine)
}

fn track_color(index: usize) -> Color32 {
    TRACK_COLORS[index % TRACK_COLORS.len()]
}

fn bold_family() -> egui::FontFamily {
    egui::FontFamily::Name("bold".into())
}

/// Adds a number field in the monospace font, so digits keep a fixed width and
/// don't shift as the value changes (egui can't switch on OpenType tnum).
fn number_field(ui: &mut egui::Ui, drag: egui::DragValue<'_>) -> egui::Response {
    ui.scope(|ui| {
        ui.style_mut().override_font_id = Some(egui::FontId::monospace(13.0));
        ui.add(drag)
    })
    .inner
}

/// Turns an engine error into a plain sentence that says what to do next.
fn engine_error_message(err: &mononym_engine::EngineError) -> String {
    use mononym_engine::EngineError;
    match err {
        EngineError::NoOutputDevice => "Mononym can’t reach a sound output. Check your speakers or headphones are connected, then restart Mononym.".to_string(),
        EngineError::Backend(_) => "Mononym couldn’t use the sound output. Check your speakers or headphones are connected and not in use by another app, then restart Mononym.".to_string(),
        EngineError::UnsupportedSampleFormat(_) => "Mononym can’t use this sound output. Try a different output device in your system settings, then restart Mononym.".to_string(),
        EngineError::QueueFull => "Mononym is busy; try that again.".to_string(),
        EngineError::TrackOutOfRange(_) => "That track isn’t available. Pick another track and try again.".to_string(),
    }
}

fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(egui::FontId::new(size, bold_family()))
}

// ------------------------------------------------------------------ theme

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.extreme_bg_color = INPUT;
    visuals.faint_bg_color = PANEL;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.bg_fill = INPUT;
    visuals.widgets.inactive.weak_bg_fill = INPUT;
    visuals.widgets.hovered.bg_fill = RAISED;
    visuals.widgets.hovered.weak_bg_fill = RAISED;
    visuals.widgets.active.bg_fill = BORDER;
    visuals.widgets.active.weak_bg_fill = BORDER;
    visuals.selection.bg_fill = TRACK_COLORS[0].gamma_multiply(0.4);
    visuals.selection.stroke = Stroke::new(1.0_f32, TEXT);
    // There is one dark theme. egui otherwise follows the system theme, and
    // on a Mac in light mode it would switch to its own light style: dark
    // text on our dark panels.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
    });
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "fira".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/FiraSans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "fira-medium".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/FiraSans-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        "fira-bold".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/FiraSans-Bold.ttf"
        ))),
    );
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "fira".to_owned());
    }
    fonts.families.insert(
        egui::FontFamily::Name("medium".into()),
        vec!["fira-medium".to_owned()],
    );
    fonts
        .families
        .insert(bold_family(), vec!["fira-bold".to_owned()]);
    ctx.set_fonts(fonts);
}

// ------------------------------------------------------------------ rolls

/// One roll clip: its length in 16th steps and its notes.
#[derive(Clone, Debug, PartialEq)]
struct RollClipState {
    steps: u32,
    notes: Vec<NoteEvent>,
}

impl Default for RollClipState {
    fn default() -> Self {
        Self {
            steps: 16,
            notes: Vec::new(),
        }
    }
}

impl RollClipState {
    fn engine_notes(&self) -> TrackNotes {
        TrackNotes::from_notes(self.steps as usize, &self.notes)
    }
}

struct RollTrackState {
    name: String,
    colour: usize,
    /// The roll's clips; the editor shows `selected`.
    clips: [Option<RollClipState>; MAX_CLIPS],
    clip_names: [Option<String>; MAX_CLIPS],
    selected: usize,
    /// The slot last launched: playing, or starting on the next bar.
    launched: Option<usize>,
    /// Entry n is this roll's choice in scene n: a clip slot, or `None`.
    scene_clips: [Option<usize>; MAX_CLIPS],
    level: f32,
    muted: bool,
    soloed: bool,
    waveform: Waveform,
    /// Plays `sample` instead of `waveform`. Both are kept, so switching
    /// back and forth loses neither.
    sampled: bool,
    sample: Option<String>,
    /// The pitch the sample was recorded at, as a MIDI note.
    root_note: u8,
    note_length: u8,
}

impl RollTrackState {
    fn new(name: &str, colour: usize, waveform: Waveform, note_length: u8) -> Self {
        let mut clips: [Option<RollClipState>; MAX_CLIPS] = Default::default();
        clips[0] = Some(RollClipState::default());
        Self {
            name: name.to_string(),
            colour,
            clips,
            clip_names: Default::default(),
            selected: 0,
            launched: Some(0),
            scene_clips: std::array::from_fn(|scene| (scene == 0).then_some(0)),
            level: 1.0,
            muted: false,
            soloed: false,
            waveform,
            sampled: false,
            sample: None,
            root_note: project::DEFAULT_ROOT_NOTE,
            note_length,
        }
    }

    /// The clip the editor shows, if its slot holds one.
    fn clip(&self) -> Option<&RollClipState> {
        self.clips.get(self.selected)?.as_ref()
    }

    fn clip_mut(&mut self) -> Option<&mut RollClipState> {
        self.clips.get_mut(self.selected)?.as_mut()
    }

    /// The selected clip's notes (none for an empty slot).
    fn notes(&self) -> &[NoteEvent] {
        self.clip().map_or(&[], |clip| clip.notes.as_slice())
    }

    /// The selected clip's notes, for editing. Only called once the editor
    /// has checked the slot holds a clip; an empty slot gets one.
    fn notes_mut(&mut self) -> &mut Vec<NoteEvent> {
        &mut self.clips[self.selected]
            .get_or_insert_with(RollClipState::default)
            .notes
    }

    /// The selected clip's length in steps (16 for an empty slot).
    fn steps(&self) -> u32 {
        self.clip().map_or(16, |clip| clip.steps)
    }

    fn clip_name(&self, slot: usize) -> Option<&str> {
        self.clip_names.get(slot)?.as_deref()
    }

    /// The clip this roll plays in `scene`, if that slot still holds one.
    fn scene_pick(&self, scene: usize) -> Option<usize> {
        self.scene_clips
            .get(scene)
            .copied()
            .flatten()
            .filter(|slot| self.clips.get(*slot).is_some_and(Option::is_some))
    }

    fn save_scene(&mut self, scene: usize) {
        let playing = self
            .launched
            .filter(|slot| self.clips.get(*slot).is_some_and(Option::is_some));
        if let Some(pick) = self.scene_clips.get_mut(scene) {
            *pick = playing;
        }
    }

    fn scenes_using(&self, slot: usize) -> Vec<usize> {
        (0..self.scene_clips.len())
            .filter(|scene| self.scene_pick(*scene) == Some(slot))
            .collect()
    }

    /// Empties a slot. Scenes that played it stop this roll instead.
    fn delete_clip(&mut self, slot: usize) {
        self.clips[slot] = None;
        self.clip_names[slot] = None;
        if self.launched == Some(slot) {
            self.launched = None;
        }
        for pick in &mut self.scene_clips {
            if *pick == Some(slot) {
                *pick = None;
            }
        }
    }

    fn mix(&self) -> RollMix {
        RollMix {
            level: self.level.clamp(0.0, 1.0),
            muted: self.muted,
            soloed: self.soloed,
        }
    }

    /// How a roll clip shows in the grid: its name, or its length.
    fn clip_label(&self, slot: usize) -> String {
        match (self.clip_name(slot), self.clips[slot].as_ref()) {
            (Some(name), _) => name.to_string(),
            (None, Some(clip)) => format!("{} steps", clip.steps),
            (None, None) => String::new(),
        }
    }

    fn voice(&self, registry: &SampleRegistry) -> TrackVoice {
        if self.sampled {
            TrackVoice::Sample {
                id: self
                    .sample
                    .as_deref()
                    .and_then(|name| registry.playable_id(name)),
                root: Cents::from_midi_note(f64::from(self.root_note)),
            }
        } else {
            TrackVoice::Synth(self.waveform)
        }
    }
}

/// Every note of the tuning as a dot around one octave, with the scale's
/// filled in and named after the white keys that play them. Returns the
/// scale, changed if a dot was clicked.
fn scale_ring(ui: &mut egui::Ui, tuning: &Tuning, scale: Scale) -> Scale {
    const RADIUS: f32 = 92.0;
    const WHITE_KEYS: [&str; SCALE_NOTES] = ["C", "D", "E", "F", "G", "A", "B"];
    let (rect, response) = ui.allocate_exact_size(egui::vec2(250.0, 250.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let count = tuning.system.len();
    let root = tuning.system.pitch(0).0;
    // Placed by pitch, so uneven tunings look uneven.
    let place = |degree: usize, radius: f32| {
        let octave = (tuning.system.pitch(degree as i32).0 - root) / 1200.0;
        let angle = octave as f32 * std::f32::consts::TAU;
        center + radius * egui::vec2(angle.sin(), -angle.cos())
    };
    let under = response.hover_pos().and_then(|pos| {
        (0..count)
            .map(|degree| (degree, place(degree, RADIUS).distance(pos)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, distance)| *distance < 16.0)
            .map(|(degree, _)| degree)
    });
    let color = track_color(0);
    painter.circle_stroke(center, RADIUS, Stroke::new(1.0_f32, BORDER));
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        tuning.label(),
        egui::FontId::proportional(15.0),
        TEXT,
    );
    for degree in 0..count {
        let at = place(degree, RADIUS);
        let key = scale
            .degrees()
            .iter()
            .position(|note| usize::from(*note) == degree);
        if let Some(key) = key {
            painter.circle_filled(at, 6.0, color);
            painter.text(
                place(degree, RADIUS + 19.0),
                egui::Align2::CENTER_CENTER,
                WHITE_KEYS[key],
                egui::FontId::proportional(13.0),
                TEXT,
            );
        } else {
            painter.circle_filled(at, 3.5, BG);
            painter.circle_stroke(at, 3.5, Stroke::new(1.0_f32, SECONDARY));
        }
        if under == Some(degree) {
            painter.circle_stroke(at, 8.5, Stroke::new(1.5_f32, TEXT));
        }
    }
    let Some(degree) = under else {
        return scale;
    };
    let cents = tuning.system.pitch(degree as i32).0 - root;
    let clicked = response.clicked();
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(if degree == 0 {
            "Step 0 · always in the scale".to_string()
        } else {
            format!("Step {degree} · {cents:.0} cents above step 0")
        });
    if clicked {
        scale.moved_to(degree as u16, &tuning.system)
    } else {
        scale
    }
}

/// Reads a note name such as "C4", "f#3", "Bb2" or "C♯4", or a MIDI number.
fn parse_note_name(text: &str) -> Option<u8> {
    let text = text.trim();
    if let Ok(number) = text.parse::<u8>() {
        return Some(number);
    }
    let mut chars = text.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let mut semitone: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let rest = if let Some(rest) = rest.strip_prefix(['#', '♯']) {
        semitone += 1;
        rest
    } else if let Some(rest) = rest.strip_prefix(['b', '♭']) {
        semitone -= 1;
        rest
    } else {
        rest
    };
    let octave: i32 = rest.trim().parse().ok()?;
    u8::try_from((octave + 1) * 12 + semitone).ok()
}

/// The voice id a sampled roll saves as.
const SAMPLE_VOICE_ID: &str = "sample";

/// A MIDI note as a name, e.g. 60 is "C4" and 61 "C#4".
/// The app's fonts have no ♯.
fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = i32::from(note) / 12 - 1;
    format!("{}{octave}", NAMES[usize::from(note % 12)])
}

#[derive(Clone, Copy)]
struct Drag {
    track: usize,
    mode: DragMode,
}

#[derive(Clone, Copy)]
enum DragMode {
    Erase,
    /// Moving an edge of a note, or the whole note. `original` is the note
    /// as it was when the drag began, and the anchors are where the pointer
    /// was then, in steps and degrees.
    Edit {
        index: usize,
        grip: roll_edit::Grip,
        original: NoteEvent,
        anchor_steps: f32,
        anchor_degree: i32,
    },
}

// ------------------------------------------------------------------ rhythm state

/// The clip a new lane, or a new clip slot with nothing to copy, starts with.
const DEFAULT_CYCLE: Cycle = Cycle {
    steps: 8,
    pulses: 3,
    rotation: 0,
    offset: 0,
    by_hand: false,
    placed: None,
};

fn normalized(mut cycle: Cycle) -> Cycle {
    cycle.steps = cycle.steps.clamp(1, 32);
    // A by-hand clip remembers its Euclidean numbers untouched.
    if !cycle.by_hand {
        cycle.pulses = cycle.pulses.min(cycle.steps);
        cycle.rotation = cycle.rotation.min(cycle.steps - 1);
    }
    cycle.offset = cycle.offset.min(31);
    cycle
}

fn engine_clip(cycle: Cycle) -> Clip {
    let cycle = normalized(cycle);
    Clip {
        steps: cycle.steps as u8,
        pulses: cycle.pulses as u8,
        rotation: cycle.rotation as u8,
        offset: cycle.offset as u8,
        hand: cycle.hand(),
    }
}

/// Rhythm steps in a bar.
fn steps_per_bar(ticks_per_step: u16) -> u32 {
    (BAR_TICKS / u32::from(ticks_per_step.max(1))).max(1)
}

/// How a clip's length sits against the bar, in words.
fn bar_fit(steps: u32, steps_per_bar: u32) -> String {
    let steps = steps.max(1);
    let length = format!("{steps} step{}", if steps == 1 { "" } else { "s" });
    if steps == steps_per_bar {
        format!("{length}, 1 bar")
    } else if steps % steps_per_bar == 0 {
        format!("{length}, {} bars", steps / steps_per_bar)
    } else if steps_per_bar % steps == 0 {
        match steps_per_bar / steps {
            2 => format!("{length}, twice a bar"),
            times => format!("{length}, {times} times a bar"),
        }
    } else {
        format!("{length}, drifts against the bar")
    }
}

/// Where each step sits in the step strip: a bar fills `width`, so clips of
/// different lengths compare, unless the clip is longer. Beats have a gap
/// between them.
fn step_cells(steps: u32, ticks_per_step: u16, width: f32) -> Vec<(f32, f32)> {
    const BEAT_GAP: f32 = 6.0;
    const STEP_GAP: f32 = 3.0;
    let bar = steps_per_bar(ticks_per_step);
    let beat = (bar / 4).max(1);
    let across = steps.max(bar);
    let gaps = (across.div_ceil(beat) - 1) as f32 * BEAT_GAP;
    let step_width = (width - gaps) / across as f32;
    (0..steps)
        .map(|step| {
            let left = step as f32 * step_width + (step / beat) as f32 * BEAT_GAP;
            (left, left + step_width - STEP_GAP)
        })
        .collect()
}

/// The step nearest `x` in the strip.
fn nearest_step(cells: &[(f32, f32)], x: f32) -> Option<u32> {
    let distance = |(left, right): &(f32, f32)| ((left + right) / 2.0 - x).abs();
    (0..cells.len())
        .min_by(|a, b| distance(&cells[*a]).total_cmp(&distance(&cells[*b])))
        .map(|step| step as u32)
}

/// Something a person does to what's playing. The mouse, the keyboard and the
/// Launchpad all go through here, so they behave alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PerformAction {
    /// Start a lane's clip on the next bar (at once when stopped).
    LaunchClip { lane: Lane, slot: usize },
    /// Silence a lane from the next bar.
    StopLane(Lane),
    /// Silence every lane from the next bar.
    StopAll,
    /// Every lane plays its clip in this row from the next bar; lanes with
    /// an empty cell there stop.
    LaunchScene(usize),
}

/// A column of the Perform grid: a Rhythm track, a roll or a chord track,
/// by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Rhythm(usize),
    Roll(usize),
    Chords(usize),
}

/// What a rename box is renaming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenameTarget {
    Clip {
        lane: Lane,
        slot: usize,
    },
    Scene(usize),
    /// One of the person's own chord sequences.
    Sequence(usize),
    /// A chord clip about to be saved to their sequences.
    NewSequence {
        index: usize,
        slot: usize,
    },
}

/// How a clip shows in the grid: its name, or its pattern ("5/7 r2 +1", or
/// "Hand 4/16" for one placed by hand).
fn clip_label(name: Option<&str>, cycle: Cycle) -> String {
    if let Some(name) = name {
        return name.to_string();
    }
    let mut label = if cycle.by_hand {
        format!("Hand {}/{}", cycle.hits(), cycle.steps)
    } else {
        format!("{}/{}", cycle.pulses, cycle.steps)
    };
    if cycle.rotation != 0 && !cycle.by_hand {
        label.push_str(&format!(" r{}", cycle.rotation));
    }
    if cycle.offset != 0 {
        label.push_str(&format!(" +{}", cycle.offset));
    }
    label
}

/// A clip's address in the Perform grid: track 2, slot 3 is "2.3".
fn clip_address(track: usize, slot: usize) -> String {
    format!("{}.{}", track + 1, slot + 1)
}

/// What a scene plays, by clip address ("1.1 2.3 3.2"); tracks it stops
/// are left out. "Empty" when it plays nothing.
fn scene_summary(picks: &[Option<usize>]) -> String {
    let parts: Vec<String> = picks
        .iter()
        .enumerate()
        .filter_map(|(track, pick)| pick.map(|slot| clip_address(track, slot)))
        .collect();
    if parts.is_empty() {
        "Empty".to_string()
    } else {
        parts.join(" ")
    }
}

/// "Scene 1", "Scene 1 and Scene 4", "Intro, Drop and Scene 4".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What the app asks before deleting a clip that scenes play.
fn clip_delete_message(
    address: &str,
    name: Option<&str>,
    scenes: &[String],
    track: &str,
) -> String {
    let clip = match name {
        Some(name) => format!("Clip {address} ({name})"),
        None => format!("Clip {address}"),
    };
    let those = if scenes.len() == 1 {
        "That scene"
    } else {
        "Those scenes"
    };
    format!(
        "{clip} is in {}. Delete it? {those} will stop {track}.",
        and_list(scenes)
    )
}

/// The name a copied clip gets: "Fast kick" becomes "Fast kick 2", or the
/// next number not already taken on that track. Unnamed stays unnamed.
fn copy_name(name: Option<&str>, taken: &[&str]) -> Option<String> {
    let name = name?;
    let stem = match name.rsplit_once(' ') {
        Some((stem, number)) if !stem.is_empty() && number.chars().all(|c| c.is_ascii_digit()) => {
            stem
        }
        _ => name,
    };
    (2..).find_map(|n: usize| {
        let suffix = format!(" {n}");
        let room = project::MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
        let stem: String = stem.chars().take(room).collect();
        let candidate = format!("{}{suffix}", stem.trim_end());
        (!taken.contains(&candidate.as_str())).then_some(candidate)
    })
}

/// Whether a scene matches what's playing: every lane plays the clip the
/// scene picks for it, and every lane it stops is silent. Each lane is (the
/// slot it plays, the scene's pick). An empty scene is never lit.
fn scene_lit(lanes: &[(Option<usize>, Option<usize>)]) -> bool {
    lanes.iter().any(|(_, pick)| pick.is_some())
        && lanes.iter().all(|(playing, pick)| playing == pick)
}

/// A clip's picture in the Perform grid.
enum ClipIcon {
    /// A Rhythm clip: its pattern as a ring.
    Ring(Vec<bool>),
    /// A roll clip: (start, length, degree) of each note.
    Notes {
        steps: usize,
        notes: Vec<(usize, usize, i16)>,
    },
    /// A chord clip: (start, beats, root) of each chord, the whole length in
    /// beats, and the chords' names.
    Chords {
        bars: Vec<(u32, u32, u8)>,
        beats: u32,
        names: String,
    },
}

/// One column of the Perform grid, read from a Rhythm track or a roll.
struct PerformColumn {
    lane: Lane,
    name: String,
    colour: usize,
    muted: bool,
    soloed: bool,
    playing: Option<usize>,
    queued: Option<Queued>,
    /// Where the playing clip is: (step, steps), while playing.
    position: Option<(usize, usize)>,
    /// The clip this lane plays in each scene.
    picks: [Option<usize>; MAX_CLIPS],
    /// Each slot's label and picture.
    clips: [Option<(String, ClipIcon)>; MAX_CLIPS],
}

/// Paints a clip's picture with its left edge at `left`, centred
/// vertically on it, `radius` tall each way. Returns its right edge.
fn paint_clip_icon(
    painter: &egui::Painter,
    icon: &ClipIcon,
    left: egui::Pos2,
    radius: f32,
    ink: Color32,
    faint: Color32,
) -> f32 {
    match icon {
        ClipIcon::Ring(pattern) => {
            let centre = left + egui::vec2(radius, 0.0);
            let steps = pattern.len().max(1);
            for (step, hit) in pattern.iter().enumerate() {
                let angle = -std::f32::consts::FRAC_PI_2
                    + std::f32::consts::TAU * step as f32 / steps as f32;
                let dot = centre + egui::vec2(angle.cos(), angle.sin()) * radius;
                if *hit {
                    painter.circle_filled(dot, 1.8, ink);
                } else {
                    painter.circle_filled(dot, 0.9, faint);
                }
            }
            centre.x + radius
        }
        ClipIcon::Notes { steps, notes } => {
            // A tiny piano roll: time across, pitch up.
            let rect = egui::Rect::from_min_size(
                left - egui::vec2(0.0, radius),
                egui::vec2(radius * 2.4, radius * 2.0),
            );
            painter.rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0_f32, faint),
                egui::StrokeKind::Inside,
            );
            let low = notes
                .iter()
                .map(|note| i32::from(note.2))
                .min()
                .unwrap_or(0);
            let high = notes
                .iter()
                .map(|note| i32::from(note.2))
                .max()
                .unwrap_or(0);
            let span = (high - low).max(1) as f32;
            let inner = rect.shrink(2.0);
            let steps = (*steps).max(1) as f32;
            for &(start, length, degree) in notes {
                let x = inner.left() + inner.width() * start as f32 / steps;
                let width = (inner.width() * length as f32 / steps).max(1.5);
                let y = if high > low {
                    inner.bottom()
                        - 1.0
                        - (inner.height() - 2.0) * (i32::from(degree) - low) as f32 / span
                } else {
                    inner.center().y
                };
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(x, y - 1.0),
                        egui::vec2(width.min(inner.right() - x), 2.0),
                    ),
                    0.5,
                    ink,
                );
            }
            rect.right()
        }
        ClipIcon::Chords { bars, beats, .. } => {
            // A block per chord: as wide as it's long, as tall as its root.
            let rect = egui::Rect::from_min_size(
                left - egui::vec2(0.0, radius),
                egui::vec2(radius * 2.4, radius * 2.0),
            );
            let beats = (*beats).max(1) as f32;
            for &(start, length, root) in bars {
                let x = rect.left() + rect.width() * start as f32 / beats;
                let width = (rect.width() * length as f32 / beats - 1.0).max(1.5);
                let height = rect.height() * (0.35 + 0.65 * f32::from(root) / 11.0);
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(x, rect.bottom() - height),
                        egui::vec2(width, height),
                    ),
                    1.0,
                    ink,
                );
            }
            rect.right()
        }
    }
}

/// What was chosen in a scene button's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SceneMenu {
    Save,
    Rename,
    Clear,
}

/// One line of text, cut short with "…" if it doesn't fit `width`.
fn one_line(ui: &egui::Ui, text: &str, size: f32, color: Color32, width: f32) -> Arc<egui::Galley> {
    one_line_font(ui, text, egui::FontId::proportional(size), color, width)
}

/// `one_line` in any font, such as monospace for clip addresses.
fn one_line_font(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_string(),
        egui::TextFormat::simple(font, color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|fonts| fonts.layout_job(job))
}

#[derive(Clone)]
struct EuclidTrackState {
    name: String,
    colour: usize,
    /// The lane's clips: row n of this track's column in the Perform grid.
    clips: [Option<Cycle>; MAX_CLIPS],
    /// Each slot's clip name, if it has one.
    clip_names: [Option<String>; MAX_CLIPS],
    /// Entry n is this track's choice in scene n: a clip slot, or `None`
    /// to stop.
    scene_clips: [Option<usize>; MAX_CLIPS],
    /// The slot the editor (and the rings' faint outer dots) show.
    selected: usize,
    /// The slot last launched: playing, or starting on the next bar. `None`
    /// is a silent lane.
    launched: Option<usize>,
    sample: Option<String>,
    velocity: f32,
    pitch: f32,
    muted: bool,
    soloed: bool,
    /// The engine slot this track plays on. Fixed for the track's life, so
    /// deleting another track never moves it.
    slot: usize,
}

impl EuclidTrackState {
    fn new(index: usize) -> Self {
        let mut clips = [None; MAX_CLIPS];
        clips[0] = Some(DEFAULT_CYCLE);
        Self {
            name: format!("Track {}", index + 1),
            colour: index,
            clips,
            clip_names: Default::default(),
            scene_clips: std::array::from_fn(|scene| (scene == 0).then_some(0)),
            selected: 0,
            launched: Some(0),
            sample: None,
            velocity: 0.8,
            pitch: 0.0,
            muted: false,
            soloed: false,
            slot: index,
        }
    }

    /// The clip the editor shows, if its slot holds one.
    fn clip(&self) -> Option<Cycle> {
        self.clips.get(self.selected).copied().flatten()
    }

    fn clip_mut(&mut self) -> Option<&mut Cycle> {
        self.clips.get_mut(self.selected)?.as_mut()
    }

    /// The selected clip's pattern (empty for an empty slot).
    fn pattern(&self) -> Vec<bool> {
        self.clip().map(|clip| clip.pattern()).unwrap_or_default()
    }

    /// The clip this track plays in `scene`, if that slot still holds one.
    fn scene_pick(&self, scene: usize) -> Option<usize> {
        self.scene_clips
            .get(scene)
            .copied()
            .flatten()
            .filter(|slot| self.clips.get(*slot).is_some_and(Option::is_some))
    }

    /// Makes what this track is playing (or starting next bar) its choice
    /// in `scene`.
    fn save_scene(&mut self, scene: usize) {
        let playing = self
            .launched
            .filter(|slot| self.clips.get(*slot).is_some_and(Option::is_some));
        if let Some(pick) = self.scene_clips.get_mut(scene) {
            *pick = playing;
        }
    }

    /// The scenes that play `slot` on this track.
    fn scenes_using(&self, slot: usize) -> Vec<usize> {
        (0..self.scene_clips.len())
            .filter(|scene| self.scene_pick(*scene) == Some(slot))
            .collect()
    }

    /// Empties a slot. Scenes that played it stop this track instead.
    fn delete_clip(&mut self, slot: usize) {
        self.clips[slot] = None;
        self.clip_names[slot] = None;
        if self.launched == Some(slot) {
            self.launched = None;
        }
        for pick in &mut self.scene_clips {
            if *pick == Some(slot) {
                *pick = None;
            }
        }
    }

    fn clip_name(&self, slot: usize) -> Option<&str> {
        self.clip_names.get(slot)?.as_deref()
    }

    fn normalize(&mut self) {
        for clip in self.clips.iter_mut().flatten() {
            *clip = normalized(*clip);
        }
    }

    fn lane_params(&self, registry: &SampleRegistry) -> LaneParams {
        let core = EuclidTrack {
            name: self.name.clone(),
            sample: self.sample.clone(),
            velocity: self.velocity,
            pitch: self.pitch,
            muted: self.muted,
            soloed: self.soloed,
            ..EuclidTrack::default()
        }
        .clamped();
        LaneParams {
            sample: core
                .sample
                .as_deref()
                .and_then(|name| registry.playable_id(name)),
            level: core.velocity,
            rate: core.playback_rate() as f32,
            muted: core.muted,
            soloed: core.soloed,
        }
        .clamped()
    }
}

/// A drag across the step strip. It sets every step it crosses to the same
/// thing, so dragging paints a run of hits, or wipes one.
#[derive(Clone, Copy)]
struct StepPaint {
    hit: bool,
    last: u32,
}

/// What was done to a lane's clip strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipInput {
    /// Show this clip in the editor.
    Select(usize),
    /// Make a clip in an empty slot and show it.
    Create(usize),
    Launch(usize),
    Stop,
    Delete(usize),
    Rename(usize),
}

/// What a clip strip shows for each slot: a label (`None` when empty) and
/// the clip's length in steps, plus which slot the editor shows.
struct StripSlots {
    labels: [Option<String>; MAX_CLIPS],
    steps: [u32; MAX_CLIPS],
    selected: usize,
    /// What clicking an empty slot does.
    empty_hint: &'static str,
}

impl StripSlots {
    fn rhythm(track: &EuclidTrackState) -> Self {
        Self {
            labels: std::array::from_fn(|slot| {
                track.clips[slot].map(|clip| clip_label(track.clip_name(slot), clip))
            }),
            steps: std::array::from_fn(|slot| track.clips[slot].map_or(1, |clip| clip.steps)),
            selected: track.selected,
            empty_hint: "Click to fill it",
        }
    }

    fn roll(roll: &RollTrackState) -> Self {
        Self {
            labels: std::array::from_fn(|slot| {
                roll.clips[slot].as_ref().map(|_| roll.clip_label(slot))
            }),
            steps: std::array::from_fn(|slot| {
                roll.clips[slot].as_ref().map_or(1, |clip| clip.steps)
            }),
            selected: roll.selected,
            empty_hint: "Click to make one",
        }
    }

    /// `position` is the playing clip's (step, steps), as it's sounding.
    fn chords(
        track: &ChordTrackState,
        playing: Option<usize>,
        position: Option<(usize, usize)>,
    ) -> Self {
        Self {
            labels: std::array::from_fn(|slot| {
                track.clips[slot].as_ref().map(|_| track.clip_label(slot))
            }),
            steps: std::array::from_fn(|slot| match position {
                Some((_, steps)) if playing == Some(slot) => steps as u32,
                _ => 1,
            }),
            selected: track.selected,
            empty_hint: "Click to choose its chords",
        }
    }
}

/// A lane's 8 clip slots, then ▶ (launch the selected clip) and ■ (stop
/// the lane). Clicking only selects, so choosing a clip to edit never
/// changes what's heard; double-click or ▶ launches.
#[allow(clippy::too_many_arguments)]
fn clip_strip(
    ui: &mut egui::Ui,
    index: usize,
    track: &StripSlots,
    color: Color32,
    playing: Option<usize>,
    queued: Option<Queued>,
    phase: Option<Phase>,
    beat_on: bool,
) -> Option<(usize, ClipInput)> {
    let mut input = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for slot in 0..MAX_CLIPS {
            let clip = track.labels[slot].as_ref();
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(11.0, 14.0), egui::Sense::click());
            let painter = ui.painter();
            let is_playing = playing == Some(slot);
            let is_queued = queued == Some(Queued::Clip(slot as u8));
            let stopping = is_playing && queued == Some(Queued::Stop);
            match clip {
                Some(_) => {
                    let lit = if is_queued || stopping {
                        beat_on != stopping
                    } else {
                        is_playing
                    };
                    let fill = if lit {
                        color
                    } else {
                        color.gamma_multiply(0.3)
                    };
                    painter.rect_filled(rect, 2.0, fill);
                    if is_playing && let Some(Phase::At(step)) = phase {
                        let fraction = (step + 1) as f32 / track.steps[slot].max(1) as f32;
                        let bar = egui::Rect::from_min_size(
                            rect.left_bottom() - egui::vec2(0.0, 2.0),
                            egui::vec2(rect.width() * fraction.min(1.0), 2.0),
                        );
                        painter.rect_filled(bar, 0.0, Color32::WHITE.gamma_multiply(0.8));
                    }
                }
                None => {
                    painter.rect_stroke(
                        rect.shrink(0.5),
                        2.0,
                        Stroke::new(1.0_f32, BORDER),
                        egui::StrokeKind::Inside,
                    );
                    if response.hovered() {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "+",
                            egui::FontId::proportional(11.0),
                            SECONDARY,
                        );
                    }
                }
            }
            if slot == track.selected || response.hovered() {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{}", slot + 1),
                    egui::FontId::monospace(8.0),
                    if clip.is_some() { BG } else { SECONDARY },
                );
            }
            if slot == track.selected {
                painter.rect_stroke(
                    rect.expand(1.0),
                    2.5,
                    Stroke::new(1.5_f32, TEXT),
                    egui::StrokeKind::Outside,
                );
            }
            let hover = match clip {
                Some(label) => format!(
                    "Clip {}: {label}. Double-click to play it from the next bar",
                    slot + 1,
                ),
                None => format!("Clip {}: empty. {}", slot + 1, track.empty_hint),
            };
            let response = response.on_hover_text(hover);
            if response.double_clicked() && clip.is_some() {
                input = Some((index, ClipInput::Launch(slot)));
            } else if response.clicked() {
                input = Some((
                    index,
                    if clip.is_some() {
                        ClipInput::Select(slot)
                    } else {
                        ClipInput::Create(slot)
                    },
                ));
            }
            if clip.is_some() {
                response.context_menu(|ui| {
                    if ui.button("Rename").clicked() {
                        input = Some((index, ClipInput::Rename(slot)));
                        ui.close();
                    }
                    if ui.button("Delete clip").clicked() {
                        input = Some((index, ClipInput::Delete(slot)));
                        ui.close();
                    }
                });
            }
        }
        ui.add_space(2.0);
        // Painted, not buttons, so the strip fits its column.
        let small = |ui: &mut egui::Ui, glyph: &str, enabled: bool, hover: &str| {
            let sense = if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), sense);
            let fill = if response.hovered() && enabled {
                BORDER
            } else {
                INPUT
            };
            ui.painter().rect_filled(rect, 2.0, fill);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                egui::FontId::proportional(9.0),
                if enabled { TEXT } else { HINT },
            );
            response.on_hover_text(hover).clicked()
        };
        if small(
            ui,
            "▶",
            track.labels[track.selected].is_some(),
            "Play the selected clip from the next bar",
        ) {
            input = Some((index, ClipInput::Launch(track.selected)));
        }
        if small(ui, "■", true, "Stop on the next bar") {
            input = Some((index, ClipInput::Stop));
        }
    });
    input
}

/// A sample choice, from a track's menu or the browser.
#[derive(Clone, Debug, PartialEq)]
enum SamplePick {
    None,
    /// A file in the library.
    File(PathBuf),
    /// A sample already in the project, by name.
    Project(String),
    /// Open the browser aimed at this track.
    Browse,
}

/// What a browser double-click or drop assigns to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleTarget {
    Rhythm(usize),
    Roll(usize),
    Chords(usize),
}

/// What every sample menu lists this frame.
struct SampleMenuItems {
    /// Samples in the project: (name, label).
    project: Vec<(String, String)>,
    /// Samples tracks use whose audio couldn't be found.
    missing: Vec<String>,
    /// The sample being auditioned, if one still is.
    auditioning: Option<SamplePick>,
}

/// What the person did in a sample menu.
#[derive(Default)]
struct SampleMenuOutcome {
    pick: Option<SamplePick>,
    /// ▶ or ■ was clicked on this entry.
    audition: Option<SamplePick>,
    open: bool,
}

/// A track's sample menu: None, the samples already in the project (each
/// with a ▶ to listen without closing the menu), and Browse… to find a new
/// one in the library. `current` is the chosen sample's name and `label`
/// how it's shown.
fn sample_menu(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    current: Option<&str>,
    label: Option<&str>,
    items: &SampleMenuItems,
) -> SampleMenuOutcome {
    let missing = current.is_some_and(|name| items.missing.iter().any(|m| m == name));
    let selected_text = match label {
        None => RichText::new("None").size(12.0),
        Some(label) if missing => RichText::new(format!("{label} (missing)"))
            .size(12.0)
            .color(PLAYHEAD),
        Some(label) => RichText::new(label).size(12.0),
    };
    let mut outcome = SampleMenuOutcome::default();
    let response = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .width(width)
        .truncate()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "None").clicked() {
                outcome.pick = Some(SamplePick::None);
                ui.close();
            }
            if !items.project.is_empty() {
                ui.separator();
                ui.label(RichText::new("In this project").color(SECONDARY).size(11.0));
                for (name, text) in &items.project {
                    let pick = SamplePick::Project(name.clone());
                    ui.horizontal(|ui| {
                        let playing = items.auditioning.as_ref() == Some(&pick);
                        if ui
                            .small_button(if playing { "■" } else { "▶" })
                            .on_hover_text(if playing { "Stop" } else { "Listen" })
                            .clicked()
                        {
                            outcome.audition = Some(pick.clone());
                        }
                        if ui
                            .selectable_label(current == Some(name.as_str()), text)
                            .clicked()
                        {
                            outcome.pick = Some(pick);
                            ui.close();
                        }
                    });
                }
            }
            ui.separator();
            if ui.selectable_label(false, "Browse…").clicked() {
                outcome.pick = Some(SamplePick::Browse);
                ui.close();
            }
        });
    outcome.open = response.inner.is_some();
    outcome
}

/// Something done in the sample browser, applied once it's drawn.
enum BrowserAction {
    Listen(PathBuf),
    Use(PathBuf),
    Remove(usize),
    Refresh,
}

/// A file's name without its extension.
fn file_label(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A folder's subfolders (collapsed) and files. File names drop the prefix
/// every file in the folder shares, so a pack's long names stay readable.
fn browser_folder_body(
    ui: &mut egui::Ui,
    folder: &library::Folder,
    selected: &Option<PathBuf>,
    playing: &Option<SamplePick>,
    action: &mut Option<BrowserAction>,
) {
    for sub in &folder.folders {
        egui::CollapsingHeader::new(&sub.name)
            .id_salt(&sub.path)
            .default_open(false)
            .show(ui, |ui| {
                browser_folder_body(ui, sub, selected, playing, action);
            });
    }
    let names: Vec<String> = folder.files.iter().map(|path| file_label(path)).collect();
    let labels = folder_labels(&folder.path, names);
    for (path, label) in folder.files.iter().zip(labels) {
        browser_file(ui, path, &label, None, selected, playing, action);
    }
}

/// One file in the browser: click to listen, double-click to use, drag
/// onto a track or roll.
fn browser_file(
    ui: &mut egui::Ui,
    path: &Path,
    label: &str,
    folder: Option<&str>,
    selected: &Option<PathBuf>,
    playing: &Option<SamplePick>,
    action: &mut Option<BrowserAction>,
) {
    let is_playing = matches!(playing, Some(SamplePick::File(p)) if p == path);
    let is_selected = selected.as_deref() == Some(path);
    let mut text =
        RichText::new(format!("{} {label}", if is_playing { "♪" } else { " " })).size(12.0);
    if is_playing {
        text = text.color(TEXT);
    }
    let response = ui
        .add(egui::Button::selectable(is_selected, text).truncate())
        .interact(egui::Sense::click_and_drag());
    let response = match folder {
        Some(folder) => response.on_hover_text(format!("{label}\nin {folder}")),
        None => response.on_hover_text(label),
    };
    if response.drag_started() {
        response.dnd_set_drag_payload(path.to_path_buf());
    }
    if response.dragged() {
        // Show what is being dragged beside the pointer.
        if let Some(pointer) = ui.ctx().pointer_interact_pos() {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("sample_drag"),
            ));
            let galley =
                painter.layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), TEXT);
            let rect = egui::Rect::from_min_size(pointer + egui::vec2(12.0, 4.0), galley.size())
                .expand(4.0);
            painter.rect_filled(rect, 4.0, INPUT);
            painter.galley(rect.min + egui::vec2(4.0, 4.0), galley, TEXT);
        }
    }
    if response.double_clicked() {
        *action = Some(BrowserAction::Use(path.to_path_buf()));
    } else if response.clicked() {
        *action = Some(BrowserAction::Listen(path.to_path_buf()));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Rhythm,
    Rolls,
    Chords,
    /// The clip grid, for playing live.
    Perform,
}

/// Something that must wait for the unsaved-changes question.
#[derive(Clone)]
enum PendingAction {
    New,
    Open(PathBuf),
    Quit,
}

#[derive(Clone, PartialEq)]
struct TakeEntry {
    path: PathBuf,
    name: String,
    seconds: f32,
    recorded: String,
    may_have_gaps: bool,
}

#[derive(Clone)]
struct RecoveryPrompt {
    path: PathBuf,
    project: Project,
    project_dir: Option<PathBuf>,
}

// ------------------------------------------------------------------ app

struct MononymApp {
    engine: Option<Engine>,
    launchpad: Launchpad,
    keyboard: Keyboard,
    metronome: MetronomeSettings,
    sounds: sound_recorder::SoundRecorder,
    /// How wide everything after the project's name in the top bar was.
    top_bar_controls: f32,
    /// The level is being dragged; it's saved once the drag ends.
    metronome_unsaved: bool,
    keyboard_settings: KeyboardSettings,
    /// The roll, layout and tuning the engine last got for the keyboard.
    keyboard_sent: Option<(Option<usize>, KeyLayout, Tuning)>,
    /// The last take of notes recorded from the keyboard, which can be
    /// removed again.
    note_take: Option<NoteTake>,
    /// Whether that take is still going, or waiting for its clip.
    recording_notes: bool,
    next_take_id: u16,
    status: Option<String>,
    /// The status text seen last frame, and when it first appeared.
    status_seen: Option<String>,
    status_since: Option<Instant>,
    device_lost_handled: bool,
    playing: bool,
    bpm: f64,
    tuning: Tuning,
    rolls: Vec<RollTrackState>,
    chords: Vec<ChordTrackState>,
    /// The ready-made sequence being listened to.
    listening: Option<chords::Listening>,
    /// The person's own chord sequences.
    sequences: sequences::SavedSequences,
    /// (track, slot, place in the list): a sequence waiting for the user's
    /// OK, because it would replace chords of their own.
    confirm_sequence: Option<(usize, usize, usize)>,
    current_step: [Option<usize>; MAX_TRACKS],
    drag: Option<Drag>,

    /// The person's sample folders, kept in the app settings.
    library: library::LibrarySettings,
    /// Each library folder as last scanned; `None` while it can't be read.
    library_trees: Vec<Option<library::Folder>>,
    browser_search: String,
    /// The file last clicked in the browser.
    browser_selected: Option<PathBuf>,
    /// Decoded browser files, so listening twice doesn't decode twice.
    decoded: HashMap<PathBuf, Arc<SampleData>>,
    /// The roll a browser double-click goes to, in the Rolls view.
    selected_roll: Option<usize>,
    /// The track a dragged sample is over (last frame, and this one).
    drop_hover: Option<SampleTarget>,
    drop_hover_next: Option<SampleTarget>,
    /// Short labels for samples picked from the library, by name.
    short_labels: HashMap<String, String>,
    registry: SampleRegistry,
    /// The sample being auditioned and when it will have finished.
    audition: Option<(SamplePick, Instant)>,
    /// Whether a sample menu was open last frame; closing them all stops
    /// the audition.
    sample_menu_open: bool,
    rhythm_state: Arc<RhythmShared>,
    roll_state: Arc<RollShared>,
    scroll_accum: f32,
    /// A drag across the step strip, painting hits on or off.
    step_paint: Option<StepPaint>,

    rhythm: Vec<EuclidTrackState>,
    rhythm_ticks_per_step: u16,
    view: View,
    selected_track: Option<usize>,
    renaming: Option<usize>,
    /// Scene names; scene n is clip slot n on every track.
    scene_names: [Option<String>; MAX_CLIPS],
    /// The clip or scene being renamed, and the text typed so far.
    rename: Option<(RenameTarget, String)>,
    /// Focus the rename box on its first frame.
    rename_focus: bool,
    /// A scene waiting for "Replace with what's playing?".
    confirm_scene_save: Option<usize>,
    /// A clip delete waiting for the user's OK because scenes use it:
    /// (track, slot).
    confirm_clip_delete: Option<(Lane, usize)>,
    delete_armed: Option<usize>,

    // Project state
    config_dir: PathBuf,
    project_path: Option<PathBuf>,
    saved_project: Project,
    recent: Vec<PathBuf>,
    last_autosave: Instant,
    pending_action: Option<PendingAction>,
    recovery_prompt: Option<RecoveryPrompt>,
    closing: bool,
    lanes_height: f32,
    lanes_height_override: Option<f32>,

    // Recording and master output
    master_db: f32,
    armed: bool,
    capture: Option<Take>,
    recording_started: Option<Instant>,
    takes_open: bool,
    takes: Vec<TakeEntry>,
    playing_take: Option<PathBuf>,
    playing_take_data: Option<Arc<mononym_engine::SampleData>>,
    meter: Option<Arc<mononym_engine::PeakMeter>>,
    meter_hold: [f32; 2],
    meter_hold_at: [Instant; 2],
    take_names: Vec<(String, String)>,
    renaming_take: Option<usize>,
    delete_take_armed: Option<usize>,
    delete_prompt: Option<PendingAction>,
    egui_ctx: egui::Context,
    quit_deadline: Option<Instant>,
    take_loading: Option<(
        PathBuf,
        std::sync::mpsc::Receiver<Result<mononym_engine::SampleData, String>>,
    )>,
}

impl MononymApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx);

        let mut app = Self {
            engine: None,
            launchpad: Launchpad::default(),
            keyboard: Keyboard::default(),
            metronome: MetronomeSettings::default(),
            sounds: Default::default(),
            top_bar_controls: 0.0,
            metronome_unsaved: false,
            keyboard_settings: KeyboardSettings::default(),
            keyboard_sent: None,
            note_take: None,
            recording_notes: false,
            next_take_id: 1,
            status: None,
            status_seen: None,
            status_since: None,
            device_lost_handled: false,
            playing: false,
            bpm: 120.0,
            tuning: Tuning::default(),
            rolls: vec![
                RollTrackState::new("Roll 1", 0, Waveform::Sine, 2),
                RollTrackState::new("Roll 2", 1, Waveform::Triangle, 1),
            ],
            chords: vec![ChordTrackState::from_project(
                &project::ChordTrack::default(),
            )],
            listening: None,
            sequences: sequences::SavedSequences::default(),
            confirm_sequence: None,
            current_step: [None; MAX_TRACKS],
            drag: None,
            library: library::LibrarySettings::default(),
            library_trees: Vec::new(),
            browser_search: String::new(),
            browser_selected: None,
            decoded: HashMap::new(),
            selected_roll: Some(0),
            drop_hover: None,
            drop_hover_next: None,
            short_labels: HashMap::new(),
            registry: SampleRegistry::default(),
            audition: None,
            sample_menu_open: false,
            rhythm_state: Arc::new(RhythmShared::default()),
            roll_state: Arc::new(RollShared::default()),
            scroll_accum: 0.0,
            step_paint: None,
            rhythm: vec![
                EuclidTrackState::new(0),
                EuclidTrackState::new(1),
                EuclidTrackState::new(2),
            ],
            rhythm_ticks_per_step: mononym_engine::DEFAULT_RHYTHM_TICKS_PER_STEP,
            view: View::Rhythm,
            selected_track: Some(0),
            renaming: None,
            scene_names: Default::default(),
            rename: None,
            rename_focus: false,
            confirm_scene_save: None,
            confirm_clip_delete: None,
            delete_armed: None,
            config_dir: config_dir(),
            project_path: None,
            saved_project: Project::default(),
            recent: Vec::new(),
            last_autosave: Instant::now(),
            pending_action: None,
            recovery_prompt: None,
            closing: false,
            lanes_height: 200.0,
            lanes_height_override: None,
            master_db: 0.0,
            armed: false,
            capture: None,
            recording_started: None,
            takes_open: false,
            takes: Vec::new(),
            playing_take: None,
            playing_take_data: None,
            meter: None,
            meter_hold: [0.0; 2],
            meter_hold_at: [Instant::now(); 2],
            take_names: Vec::new(),
            renaming_take: None,
            delete_take_armed: None,
            delete_prompt: None,
            egui_ctx: cc.egui_ctx.clone(),
            quit_deadline: None,
            take_loading: None,
        };
        // Recover takes a crash left in the Untitled folder.
        if let Some(message) = recover_parts(&app.recordings_dir()).pop() {
            app.status = Some(message);
        }
        app.recent = load_recent(&app.config_dir);
        app.library = library::LibrarySettings::load(&app.config_dir);
        app.rescan_library();
        app.keyboard_settings = KeyboardSettings::load(&app.config_dir);
        app.metronome = MetronomeSettings::load(&app.config_dir);
        let (sequences, message) = sequences::SavedSequences::load(&app.config_dir);
        app.sequences = sequences;
        if message.is_some() {
            app.status = message;
        }
        app.saved_project = app.to_project();
        let recovery = app.config_dir.join(project::RECOVERY_FILE);
        if let Some(project) = project::read_recovery(&recovery) {
            app.recovery_prompt = Some(RecoveryPrompt {
                path: recovery,
                project,
                project_dir: None,
            });
        }

        match Engine::start() {
            Ok(mut engine) => {
                if let Err(err) = engine
                    .set_tempo(app.bpm)
                    .and_then(|()| engine.set_tuning(&app.tuning.system.clone()))
                {
                    app.status = Some(engine_error_message(&err));
                }
                app.meter = Some(engine.meter());
                app.rhythm_state = engine.rhythm_state();
                app.roll_state = engine.roll_state();
                app.engine = Some(engine);
                app.push_all_rolls();
                app.push_rhythm_all();
                app.push_metronome();
            }
            Err(err) => app.status = Some(engine_error_message(&err)),
        }
        app
    }

    // ---------------------------------------------------------- transport

    fn toggle_playing(&mut self) {
        self.playing = !self.playing;
        if self.playing {
            self.stop_take();
        } else {
            // Stopping playback closes the take after its tail.
            self.stop_recording();
        }
        // Playing while armed starts the take first, so the first block of
        // audio is never missed.
        if self.playing && self.armed {
            self.start_recording();
        }
        let playing = self.playing;
        if let Some(engine) = &mut self.engine {
            let result = if playing {
                engine.play()
            } else {
                engine.stop()
            };
            if let Err(err) = result {
                self.status = Some(engine_error_message(&err));
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            self.file_menu(ui);
            ui.add_space(4.0);
            ui.label(bold("Mononym", 19.0));
            // The name gives way to the controls, so they never run into
            // each other. Room for the recording time is kept even when it
            // isn't shown, so Play stays put when a recording starts.
            let title = self.project_title();
            let recording = self.recording_started.is_some() || self.armed;
            let reserved = self.top_bar_controls
                + if recording { 0.0 } else { 44.0 }
                + if self.is_dirty() { 0.0 } else { 18.0 };
            let width = (ui.max_rect().right() - ui.cursor().left() - reserved).clamp(40.0, 170.0);
            let galley = one_line(ui, &format!("· {title}"), 13.0, SECONDARY, width);
            ui.label(galley).on_hover_text(title);
            let controls_left = ui.cursor().left();
            if self.is_dirty() {
                // Painted, because the bundled font has no ● glyph.
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, SECONDARY);
                response.on_hover_text("Unsaved changes");
            }
            ui.add_space(10.0);

            let pill = egui::Button::new(
                RichText::new(if self.playing { "Stop" } else { "Play" })
                    .size(13.0)
                    .color(BG),
            )
            .fill(Color32::from_rgb(0xE8, 0xE4, 0xD8))
            .corner_radius(14.0)
            .min_size(egui::vec2(52.0, 24.0));
            if ui.add(pill).on_hover_text("Space").clicked() {
                self.toggle_playing();
            }
            ui.add_space(4.0);
            self.record_controls(ui);
            self.meter_controls(ui);

            ui.add_space(10.0);
            self.metronome_button(ui);
            if number_field(
                ui,
                egui::DragValue::new(&mut self.bpm)
                    .range(20.0..=300.0)
                    .speed(1.0)
                    .suffix(" BPM"),
            )
            .on_hover_text("Tempo")
            .changed()
                && let Some(engine) = &mut self.engine
                && let Err(err) = engine.set_tempo(self.bpm)
            {
                self.status = Some(engine_error_message(&err));
            }

            ui.add_space(10.0);
            ui.label(RichText::new("Tuning").color(SECONDARY).size(13.0));
            let mut tuning_changed = false;
            egui::ComboBox::from_id_salt("tuning")
                .selected_text(self.tuning.label())
                .width(96.0)
                .show_ui(ui, |ui| {
                    if self.tuning.builtin.is_none() {
                        // A tuning from the open project's file.
                        let _ = ui.selectable_label(true, self.tuning.label());
                    }
                    for kind in TuningKind::ALL {
                        if ui
                            .selectable_label(self.tuning.builtin == Some(kind), kind.label())
                            .clicked()
                            && self.tuning.builtin != Some(kind)
                        {
                            self.tuning = Tuning::builtin(kind);
                            tuning_changed = true;
                        }
                    }
                });
            if tuning_changed {
                self.send_tuning();
            }

            // Centre the Rhythm | Rolls switch in the bar.
            let switch_width = 260.0;
            let target = ui.max_rect().center().x - switch_width / 2.0;
            let current = ui.cursor().left();
            let gap = (target - current).max(8.0);
            ui.add_space(gap);
            ui.selectable_value(&mut self.view, View::Rhythm, "Rhythm");
            ui.selectable_value(&mut self.view, View::Rolls, "Rolls");
            ui.selectable_value(&mut self.view, View::Chords, "Chords");
            ui.selectable_value(&mut self.view, View::Perform, "Perform");
            let controls = ui.cursor().left() - controls_left - gap + 8.0;

            let right = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(VERSION).color(HINT).monospace().size(10.0))
                    .on_hover_text(BUILD);
                ui.add_space(6.0);
                let open = self.library.open;
                if ui
                    .selectable_label(open, "Samples")
                    .on_hover_text(if open {
                        "Hide the sample browser"
                    } else {
                        "Show the sample browser"
                    })
                    .clicked()
                {
                    self.set_browser_open(!open);
                }
                ui.max_rect().right() - ui.min_rect().left()
            });
            self.top_bar_controls = controls + right.inner + 8.0;
        });
    }

    /// Turns the metronome on and off; right-click sets its level.
    fn metronome_button(&mut self, ui: &mut egui::Ui) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
        let on = self.metronome.on;
        let beat = (on && self.playing).then(|| self.engine_tick() / u64::from(PPQ));
        if on || response.hovered() {
            let fill = if on {
                ui.visuals().selection.bg_fill
            } else {
                INPUT
            };
            ui.painter().rect_filled(rect, 3.0, fill);
        }
        metronome::paint_icon(
            ui.painter(),
            rect.center(),
            metronome::lean(beat),
            if on { TEXT } else { SECONDARY },
        );
        let mut changed = false;
        if response.clicked() {
            self.metronome.on = !on;
            self.metronome_unsaved = true;
            changed = true;
        }
        egui::Popup::context_menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Metronome level");
                    if velocity_bar(ui, &mut self.metronome.level, SECONDARY) {
                        self.metronome_unsaved = true;
                        changed = true;
                    }
                });
            });
        response.on_hover_text(if on {
            "Turn the metronome off. Right-click for its level."
        } else {
            "Turn the metronome on. It isn’t recorded. Right-click for its level."
        });
        if changed {
            self.push_metronome();
        }
        if self.metronome_unsaved && !ui.input(|input| input.pointer.any_down()) {
            self.metronome_unsaved = false;
            if self.metronome.save(&self.config_dir).is_err() {
                self.status = Some(
                    "Couldn’t save the metronome setting. It works until you quit; check your disk isn’t full."
                        .to_string(),
                );
            }
        }
    }

    fn push_metronome(&mut self) {
        let MetronomeSettings { on, level } = self.metronome;
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_metronome(on, level)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// The roll a MIDI keyboard plays: the selected one.
    fn keyboard_roll(&self) -> Option<usize> {
        let selected = self.selected_roll.unwrap_or(0);
        (selected < self.rolls.len()).then_some(selected)
    }

    /// Which roll the MIDI keyboard plays, and how its keys map onto the
    /// tuning.
    fn keyboard_menu(&mut self, ui: &mut egui::Ui) {
        let Some(roll) = self.keyboard_roll() else {
            return;
        };
        let color = track_color(self.rolls[roll].colour);
        let label = RichText::new(format!(
            "Keyboard: Roll {} · {}",
            roll + 1,
            self.keyboard_settings.keys.label()
        ))
        .color(color);
        let mut chosen = self.keyboard_settings.keys;
        ui.menu_button(label, |ui| {
            ui.label(RichText::new("Keys").color(SECONDARY));
            for layout in KeyLayout::ALL {
                if ui
                    .selectable_label(chosen == layout, layout.label())
                    .on_hover_text(layout.hint())
                    .clicked()
                {
                    chosen = layout;
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text("Your MIDI keyboard plays this roll. Click another roll to play that one.");
        self.set_key_layout(chosen);
    }

    fn set_key_layout(&mut self, layout: KeyLayout) {
        if layout == self.keyboard_settings.keys {
            return;
        }
        self.keyboard_settings.keys = layout;
        if let Err(err) = self.keyboard_settings.save(&self.config_dir) {
            self.status = Some(format!(
                "Couldn’t save the keyboard setting: {err}. It will go back to how it was next time Mononym opens."
            ));
        }
    }

    /// The Record notes button of a roll, and Remove last take once there is
    /// one to remove.
    fn note_take_controls(&mut self, ui: &mut egui::Ui, track: usize) {
        let mine = self
            .note_take
            .as_ref()
            .filter(|take| usize::from(take.target.track) == track);
        let recording = mine.is_some() && self.recording_notes;
        let removable = mine.is_some_and(|take| !take.is_empty());
        let mut toggle = false;
        if recording || self.keyboard.is_connected() {
            let state = mine
                .zip(self.engine.as_ref())
                .and_then(|(take, engine)| engine.take_state().state(take.target.id));
            let waiting = recording && state != Some(TakeState::Recording);
            let (label, hint) = match (recording, waiting) {
                (false, _) => (
                    "Record notes",
                    "What you play on the keyboard goes into this clip",
                ),
                (true, true) if !self.playing => ("Press Play", "Recording begins with the music"),
                (true, true) => ("Waiting for bar", "Recording begins when this clip starts"),
                (true, false) => ("Recording", "Click to stop recording notes"),
            };
            let filled = recording && !waiting;
            let button = egui::Button::new(RichText::new(label).size(12.0).color(if filled {
                BG
            } else if recording {
                RECORD
            } else {
                TEXT
            }))
            .fill(if filled { RECORD } else { INPUT })
            .min_size(egui::vec2(108.0, 20.0));
            ui.separator();
            toggle = ui.add(button).on_hover_text(hint).clicked();
        }
        let remove = removable
            && ui
                .button(RichText::new("Remove last take").size(12.0))
                .on_hover_text("Takes out the notes you just recorded")
                .clicked();
        if toggle {
            if recording {
                self.stop_recording_notes();
            } else {
                self.start_recording_notes(track);
            }
        }
        if remove {
            self.remove_note_take();
        }
    }

    /// Records the keyboard into a roll's selected clip, from when it plays.
    fn start_recording_notes(&mut self, track: usize) {
        self.stop_recording_notes();
        let slot = self.rolls[track].selected;
        if self.rolls[track].clip().is_none() {
            self.rolls[track].clips[slot] = Some(RollClipState::default());
            self.push_roll_clip(track, slot);
        }
        // The keys have to play this roll to be recorded into it.
        self.selected_roll = Some(track);
        // Already playing, with nothing else queued, it carries on.
        let (playing, queued) = self.roll_lane_state(track);
        if playing != Some(slot) || queued.is_some() {
            self.perform(PerformAction::LaunchClip {
                lane: Lane::Roll(track),
                slot,
            });
        }
        let target = TakeTarget {
            id: self.next_take_id,
            track: track as u8,
            slot: slot as u8,
        };
        let Some(engine) = &mut self.engine else {
            return;
        };
        match engine.record_notes(Some(target)) {
            Ok(()) => {
                self.next_take_id = self.next_take_id.wrapping_add(1).max(1);
                self.note_take = Some(NoteTake::new(target));
                self.recording_notes = true;
            }
            Err(err) => self.status = Some(engine_error_message(&err)),
        }
    }

    /// Notes already played still arrive after this.
    fn stop_recording_notes(&mut self) {
        if !std::mem::take(&mut self.recording_notes) {
            return;
        }
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.record_notes(None)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Puts the notes that have been recorded into their clip, and notices
    /// when the take has ended by itself.
    fn collect_recorded_notes(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        // Read first: once it says Off, every note of the take has been sent.
        let state = self
            .note_take
            .as_ref()
            .and_then(|take| engine.take_state().state(take.target.id));
        let mut changed = None;
        let mut full = false;
        while let Some(recorded) = engine.recorded_note() {
            let target = recorded.target;
            let Some(take) = self.note_take.as_mut().filter(|take| take.target == target) else {
                continue;
            };
            let place = (usize::from(target.track), usize::from(target.slot));
            let clip = self
                .rolls
                .get_mut(place.0)
                .and_then(|roll| roll.clips.get_mut(place.1))
                .and_then(Option::as_mut);
            if let Some(clip) = clip {
                if take.add(&mut clip.notes, recorded.note) {
                    changed = Some(place);
                } else {
                    full = true;
                }
            }
        }
        if let Some((track, slot)) = changed {
            // A note being dragged is known by its place in the list, which
            // may have changed.
            self.drag = None;
            self.push_roll_clip(track, slot);
        }
        if full {
            self.status = Some(format!(
                "This clip is full ({MAX_NOTES} notes). Remove some notes to record more."
            ));
        }
        if state == Some(TakeState::Off) {
            self.recording_notes = false;
        }
    }

    fn remove_note_take(&mut self) {
        let Some(take) = &mut self.note_take else {
            return;
        };
        let (track, slot) = (
            usize::from(take.target.track),
            usize::from(take.target.slot),
        );
        if let Some(clip) = self
            .rolls
            .get_mut(track)
            .and_then(|roll| roll.clips.get_mut(slot))
            .and_then(Option::as_mut)
        {
            take.remove(&mut clip.notes);
            self.drag = None;
            self.push_roll_clip(track, slot);
        }
    }

    /// Finds MIDI keyboards, and tells the engine what they play whenever
    /// that changes. The key presses themselves don't come through here.
    fn drive_keyboard(&mut self, ctx: &egui::Context) {
        let roll = self.keyboard_roll();
        let Some(engine) = &mut self.engine else {
            return;
        };
        let layout = self.keyboard_settings.keys;
        let tuning = &self.tuning;
        let sent = matches!(&self.keyboard_sent, Some((to, keys, in_tuning))
            if *to == roll && *keys == layout && in_tuning == tuning);
        // If the queue is full, the next frame tries again.
        if !sent && engine.set_keyboard(roll, layout.map(tuning)).is_ok() {
            self.keyboard_sent = Some((roll, layout, tuning.clone()));
        }
        self.keyboard.scan(ctx, &engine.key_sender());
    }

    // ---------------------------------------------------------- rolls

    /// Sends the selected clip of a roll (the one the editor changes).
    fn push_roll(&mut self, track: usize) {
        if let Some(slot) = self.rolls.get(track).map(|roll| roll.selected) {
            self.push_roll_clip(track, slot);
        }
    }

    fn push_roll_clip(&mut self, track: usize, slot: usize) {
        let Some(notes) = self
            .rolls
            .get(track)
            .and_then(|roll| roll.clips.get(slot))
            .map(|clip| clip.as_ref().map(RollClipState::engine_notes))
        else {
            return;
        };
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_roll_clip(track, slot, notes)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Sends every roll's and chord track's mix: level, mute and solo.
    fn push_roll_mix(&mut self) {
        let mut mix = [RollMix::default(); MAX_TRACKS];
        for (entry, roll) in mix.iter_mut().zip(&self.rolls) {
            *entry = roll.mix();
        }
        for (index, track) in self.chords.iter().enumerate() {
            mix[chord_lane(index)] = track.mix();
        }
        // Rolls that don't exist are silent, so they never count as soloed.
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_roll_mix(mix)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Pressing on a roll selects it, and a sample dropped on it becomes its voice.
    fn roll_selection(&mut self, ui: &egui::Ui, track: usize, response: &egui::Response) {
        let color = track_color(self.rolls[track].colour);
        let rect = response.rect;
        if response.contains_pointer() && ui.input(|input| input.pointer.any_pressed()) {
            self.selected_roll = Some(track);
        }
        if response.dnd_hover_payload::<PathBuf>().is_some() {
            self.drop_hover_next = Some(SampleTarget::Roll(track));
            ui.painter().rect_stroke(
                rect.expand(3.0),
                6.0,
                Stroke::new(1.5_f32, color),
                egui::StrokeKind::Outside,
            );
        }
        if let Some(path) = response.dnd_release_payload::<PathBuf>() {
            self.selected_roll = Some(track);
            self.assign_sample(SampleTarget::Roll(track), SamplePick::File((*path).clone()));
        }
    }

    /// Sends every roll's and chord track's clips, voice and mix, and starts
    /// each one's launched clip (lanes nothing uses stop).
    fn push_all_rolls(&mut self) {
        for track in 0..MAX_TRACKS {
            for slot in 0..MAX_CLIPS {
                if track < self.rolls.len() {
                    self.push_roll_clip(track, slot);
                } else if let Some(engine) = &mut self.engine {
                    let _ = engine.set_roll_clip(track, slot, None);
                }
            }
            if track < self.rolls.len() {
                self.push_voice(track);
            }
            let launched = self.rolls.get(track).and_then(|roll| roll.launched);
            if let Some(engine) = &mut self.engine {
                let result = match launched {
                    Some(slot) => engine.launch_roll_clip(track, slot),
                    None => engine.stop_roll(track),
                };
                if let Err(err) = result {
                    self.status = Some(engine_error_message(&err));
                }
            }
        }
        self.push_all_chords();
        self.push_roll_mix();
    }

    /// Sends every roll's voice again, after a sample became playable or
    /// went away.
    fn push_all_voices(&mut self) {
        for index in 0..self.chords.len() {
            self.push_chord_voice(index);
        }
        for track in 0..self.rolls.len() {
            self.push_voice(track);
        }
    }

    fn push_voice(&mut self, track: usize) {
        let Some(voice) = self.rolls.get(track).map(|roll| roll.voice(&self.registry)) else {
            return;
        };
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_track_voice(track, voice)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    fn send_tuning(&mut self) {
        let tuning = self.tuning.system.clone();
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_tuning(&tuning)
        {
            self.status = Some(engine_error_message(&err));
        }
        self.push_chord_clips();
    }

    fn roll_controls(&mut self, ui: &mut egui::Ui, track: usize) {
        let color = track_color(self.rolls[track].colour);
        let selected = self.selected_roll == Some(track);
        let beat_on = self.beat_on();
        let mut clip_input = None;
        let mut mix_changed = false;
        ui.horizontal(|ui| {
            // The selected roll is where a browser double-click goes.
            let mut name = RichText::new(format!("Roll {}", track + 1))
                .color(color)
                .strong();
            if selected {
                name = name.background_color(color.gamma_multiply(0.2));
            }
            ui.label(name).on_hover_text(if selected {
                "Selected"
            } else {
                "Click to select"
            });
            let (playing, queued) = self.roll_lane_state(track);
            let phase = self.current_step[track].map(|step| Phase::At(step as _));
            clip_input = clip_strip(
                ui,
                track,
                &StripSlots::roll(&self.rolls[track]),
                color,
                playing,
                queued,
                phase,
                beat_on,
            );
            ui.separator();
            let roll = &mut self.rolls[track];
            mix_changed = mix_controls(
                ui,
                &mut roll.level,
                &mut roll.muted,
                &mut roll.soloed,
                color,
            );
            self.note_take_controls(ui, track);
        });
        ui.horizontal(|ui| {
            ui.label("Voice");
            let mut changed = false;
            let roll = &mut self.rolls[track];
            egui::ComboBox::from_id_salt(("voice", track))
                .selected_text(if roll.sampled {
                    "Sample"
                } else {
                    roll.waveform.label()
                })
                .truncate()
                .show_ui(ui, |ui| {
                    for waveform in Waveform::ALL {
                        let chosen = !roll.sampled && roll.waveform == waveform;
                        if ui.selectable_label(chosen, waveform.label()).clicked() {
                            roll.waveform = waveform;
                            roll.sampled = false;
                            changed = true;
                        }
                    }
                    ui.separator();
                    if ui.selectable_label(roll.sampled, "Sample").clicked() && !roll.sampled {
                        roll.sampled = true;
                        changed = true;
                    }
                });
            if self.rolls[track].sampled {
                changed |= self.roll_sample_controls(ui, track);
            }
            if changed {
                self.push_voice(track);
            }
            ui.separator();
            ui.label("Steps");
            let steps_changed = match self.rolls[track].clip_mut() {
                Some(clip) => number_field(
                    ui,
                    egui::DragValue::new(&mut clip.steps).range(1..=MAX_STEPS as u32),
                )
                .changed(),
                None => {
                    ui.label(RichText::new("–").color(HINT));
                    false
                }
            };
            if steps_changed {
                // Notes past the end are kept (hidden and silent), so
                // shrinking and growing back again loses nothing.
                self.push_roll(track);
            }
            ui.label("New note length");
            number_field(
                ui,
                egui::DragValue::new(&mut self.rolls[track].note_length).range(1..=16),
            );
        });
        if mix_changed {
            self.push_roll_mix();
        }
        if let Some((track, input)) = clip_input {
            self.selected_roll = Some(track);
            self.roll_clip_input(track, input);
        }
    }

    /// The sample menu and root note of a sampled roll. Returns whether
    /// the voice changed.
    fn roll_sample_controls(&mut self, ui: &mut egui::Ui, track: usize) -> bool {
        let menu_items = self.sample_menu_items();
        let current = self.rolls[track].sample.clone();
        let label = current.as_deref().map(|name| self.sample_label(name));
        let outcome = sample_menu(
            ui,
            ("roll_sample", track),
            120.0,
            current.as_deref(),
            label.as_deref(),
            &menu_items,
        );
        self.sample_menu_open |= outcome.open;
        if let Some(choice) = outcome.audition {
            self.toggle_audition(choice);
        }
        if let Some(choice) = outcome.pick {
            self.assign_sample(SampleTarget::Roll(track), choice);
        }
        let mut changed = false;
        ui.label("Root");
        let root = &mut self.rolls[track].root_note;
        changed |= number_field(
            ui,
            egui::DragValue::new(root)
                .range(project::ROOT_NOTE_RANGE)
                .speed(0.1)
                .custom_formatter(|value, _| note_name(value as u8))
                .custom_parser(|text| parse_note_name(text).map(f64::from)),
        )
        .on_hover_text("The note the sample plays at its own speed")
        .changed();
        changed
    }

    fn roll_range(&self) -> (i32, i32) {
        let len = self.tuning.system.len().max(1) as i32;
        let mut min_degree = 0;
        let mut max_degree = len - 1;
        for note in self
            .rolls
            .iter()
            .flat_map(|roll| roll.clips.iter().flatten())
            .flat_map(|clip| clip.notes.iter())
        {
            {
                min_degree = min_degree.min(note.degree as i32);
                max_degree = max_degree.max(note.degree as i32);
            }
        }
        (
            min_degree.div_euclid(len) * len,
            (max_degree.div_euclid(len) + 1) * len,
        )
    }

    fn roll_band(&mut self, ui: &mut egui::Ui, track: usize, low: i32, high: i32, cell_width: f32) {
        if self.rolls[track].clip().is_none() {
            let slot = self.rolls[track].selected;
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Clip {} is empty.", slot + 1)).color(SECONDARY));
                if ui.button("+ New clip").clicked() {
                    self.roll_clip_input(track, ClipInput::Create(slot));
                }
            });
            return;
        }
        let tuning = self.tuning.system.clone();
        let len = tuning.len().max(1) as i32;
        let scale = self.tuning.scale;
        let rows = (high - low) as usize;
        let steps = self.rolls[track].steps() as usize;
        let color = track_color(self.rolls[track].colour);
        let height = rows as f32 * ROW_HEIGHT;
        let width = KEY_WIDTH + steps as f32 * cell_width;
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        painter.rect_filled(rect, 6.0, BG);
        for row in 0..rows {
            let degree = high - 1 - row as i32;
            let row_rect = egui::Rect::from_min_size(
                egui::pos2(rect.left(), rect.top() + row as f32 * ROW_HEIGHT),
                egui::vec2(width, ROW_HEIGHT),
            );
            let fill = if degree.rem_euclid(len) == 0 {
                BORDER
            } else if let Some(scale) = scale {
                // Rows outside the scale are dimmed, but still usable.
                if scale.contains(degree, tuning.len()) {
                    RAISED
                } else {
                    BG
                }
            } else if row % 2 == 0 {
                BG
            } else {
                PANEL
            };
            painter.rect_filled(row_rect, 0.0, fill);
            painter.hline(
                row_rect.x_range(),
                row_rect.top(),
                Stroke::new(1.0_f32, PANEL),
            );
            if degree.rem_euclid(len) == 0 {
                let pitch = TuningSystem::only(tuning.pitch(degree)).pitch(0);
                painter.text(
                    egui::pos2(rect.left() + 6.0, row_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    format!("{:.0} Hz", pitch.hz()),
                    egui::FontId::monospace(8.0),
                    SECONDARY,
                );
                painter.text(
                    egui::pos2(rect.left() + KEY_WIDTH - 6.0, row_rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    format!("{degree:+}"),
                    egui::FontId::monospace(9.0),
                    SECONDARY,
                );
            }
        }

        for step in (0..steps).step_by(4) {
            let x = rect.left() + KEY_WIDTH + step as f32 * cell_width;
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(1.0_f32, BORDER),
            );
        }

        if let Some(step) = self.current_step[track] {
            let x = rect.left() + KEY_WIDTH + step as f32 * cell_width;
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    egui::vec2(cell_width, height),
                ),
                0.0,
                PLAYHEAD.gamma_multiply(0.16),
            );
        }

        // Pointer position in steps (with fractions) and in degrees, also
        // outside the grid, so a drag past the edge keeps working.
        let to_steps = |pos: egui::Pos2| (pos.x - rect.left() - KEY_WIDTH) / cell_width;
        let row_degree =
            |pos: egui::Pos2| high - 1 - ((pos.y - rect.top()) / ROW_HEIGHT).floor() as i32;
        let in_grid = |pos: egui::Pos2| {
            rect.contains(pos) && pos.x >= rect.left() + KEY_WIDTH && row_degree(pos) >= low
        };
        let grip_under = |notes: &[NoteEvent], pos: egui::Pos2| {
            if !in_grid(pos) {
                return None;
            }
            let degree = row_degree(pos) as i16;
            roll_edit::grip_at(notes, degree, to_steps(pos), cell_width)
                .filter(|&(index, _)| (notes[index].start as usize) < steps)
        };

        // The note being edited on this roll, or else the one under the
        // pointer, and which part of it.
        let editing = match self.drag {
            Some(Drag {
                track: drag_track,
                mode: DragMode::Edit { index, grip, .. },
            }) if drag_track == track => Some((index, grip)),
            _ => None,
        };
        let shift = ui.input(|input| input.modifiers.shift);
        let hovered = if self.drag.is_none() && !shift {
            response
                .hover_pos()
                .and_then(|pos| grip_under(self.rolls[track].notes(), pos))
        } else {
            None
        };
        let focus = editing.or(hovered);
        match (focus, editing.is_some()) {
            (Some((_, roll_edit::Grip::Start | roll_edit::Grip::End)), _) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            (Some((_, roll_edit::Grip::Body)), true) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            (Some((_, roll_edit::Grip::Body)), false) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            (None, _) => {}
        }

        for (index, note) in self.rolls[track]
            .notes()
            .iter()
            .enumerate()
            .filter(|(_, note)| (note.start as usize) < steps)
        {
            let row = (high - 1 - note.degree as i32) as usize;
            if row >= rows {
                continue;
            }
            let end = note.end().min(steps) as f32;
            let note_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.left() + KEY_WIDTH + note.start as f32 * cell_width + 1.0,
                    rect.top() + row as f32 * ROW_HEIGHT + 1.0,
                ),
                egui::vec2(
                    (end - note.start as f32) * cell_width - 2.0,
                    ROW_HEIGHT - 2.0,
                ),
            );
            let focused = focus.filter(|&(focus_index, _)| focus_index == index);
            let fill = color.gamma_multiply(0.45 + 0.55 * note.gain());
            painter.rect_filled(note_rect, 2.0, fill);
            if focused.is_some() {
                painter.rect_stroke(
                    note_rect,
                    2.0,
                    Stroke::new(1.0_f32, TEXT),
                    egui::StrokeKind::Inside,
                );
            }
            // Edge handles: always a faint one at the end, and both edges on
            // the note under the pointer, the grabbed one brightest.
            let handle_width = roll_edit::HANDLE_POINTS
                .min(note_rect.width() / 3.0)
                .max(2.0);
            let handle = |left: f32, alpha: u8| {
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(left, note_rect.top()),
                        egui::vec2(handle_width, note_rect.height()),
                    ),
                    1.0,
                    Color32::from_white_alpha(alpha),
                );
            };
            let alpha = |edge: roll_edit::Grip| match focused {
                Some((_, grip)) if grip == edge => 170,
                Some(_) => 70,
                None => 0,
            };
            if focused.is_some() {
                handle(note_rect.left(), alpha(roll_edit::Grip::Start));
            }
            handle(
                note_rect.right() - handle_width,
                alpha(roll_edit::Grip::End).max(50),
            );
            // While an edge is dragged, say how long the note is.
            if let Some((_, roll_edit::Grip::Start | roll_edit::Grip::End)) =
                editing.filter(|&(edit_index, _)| edit_index == index)
            {
                let length = note.length;
                painter.text(
                    egui::pos2(note_rect.right() + 5.0, note_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    format!("{length} {}", if length == 1 { "step" } else { "steps" }),
                    egui::FontId::monospace(10.0),
                    TEXT,
                );
            }
        }

        let cell = |pos: egui::Pos2| -> Option<(usize, i16)> {
            if pos.x < rect.left() + KEY_WIDTH {
                return None;
            }
            let step = ((pos.x - rect.left() - KEY_WIDTH) / cell_width).floor() as usize;
            let row = ((pos.y - rect.top()) / ROW_HEIGHT).floor() as usize;
            if step < steps && row < rows {
                Some((step, (high - 1 - row as i32) as i16))
            } else {
                None
            }
        };

        if response.drag_started()
            && let Some(origin) = ui
                .input(|input| input.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos())
        {
            let mode = if shift {
                cell(origin).map(|_| DragMode::Erase)
            } else if let Some((index, grip)) = grip_under(self.rolls[track].notes(), origin) {
                Some(DragMode::Edit {
                    index,
                    grip,
                    original: self.rolls[track].notes()[index],
                    anchor_steps: to_steps(origin),
                    anchor_degree: row_degree(origin),
                })
            } else if let Some((step, degree)) = cell(origin) {
                // Painting: a one-step note where the drag began, whose end
                // then follows the pointer like a resize, so one drag makes
                // one long note.
                let note = NoteEvent::new(step, 1, degree, 100);
                self.rolls[track].notes_mut().push(note);
                self.push_roll(track);
                Some(DragMode::Edit {
                    index: self.rolls[track].notes().len() - 1,
                    grip: roll_edit::Grip::End,
                    original: note,
                    // Half a step in, so the end covers the cell under the
                    // pointer rather than waiting for its middle.
                    anchor_steps: step as f32 + 0.5,
                    anchor_degree: i32::from(degree),
                })
            } else {
                None
            };
            self.drag = mode.map(|mode| Drag { track, mode });
        }
        if response.drag_stopped() {
            self.drag = None;
        }
        if response.dragged()
            && let Some(drag) = self.drag
            && drag.track == track
            && let Some(pos) = response.interact_pointer_pos()
        {
            let notes = self.rolls[track].notes_mut();
            let changed = match (drag.mode, cell(pos)) {
                (DragMode::Erase, Some((step, degree))) => {
                    let before = notes.len();
                    notes.retain(|note| !(note.degree == degree && note.contains(step)));
                    notes.len() != before
                }
                (
                    DragMode::Edit {
                        index,
                        grip,
                        original,
                        anchor_steps,
                        anchor_degree,
                    },
                    _,
                ) => {
                    // Keep a moved note on the rows the roll shows.
                    let target = (i32::from(original.degree) + row_degree(pos) - anchor_degree)
                        .clamp(low, high - 1);
                    let edited = roll_edit::drag(
                        notes,
                        index,
                        original,
                        grip,
                        to_steps(pos) - anchor_steps,
                        target - i32::from(original.degree),
                        steps,
                    );
                    match (edited, notes.get_mut(index)) {
                        (Some(edited), Some(note)) if *note != edited => {
                            *note = edited;
                            true
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if changed {
                self.push_roll(track);
            }
        }
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some((step, degree)) = cell(pos)
        {
            let length = self.rolls[track].note_length as usize;
            let notes = self.rolls[track].notes_mut();
            if let Some(index) = notes
                .iter()
                .position(|note| note.degree == degree && note.contains(step))
            {
                notes.remove(index);
            } else if notes.len() >= MAX_NOTES {
                self.status = Some(format!(
                    "This clip is full ({MAX_NOTES} notes). Remove some notes to add more."
                ));
                return;
            } else {
                notes.push(NoteEvent::new(step, length, degree, 100));
            }
            self.push_roll(track);
        }
    }

    /// The scale: which seven of the tuning's notes to play. Its button
    /// opens a ring with a dot for every note. Beside it, while a MIDI
    /// keyboard is plugged in, is how its keys play the tuning.
    fn scale_controls(&mut self, ui: &mut egui::Ui) {
        let Some(scale) = self.tuning.scale else {
            return;
        };
        let mut chosen = scale;
        let mut layout = self.keyboard_settings.keys;
        ui.horizontal(|ui| {
            let config = egui::containers::menu::MenuConfig::new()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            egui::containers::menu::MenuButton::new("Scale")
                .config(config)
                .ui(ui, |ui| {
                    chosen = scale_ring(ui, &self.tuning, scale);
                    let major = Scale::nearest_major(&self.tuning.system);
                    ui.vertical_centered(|ui| {
                        let hint = RichText::new("Click a dot and the nearest note moves to it");
                        ui.label(hint.color(SECONDARY).size(12.0));
                        let button = egui::Button::new("Back to nearest major");
                        if ui.add_enabled(major != Some(scale), button).clicked()
                            && let Some(major) = major
                        {
                            chosen = major;
                        }
                    });
                });
            let steps: Vec<String> = scale.degrees().iter().map(u16::to_string).collect();
            ui.label(
                RichText::new(steps.join(" "))
                    .monospace()
                    .size(12.0)
                    .color(SECONDARY),
            )
            .on_hover_text("The steps of the tuning in your scale. Other rows are dimmed.");
            if self.keyboard.is_connected() {
                ui.separator();
                ui.label("Keyboard keys");
                for choice in KeyLayout::ALL {
                    ui.selectable_value(&mut layout, choice, choice.label())
                        .on_hover_text(choice.hint());
                }
            }
        });
        self.set_key_layout(layout);
        if chosen != scale {
            self.tuning.scale = Some(chosen);
            // Someone choosing notes wants the keys to play them.
            if self.keyboard.is_connected() {
                self.set_key_layout(KeyLayout::Scale);
            }
        }
    }

    fn rolls_view(&mut self, ui: &mut egui::Ui) {
        self.scale_controls(ui);
        ui.add_space(4.0);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (low, high) = self.roll_range();
                let max_steps = self
                    .rolls
                    .iter()
                    .map(RollTrackState::steps)
                    .max()
                    .unwrap_or(16);
                let cell_width =
                    ((ui.available_width() - KEY_WIDTH) / max_steps as f32).clamp(8.0, 36.0);
                for track in 0..self.rolls.len() {
                    let response = ui
                        .scope(|ui| {
                            self.roll_controls(ui, track);
                            self.roll_band(ui, track, low, high, cell_width);
                        })
                        .response;
                    self.roll_selection(ui, track, &response);
                    ui.add_space(10.0);
                }
            });

        ui.add_space(8.0);
        ui.label(
            RichText::new(self.tuning.info())
                .color(SECONDARY)
                .size(12.0),
        );
    }

    // ---------------------------------------------------------- samples

    /// Names of the samples tracks refer to.
    fn samples_in_use(&self) -> Vec<String> {
        let mut used: Vec<String> = self
            .rhythm
            .iter()
            .filter_map(|track| track.sample.clone())
            .chain(self.rolls.iter().filter_map(|roll| roll.sample.clone()))
            .chain(self.chords.iter().filter_map(|track| track.sample.clone()))
            .collect();
        used.sort();
        used.dedup();
        used
    }

    /// Samples tracks use whose audio couldn't be found.
    fn missing_samples(&self) -> Vec<String> {
        self.samples_in_use()
            .into_iter()
            .filter(|name| self.registry.is_missing(name))
            .collect()
    }

    /// Registers a sample picked from the library and hands it to the
    /// engine. Returns the name tracks should use.
    fn register_sample(&mut self, data: Arc<SampleData>) -> Option<String> {
        // The folder it came from, shown as its bank.
        let bank = data
            .source
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        let in_use = self.samples_in_use();
        let Some((registered, freed)) = self.registry.register(data, bank, &in_use) else {
            self.status = Some(
                "Couldn’t add the sample: the project already uses as many samples as Mononym can hold. Remove one from a track and try again."
                    .to_string(),
            );
            return None;
        };
        if let Some(engine) = &mut self.engine {
            for id in freed {
                let _ = engine.set_sample(id, None);
            }
            if let Some((id, data)) = registered.upload
                && let Err(err) = engine.set_sample(id, Some(data))
            {
                self.status = Some(engine_error_message(&err));
            }
        }
        Some(registered.name)
    }

    /// What the sample menus list this frame.
    fn sample_menu_items(&self) -> SampleMenuItems {
        let project = self
            .registry
            .entries()
            .iter()
            .filter(|entry| entry.data.is_some())
            .map(|entry| (entry.name.clone(), entry.name.clone()))
            .collect();
        SampleMenuItems {
            project,
            missing: self.missing_samples(),
            auditioning: self.auditioning(),
        }
    }

    /// The sample being auditioned, if it is still playing.
    fn auditioning(&self) -> Option<SamplePick> {
        self.audition
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(pick, _)| pick.clone())
    }

    /// Turns a choice into the sample name a track should use, registering
    /// a library file on first use. `None` if nothing should change (the
    /// reason, if any, is in the status bar).
    fn resolve_pick(&mut self, choice: SamplePick) -> Option<Option<String>> {
        match choice {
            SamplePick::None => Some(None),
            SamplePick::Project(name) => Some(Some(name)),
            SamplePick::File(path) => {
                let name = self
                    .decode(&path)
                    .and_then(|data| self.register_sample(data))?;
                if let Some(label) = self.browser_label(&path) {
                    self.short_labels.insert(name.clone(), label);
                }
                Some(Some(name))
            }
            SamplePick::Browse => None,
        }
    }

    /// Gives a Rhythm track or a roll a sample. A roll that gets one starts
    /// playing it. Browse… opens the browser aimed at the track instead.
    fn assign_sample(&mut self, target: SampleTarget, choice: SamplePick) {
        if choice == SamplePick::Browse {
            self.select_target(target);
            self.set_browser_open(true);
            return;
        }
        let Some(name) = self.resolve_pick(choice) else {
            return;
        };
        match target {
            SampleTarget::Rhythm(index) => {
                if let Some(track) = self.rhythm.get_mut(index) {
                    track.sample = name;
                    self.push_rhythm();
                }
            }
            SampleTarget::Roll(index) => {
                if let Some(roll) = self.rolls.get_mut(index) {
                    roll.sampled |= name.is_some();
                    roll.sample = name;
                    self.push_voice(index);
                }
            }
            SampleTarget::Chords(index) => self.set_chord_sample(index, name),
        }
    }

    fn select_target(&mut self, target: SampleTarget) {
        match target {
            SampleTarget::Rhythm(index) => self.selected_track = Some(index),
            SampleTarget::Roll(index) => self.selected_roll = Some(index),
            // The Chords view aims at its only track.
            SampleTarget::Chords(_) => {}
        }
    }

    /// Where a browser double-click goes: the selected track in the view
    /// on screen.
    fn browser_target(&self) -> Option<SampleTarget> {
        match self.view {
            View::Rhythm | View::Perform => self
                .selected_track
                .filter(|index| *index < self.rhythm.len())
                .map(SampleTarget::Rhythm),
            View::Rolls => self
                .selected_roll
                .filter(|index| *index < self.rolls.len())
                .map(SampleTarget::Roll),
            View::Chords => (!self.chords.is_empty()).then_some(SampleTarget::Chords(0)),
        }
    }

    fn target_name(&self, target: SampleTarget) -> (String, Color32) {
        match target {
            SampleTarget::Rhythm(index) => self
                .rhythm
                .get(index)
                .map(|track| (track.name.clone(), track_color(track.colour)))
                .unwrap_or_default(),
            SampleTarget::Roll(index) => self
                .rolls
                .get(index)
                .map(|roll| (roll.name.clone(), track_color(roll.colour)))
                .unwrap_or_default(),
            SampleTarget::Chords(index) => self
                .chords
                .get(index)
                .map(|track| (track.name.clone(), track_color(track.colour)))
                .unwrap_or_default(),
        }
    }

    // ---------------------------------------------------------- library

    fn set_browser_open(&mut self, open: bool) {
        if open && self.library_trees.len() != self.library.folders.len() {
            self.rescan_library();
        }
        self.library.open = open;
        self.save_library();
    }

    fn save_library(&mut self) {
        if self.library.save(&self.config_dir).is_err() {
            self.status = Some(
                "Couldn’t save your sample folders, so they may be gone next time. Check there’s free space on your disk."
                    .to_string(),
            );
        }
    }

    fn rescan_library(&mut self) {
        self.library_trees = self
            .library
            .folders
            .iter()
            .map(|folder| library::scan(folder))
            .collect();
    }

    fn add_library_folder(&mut self, folder: PathBuf) -> bool {
        if !self.library.add(folder) {
            return false;
        }
        self.rescan_library();
        self.save_library();
        true
    }

    fn choose_library_folder(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Add a sample folder")
            .pick_folder()
        {
            self.add_library_folder(folder);
        }
    }

    fn remove_library_folder(&mut self, index: usize) {
        if index < self.library.folders.len() {
            self.library.folders.remove(index);
            self.rescan_library();
            self.save_library();
        }
    }

    /// The sample browser: the library's folders as a tree, a search box,
    /// click to listen, double-click or drag onto a track to use.
    fn sample_browser(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Samples").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Add folder…").clicked() {
                    self.choose_library_folder();
                }
                if self.auditioning().is_some()
                    && ui
                        .small_button("■")
                        .on_hover_text("Stop listening")
                        .clicked()
                {
                    self.stop_audition();
                }
            });
        });
        let record = egui::Button::new("Record a sound").min_size(egui::vec2(120.0, 0.0));
        if ui
            .add(record.selected(self.sounds.is_open()))
            .on_hover_text("Make a sample with your microphone")
            .clicked()
        {
            self.open_sound_recorder();
        }
        let hint = match self.browser_target() {
            Some(target) => {
                let (name, color) = self.target_name(target);
                RichText::new(format!("Double-click or drag to use on {name}")).color(color)
            }
            None => RichText::new(match self.view {
                View::Rhythm | View::Perform => {
                    "Select a track, then double-click a sample to use it"
                }
                View::Rolls => "Select a roll, then double-click a sample to use it",
                View::Chords => "This project has no chord track to use a sample on",
            })
            .color(SECONDARY),
        };
        ui.label(hint.size(11.0));
        ui.add(
            egui::TextEdit::singleline(&mut self.browser_search)
                .hint_text("Search")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);

        let mut action: Option<BrowserAction> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.library.folders.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "Add a folder of samples, or drop one on the window. It stays here for every project.",
                        )
                        .color(SECONDARY)
                        .size(12.0),
                    );
                    return;
                }
                let selected = self.browser_selected.clone();
                let playing = self.auditioning();
                if !self.browser_search.trim().is_empty() {
                    let results = library::search(
                        self.library_trees.iter().flatten(),
                        &self.browser_search,
                    );
                    if results.is_empty() {
                        ui.label(RichText::new("No samples match.").color(SECONDARY).size(12.0));
                    }
                    for path in &results {
                        let folder = path
                            .parent()
                            .and_then(Path::file_name)
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let label = file_label(path);
                        browser_file(ui, path, &label, Some(&folder), &selected, &playing, &mut action);
                    }
                    if results.len() == library::MAX_RESULTS {
                        ui.label(
                            RichText::new("Showing the first 200. Add another word to narrow it down.")
                                .color(SECONDARY)
                                .size(11.0),
                        );
                    }
                    return;
                }
                for (index, folder) in self.library.folders.iter().enumerate() {
                    match self.library_trees.get(index).and_then(Option::as_ref) {
                        Some(tree) => {
                            let id = ui.make_persistent_id(("library", folder));
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                id,
                                true,
                            )
                            .show_header(ui, |ui| {
                                ui.label(RichText::new(&tree.name).strong())
                                    .on_hover_text(folder.display().to_string());
                                ui.label(
                                    RichText::new(tree.file_count().to_string())
                                        .color(SECONDARY)
                                        .monospace()
                                        .size(11.0),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Remove from the library (the files stay)")
                                            .clicked()
                                        {
                                            action = Some(BrowserAction::Remove(index));
                                        }
                                    },
                                );
                            })
                            .body(|ui| {
                                browser_folder_body(ui, tree, &selected, &playing, &mut action);
                            });
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} (not found)",
                                        folder
                                            .file_name()
                                            .map(|name| name.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| folder.display().to_string())
                                    ))
                                    .color(PLAYHEAD),
                                )
                                .on_hover_text(format!(
                                    "{} can’t be read. Plug its drive back in, or remove it.",
                                    folder.display()
                                ));
                                if ui.small_button("×").on_hover_text("Remove from the library").clicked() {
                                    action = Some(BrowserAction::Remove(index));
                                }
                            });
                        }
                    }
                }
                ui.add_space(6.0);
                if ui
                    .small_button("Refresh")
                    .on_hover_text("Look for new or moved files")
                    .clicked()
                {
                    action = Some(BrowserAction::Refresh);
                }
            });

        match action {
            Some(BrowserAction::Listen(path)) => {
                self.browser_selected = Some(path.clone());
                self.play_audition(SamplePick::File(path));
            }
            Some(BrowserAction::Use(path)) => {
                self.browser_selected = Some(path.clone());
                match self.browser_target() {
                    Some(target) => self.assign_sample(target, SamplePick::File(path)),
                    None => self.status = Some(
                        match self.view {
                            View::Rhythm | View::Perform => {
                                "Select a track first, then double-click the sample again."
                            }
                            View::Rolls => {
                                "Select a roll first, then double-click the sample again."
                            }
                            View::Chords => {
                                "This project has no chord track. Open Rhythm or Rolls to use this sample."
                            }
                        }
                        .to_string(),
                    ),
                }
            }
            Some(BrowserAction::Remove(index)) => self.remove_library_folder(index),
            Some(BrowserAction::Refresh) => self.rescan_library(),
            None => {}
        }
    }

    /// Starts an audition from the beginning, replacing any other.
    fn play_audition(&mut self, pick: SamplePick) {
        let Some(data) = self.pick_data(&pick) else {
            return;
        };
        let until = Instant::now() + Duration::from_secs_f32(data.seconds().max(0.0));
        // Only one thing is listened to at a time.
        self.listening = None;
        if let Some(engine) = &mut self.engine {
            match engine.preview(data) {
                Ok(()) => self.audition = Some((pick, until)),
                Err(err) => self.status = Some(engine_error_message(&err)),
            }
        }
    }

    /// Decodes a library file, keeping recent ones so listening again is
    /// instant.
    fn decode(&mut self, path: &Path) -> Option<Arc<SampleData>> {
        if let Some(data) = self.decoded.get(path) {
            return Some(Arc::clone(data));
        }
        match mononym_engine::load_sample(path) {
            Ok(data) => {
                if self.decoded.len() >= 64 {
                    self.decoded.clear();
                }
                let data = Arc::new(data);
                self.decoded.insert(path.to_path_buf(), Arc::clone(&data));
                Some(data)
            }
            Err(err) => {
                self.status = Some(format!(
                    "Couldn’t play {}: {err}. Try another file.",
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ));
                None
            }
        }
    }

    fn pick_data(&mut self, pick: &SamplePick) -> Option<Arc<SampleData>> {
        match pick {
            SamplePick::None | SamplePick::Browse => None,
            SamplePick::File(path) => self.decode(path),
            SamplePick::Project(name) => {
                self.registry.get(name).and_then(|entry| entry.data.clone())
            }
        }
    }

    /// Plays a sample from a menu so it can be heard before it's chosen, or
    /// stops it if it's the one already playing.
    fn toggle_audition(&mut self, pick: SamplePick) {
        let playing = self
            .audition
            .as_ref()
            .is_some_and(|(current, until)| *current == pick && Instant::now() < *until);
        if playing {
            self.stop_audition();
            return;
        }
        self.play_audition(pick);
    }

    fn stop_audition(&mut self) {
        if self.audition.take().is_some()
            && let Some(engine) = &mut self.engine
        {
            let _ = engine.stop_preview();
        }
    }

    /// The label for a registered sample in a track's menu: as the browser
    /// shows it (without its pack's shared prefix) if it came from the
    /// library, else its name.
    fn sample_label(&self, name: &str) -> String {
        self.short_labels
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    /// A library file's label as the browser shows it.
    fn browser_label(&self, path: &Path) -> Option<String> {
        let parent = path.parent()?;
        let folder = self
            .library_trees
            .iter()
            .flatten()
            .find_map(|tree| tree.find(parent))?;
        let names: Vec<String> = folder.files.iter().map(|file| file_label(file)).collect();
        let index = folder.files.iter().position(|file| file == path)?;
        folder_labels(parent, names).into_iter().nth(index)
    }

    fn handle_dropped(&mut self, paths: Vec<PathBuf>) {
        let mut added = false;
        for path in paths {
            let folder = if path.is_dir() {
                Some(path)
            } else {
                path.parent().map(Path::to_path_buf)
            };
            if let Some(folder) = folder {
                added |= self.add_library_folder(folder);
            }
        }
        if added {
            self.set_browser_open(true);
        }
    }

    // ---------------------------------------------------------- rhythm

    fn rhythm_update(&self) -> RhythmUpdate {
        let mut lanes = [None; MAX_RHYTHM];
        for track in &self.rhythm {
            if let Some(slot) = lanes.get_mut(track.slot) {
                *slot = Some(track.lane_params(&self.registry));
            }
        }
        RhythmUpdate {
            lanes,
            ticks_per_step: self.rhythm_ticks_per_step,
        }
    }

    /// Sends every lane's sound and mix, and each lane's selected clip (the
    /// only one an edit can have changed).
    fn push_rhythm(&mut self) {
        let update = self.rhythm_update();
        let clips: Vec<(usize, usize, Option<Clip>)> = self
            .rhythm
            .iter()
            .map(|track| (track.slot, track.selected, track.clip().map(engine_clip)))
            .collect();
        let Some(engine) = &mut self.engine else {
            return;
        };
        let result = engine.set_rhythm(update).and_then(|()| {
            clips
                .into_iter()
                .try_for_each(|(lane, slot, clip)| engine.set_clip(lane, slot, clip))
        });
        if let Err(err) = result {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Sends everything: lanes, every clip, and what each lane plays. Used
    /// when the engine starts, a project opens or a lane is added.
    fn push_rhythm_all(&mut self) {
        let update = self.rhythm_update();
        let lanes: Vec<(usize, [Option<Cycle>; MAX_CLIPS], Option<usize>)> = self
            .rhythm
            .iter()
            .map(|track| (track.slot, track.clips, track.launched))
            .collect();
        let Some(engine) = &mut self.engine else {
            return;
        };
        let result = engine.set_rhythm(update).and_then(|()| {
            lanes.into_iter().try_for_each(|(lane, clips, launched)| {
                for (slot, clip) in clips.iter().enumerate() {
                    engine.set_clip(lane, slot, clip.map(engine_clip))?;
                }
                match launched {
                    Some(slot) => engine.launch_clip(lane, slot),
                    None => engine.stop_lane(lane),
                }
            })
        });
        if let Err(err) = result {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Whether every track is stopped in this scene.
    fn scene_is_empty(&self, scene: usize) -> bool {
        let rhythm = self.rhythm.iter().map(|track| track.scene_pick(scene));
        let rolls = self.rolls.iter().map(|roll| roll.scene_pick(scene));
        let chords = self.chords.iter().map(|track| track.scene_pick(scene));
        rhythm.chain(rolls).chain(chords).all(|pick| pick.is_none())
    }

    fn perform(&mut self, action: PerformAction) {
        let result = match action {
            PerformAction::LaunchClip {
                lane: Lane::Roll(track),
                slot,
            } => {
                let Some(roll) = self.rolls.get_mut(track) else {
                    return;
                };
                if roll.clips.get(slot).is_none_or(Option::is_none) {
                    return;
                }
                roll.launched = Some(slot);
                self.engine
                    .as_mut()
                    .map(|engine| engine.launch_roll_clip(track, slot))
            }
            PerformAction::StopLane(Lane::Roll(track)) => {
                let Some(roll) = self.rolls.get_mut(track) else {
                    return;
                };
                roll.launched = None;
                self.engine.as_mut().map(|engine| engine.stop_roll(track))
            }
            PerformAction::LaunchClip {
                lane: Lane::Chords(index),
                slot,
            } => {
                let Some(track) = self.chords.get_mut(index) else {
                    return;
                };
                if track.clips.get(slot).is_none_or(Option::is_none) {
                    return;
                }
                track.launched = Some(slot);
                self.engine
                    .as_mut()
                    .map(|engine| engine.launch_roll_clip(chord_lane(index), slot))
            }
            PerformAction::StopLane(Lane::Chords(index)) => {
                let Some(track) = self.chords.get_mut(index) else {
                    return;
                };
                track.launched = None;
                self.engine
                    .as_mut()
                    .map(|engine| engine.stop_roll(chord_lane(index)))
            }
            PerformAction::LaunchClip {
                lane: Lane::Rhythm(lane),
                slot,
            } => {
                let Some(track) = self.rhythm.get_mut(lane) else {
                    return;
                };
                if track.clips.get(slot).copied().flatten().is_none() {
                    return;
                }
                track.launched = Some(slot);
                let lane = track.slot;
                self.engine
                    .as_mut()
                    .map(|engine| engine.launch_clip(lane, slot))
            }
            PerformAction::StopLane(Lane::Rhythm(lane)) => {
                let Some(track) = self.rhythm.get_mut(lane) else {
                    return;
                };
                track.launched = None;
                let lane = track.slot;
                self.engine.as_mut().map(|engine| engine.stop_lane(lane))
            }
            PerformAction::StopAll => {
                for track in &mut self.rhythm {
                    track.launched = None;
                }
                for roll in &mut self.rolls {
                    roll.launched = None;
                }
                for track in &mut self.chords {
                    track.launched = None;
                }
                self.engine.as_mut().map(|engine| engine.stop_all_clips())
            }
            PerformAction::LaunchScene(scene) => {
                // An empty scene does nothing, however it's launched, so a
                // stray key can't stop everything. Stop all is for that.
                if scene >= MAX_CLIPS || self.scene_is_empty(scene) {
                    return;
                }
                let mut picks = [None; MAX_RHYTHM];
                for track in &mut self.rhythm {
                    let pick = track.scene_pick(scene);
                    track.launched = pick;
                    if let Some(slot) = pick {
                        track.selected = slot;
                    }
                    if let Some(entry) = picks.get_mut(track.slot) {
                        *entry = pick;
                    }
                }
                let mut roll_picks = [None; MAX_TRACKS];
                for (roll, entry) in self.rolls.iter_mut().zip(roll_picks.iter_mut()) {
                    let pick = roll.scene_pick(scene);
                    roll.launched = pick;
                    if let Some(slot) = pick {
                        roll.selected = slot;
                    }
                    *entry = pick;
                }
                for (index, track) in self.chords.iter_mut().enumerate() {
                    let pick = track.scene_pick(scene);
                    track.launched = pick;
                    if let Some(slot) = pick {
                        track.selected = slot;
                    }
                    roll_picks[chord_lane(index)] = pick;
                }
                self.engine
                    .as_mut()
                    .map(|engine| engine.launch_scene(picks, roll_picks))
            }
        };
        if let Some(Err(err)) = result {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Every Perform column, in the same order, as the Launchpad needs it.
    fn launchpad_board(&self) -> (Vec<Lane>, Board) {
        let mut order = Vec::new();
        let mut lanes = Vec::new();
        let mut add = |lane, colour, (playing, queued), picks| {
            order.push(lane);
            lanes.push(BoardLane {
                color: track_color(colour),
                playing,
                queued,
                picks,
            });
        };
        for (index, track) in self.rhythm.iter().enumerate() {
            add(
                Lane::Rhythm(index),
                track.colour,
                self.lane_state(index),
                std::array::from_fn(|scene| track.scene_pick(scene)),
            );
        }
        for (index, roll) in self.rolls.iter().enumerate() {
            add(
                Lane::Roll(index),
                roll.colour,
                self.roll_lane_state(index),
                std::array::from_fn(|scene| roll.scene_pick(scene)),
            );
        }
        for (index, track) in self.chords.iter().enumerate() {
            add(
                Lane::Chords(index),
                track.colour,
                self.chord_lane_state(index),
                std::array::from_fn(|scene| track.scene_pick(scene)),
            );
        }
        let board = Board {
            lanes,
            playing: self.playing,
            blink_on: self.beat_on(),
        };
        (order, board)
    }

    /// The lit half of the blink for clips waiting for the next bar.
    fn beat_on(&self) -> bool {
        !self.playing || (self.engine_tick() / PPQ as u64) % 2 == 0
    }

    /// Acts on the Launchpad's presses and updates its lights. It works in
    /// every view, unlike the number keys.
    fn drive_launchpad(&mut self, ctx: &egui::Context) {
        self.launchpad.scan(ctx);
        for (button, down) in self.launchpad.presses() {
            let (order, board) = self.launchpad_board();
            let action = match self.launchpad.press(button, down, &board) {
                Some(launchpad::Command::Launch { lane, slot }) => PerformAction::LaunchClip {
                    lane: order[lane],
                    slot,
                },
                Some(launchpad::Command::StopLane(lane)) => PerformAction::StopLane(order[lane]),
                Some(launchpad::Command::StopAll) => PerformAction::StopAll,
                Some(launchpad::Command::LaunchScene(scene)) => PerformAction::LaunchScene(scene),
                Some(launchpad::Command::PlayStop) => {
                    self.toggle_playing();
                    continue;
                }
                None => continue,
            };
            self.perform(action);
        }
        let (_, board) = self.launchpad_board();
        self.launchpad.show(&board);
    }

    /// The clip slot a roll is playing (as the engine reports it while
    /// playing) and what happens on the next bar.
    fn roll_lane_state(&self, track: usize) -> (Option<usize>, Option<Queued>) {
        if self.playing {
            let view = self.roll_state.roll(track);
            return (view.playing.map(usize::from), view.queued);
        }
        (self.rolls.get(track).and_then(|roll| roll.launched), None)
    }

    /// What was done to a roll's clip strip (or its cell in the Perform
    /// grid).
    fn roll_clip_input(&mut self, track: usize, input: ClipInput) {
        let Some(roll) = self.rolls.get_mut(track) else {
            return;
        };
        match input {
            ClipInput::Select(slot) => roll.selected = slot,
            ClipInput::Create(slot) => {
                // A copy of the playing clip, or an empty 16-step one.
                let source = roll
                    .launched
                    .filter(|playing| roll.clips[*playing].is_some());
                let copy = source
                    .and_then(|playing| roll.clips[playing].clone())
                    .unwrap_or_default();
                let taken: Vec<&str> = roll
                    .clip_names
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .collect();
                let name = copy_name(source.and_then(|playing| roll.clip_name(playing)), &taken);
                roll.clips[slot] = Some(copy);
                roll.clip_names[slot] = name;
                roll.selected = slot;
                self.push_roll_clip(track, slot);
            }
            ClipInput::Rename(slot) => {
                let current = roll.clip_name(slot).unwrap_or_default().to_string();
                self.start_rename(
                    RenameTarget::Clip {
                        lane: Lane::Roll(track),
                        slot,
                    },
                    current,
                );
            }
            ClipInput::Launch(slot) => {
                roll.selected = slot;
                self.perform(PerformAction::LaunchClip {
                    lane: Lane::Roll(track),
                    slot,
                });
            }
            ClipInput::Stop => self.perform(PerformAction::StopLane(Lane::Roll(track))),
            ClipInput::Delete(slot) => {
                if !roll.scenes_using(slot).is_empty() {
                    self.confirm_clip_delete = Some((Lane::Roll(track), slot));
                    return;
                }
                self.delete_lane_clip(Lane::Roll(track), slot);
            }
        }
    }

    /// The clip slot a lane is playing (as the engine reports it while
    /// playing) and what happens on the next bar.
    fn lane_state(&self, index: usize) -> (Option<usize>, Option<Queued>) {
        let track = &self.rhythm[index];
        if self.playing
            && let Some(view) = self.rhythm_state.slot(track.slot)
        {
            return (view.playing.map(usize::from), view.queued);
        }
        (track.launched, None)
    }

    /// What a lane is playing, as the engine last reported it, and where it
    /// is; `None` for a silent lane. While stopped, or before the engine has
    /// seen the lane, the UI's own launched clip from the start.
    fn track_now(&self, index: usize) -> Option<(Cycle, Phase)> {
        let track = &self.rhythm[index];
        if self.playing
            && let Some(view) = self.rhythm_state.slot(track.slot)
        {
            view.playing?;
            return Some((Cycle::of_view(&view), view.phase));
        }
        let cycle = track.clips.get(track.launched?).copied().flatten()?;
        let start = if cycle.offset == 0 {
            Phase::At(0)
        } else {
            Phase::Waiting(cycle.offset - 1)
        };
        Some((cycle, start))
    }

    /// The UI's latest version of the clip a lane is playing, edits
    /// included, for working out when they land.
    fn playing_target(&self, index: usize) -> Option<Cycle> {
        let (playing, _) = self.lane_state(index);
        self.rhythm[index].clips.get(playing?).copied().flatten()
    }

    fn engine_tick(&self) -> u64 {
        self.engine
            .as_ref()
            .map_or(0, |engine| engine.current_tick())
    }

    fn clip_input(&mut self, index: usize, input: ClipInput) {
        let Some(track) = self.rhythm.get_mut(index) else {
            return;
        };
        match input {
            ClipInput::Select(slot) => track.selected = slot,
            ClipInput::Create(slot) => {
                let source = track
                    .launched
                    .filter(|playing| track.clips[*playing].is_some());
                let copy = source
                    .and_then(|playing| track.clips[playing])
                    .map_or(DEFAULT_CYCLE, Cycle::copied);
                let taken: Vec<&str> = track
                    .clip_names
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .collect();
                let name = copy_name(source.and_then(|playing| track.clip_name(playing)), &taken);
                track.clips[slot] = Some(copy);
                track.clip_names[slot] = name;
                track.selected = slot;
                self.push_rhythm();
            }
            ClipInput::Rename(slot) => {
                let current = track.clip_name(slot).unwrap_or_default().to_string();
                self.start_rename(
                    RenameTarget::Clip {
                        lane: Lane::Rhythm(index),
                        slot,
                    },
                    current,
                );
            }
            ClipInput::Launch(slot) => {
                track.selected = slot;
                self.perform(PerformAction::LaunchClip {
                    lane: Lane::Rhythm(index),
                    slot,
                });
            }
            ClipInput::Stop => self.perform(PerformAction::StopLane(Lane::Rhythm(index))),
            ClipInput::Delete(slot) => {
                if !track.scenes_using(slot).is_empty() {
                    self.confirm_clip_delete = Some((Lane::Rhythm(index), slot));
                    return;
                }
                self.delete_lane_clip(Lane::Rhythm(index), slot);
            }
        }
    }

    /// What a Perform cell or clip strip did, on whichever kind of lane.
    fn lane_clip_input(&mut self, lane: Lane, input: ClipInput) {
        match lane {
            Lane::Rhythm(index) => self.clip_input(index, input),
            Lane::Roll(track) => self.roll_clip_input(track, input),
            Lane::Chords(index) => self.chord_clip_input(index, input),
        }
    }

    /// The lane's column in the Perform grid: Rhythm tracks, then
    /// rolls, then chord tracks.
    fn column_of(&self, lane: Lane) -> usize {
        match lane {
            Lane::Rhythm(index) => index,
            Lane::Roll(track) => self.rhythm.len() + track,
            Lane::Chords(index) => self.rhythm.len() + self.rolls.len() + index,
        }
    }

    fn lane_name(&self, lane: Lane) -> String {
        match lane {
            Lane::Rhythm(index) => self.rhythm.get(index).map(|track| track.name.clone()),
            Lane::Roll(track) => self.rolls.get(track).map(|_| format!("Roll {}", track + 1)),
            Lane::Chords(index) => self.chords.get(index).map(|track| track.name.clone()),
        }
        .unwrap_or_default()
    }

    fn lane_clip_name(&self, lane: Lane, slot: usize) -> Option<String> {
        match lane {
            Lane::Rhythm(index) => self.rhythm.get(index)?.clip_name(slot).map(str::to_string),
            Lane::Roll(track) => self.rolls.get(track)?.clip_name(slot).map(str::to_string),
            Lane::Chords(index) => self.chords.get(index)?.clip_name(slot).map(str::to_string),
        }
    }

    fn lane_clip_names_mut(&mut self, lane: Lane) -> Option<&mut [Option<String>; MAX_CLIPS]> {
        match lane {
            Lane::Rhythm(index) => self
                .rhythm
                .get_mut(index)
                .map(|track| &mut track.clip_names),
            Lane::Roll(track) => self.rolls.get_mut(track).map(|roll| &mut roll.clip_names),
            Lane::Chords(index) => self
                .chords
                .get_mut(index)
                .map(|track| &mut track.clip_names),
        }
    }

    fn lane_scenes_using(&self, lane: Lane, slot: usize) -> Vec<usize> {
        match lane {
            Lane::Rhythm(index) => self.rhythm.get(index).map(|track| track.scenes_using(slot)),
            Lane::Roll(track) => self.rolls.get(track).map(|roll| roll.scenes_using(slot)),
            Lane::Chords(index) => self.chords.get(index).map(|track| track.scenes_using(slot)),
        }
        .unwrap_or_default()
    }

    fn lane_scene_clips_mut(&mut self, lane: Lane) -> Option<&mut [Option<usize>; MAX_CLIPS]> {
        match lane {
            Lane::Rhythm(index) => self
                .rhythm
                .get_mut(index)
                .map(|track| &mut track.scene_clips),
            Lane::Roll(track) => self.rolls.get_mut(track).map(|roll| &mut roll.scene_clips),
            Lane::Chords(index) => self
                .chords
                .get_mut(index)
                .map(|track| &mut track.scene_clips),
        }
    }

    /// Empties a clip slot, in the UI and the engine. Scenes that used it
    /// stop this lane instead.
    fn delete_lane_clip(&mut self, lane: Lane, slot: usize) {
        let index = match lane {
            Lane::Rhythm(index) => index,
            Lane::Roll(track) => {
                if let Some(roll) = self.rolls.get_mut(track) {
                    roll.delete_clip(slot);
                    if self.note_take.as_ref().is_some_and(|take| {
                        usize::from(take.target.track) == track
                            && usize::from(take.target.slot) == slot
                    }) {
                        self.stop_recording_notes();
                        self.note_take = None;
                    }
                    self.push_roll_clip(track, slot);
                }
                return;
            }
            Lane::Chords(index) => {
                self.delete_chord_clip(index, slot);
                return;
            }
        };
        let Some(track) = self.rhythm.get_mut(index) else {
            return;
        };
        track.delete_clip(slot);
        // The editor shows the empty slot, with "+ New", until another is
        // picked.
        let lane = track.slot;
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_clip(lane, slot, None)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    fn global_step(&self) -> u64 {
        if self.playing {
            self.rhythm_state.global_step()
        } else {
            0
        }
    }

    /// Tracks audible right now (mute and solo applied).
    fn audible(&self, index: usize) -> bool {
        // Solo is one group across Rhythm tracks, rolls and chords.
        let any_solo = self.rhythm.iter().any(|track| track.soloed)
            || self.rolls.iter().any(|roll| roll.soloed)
            || self.chords.iter().any(|track| track.soloed);
        let track = &self.rhythm[index];
        !track.muted && (!any_solo || track.soloed)
    }

    /// Names of the audible tracks hitting on the current step.
    fn hits_now(&self) -> Vec<String> {
        if !self.playing {
            return Vec::new();
        }
        (0..self.rhythm.len())
            .filter(|&index| self.audible(index))
            .filter(|&index| match self.track_now(index) {
                Some((cycle, Phase::At(step))) => {
                    cycle.pattern().get(step as usize).copied().unwrap_or(false)
                }
                _ => false,
            })
            .map(|index| self.rhythm[index].name.clone())
            .collect()
    }

    fn rings_panel(&mut self, ui: &mut egui::Ui) {
        let controls_height = 44.0;
        let size = egui::vec2(
            ui.available_width(),
            (ui.available_height() - controls_height).max(120.0),
        );
        let (response, painter) = ui.allocate_painter(size, egui::Sense::click());
        let rect = response.rect;
        let center = rect.center();

        let count = self.rhythm.len().max(1) as f32;
        let max_radius = (rect.width().min(rect.height()) / 2.0 - 28.0).max(60.0);
        // Leave room in the middle for the cycle readout.
        let gap = ((max_radius - 74.0) / count).clamp(12.0, 44.0);

        let playing = self.playing;

        for index in 0..self.rhythm.len() {
            let track = &self.rhythm[index];
            let color = track_color(track.colour);
            let radius = max_radius - index as f32 * gap;
            if radius < 20.0 {
                break;
            }
            // Draw what is playing. The clip being edited, when it isn't
            // exactly that (an edit still to land, or another clip), shows as
            // faint dots outside the ring. A silent lane draws its selected
            // clip dimmed.
            let now = self.track_now(index);
            let silent = now.is_none();
            let (now_cycle, phase) =
                now.unwrap_or((track.clip().unwrap_or(DEFAULT_CYCLE), Phase::Waiting(0)));
            let color = if silent {
                color.gamma_multiply(0.3)
            } else {
                color
            };
            let steps = now_cycle.steps.max(1);
            let pattern = if silent && track.clip().is_none() {
                Vec::new()
            } else {
                now_cycle.pattern()
            };
            let ghost = track
                .clip()
                .filter(|clip| !silent && !clip.sounds_like(&now_cycle));
            let angle_of = |step: f32, steps: u32| {
                -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * step / steps as f32
            };
            let position = |step: u32, steps: u32, radius: f32| {
                let angle = angle_of(step as f32, steps);
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            };

            painter.circle_stroke(center, radius, Stroke::new(1.0_f32, BORDER));
            let playhead = match phase {
                Phase::At(step) if playing => Some(step),
                _ => None,
            };

            // Sweep arc from step 0 to the current step.
            if let Some(current) = playhead
                && current > 0
            {
                let count = segments(current as usize);
                let points: Vec<egui::Pos2> = (0..=count)
                    .map(|i| {
                        let step = current as f32 * i as f32 / count as f32;
                        let angle = angle_of(step, steps);
                        center + egui::vec2(angle.cos(), angle.sin()) * radius
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    points,
                    Stroke::new(2.5_f32, color.gamma_multiply(0.75)),
                ));
            }

            for step in 0..steps {
                let hit = pattern.get(step as usize).copied().unwrap_or(false);
                let dot = position(step, steps, radius);
                if hit {
                    painter.circle_filled(dot, 4.5, color);
                } else {
                    painter.circle_stroke(dot, 2.5, Stroke::new(1.0_f32, SECONDARY));
                }
                if playhead == Some(step) {
                    if hit {
                        painter.circle_filled(dot, 10.0, color.gamma_multiply(0.25));
                        painter.circle_filled(dot, 6.0, color);
                    } else {
                        painter.circle_stroke(dot, 5.5, Stroke::new(1.5_f32, Color32::WHITE));
                    }
                }
            }

            if let Some(ghost) = ghost {
                let ghost_steps = ghost.steps.max(1);
                for (step, hit) in ghost.pattern().into_iter().enumerate() {
                    let dot = position(step as u32, ghost_steps, radius + 7.0);
                    if hit {
                        painter.circle_filled(dot, 2.0, color.gamma_multiply(0.45));
                    } else {
                        painter.circle_filled(dot, 0.8, color.gamma_multiply(0.3));
                    }
                }
            }
        }

        // 12 o'clock marker.
        painter.line_segment(
            [
                center - egui::vec2(0.0, max_radius + 2.0),
                center - egui::vec2(0.0, max_radius + 8.0),
            ],
            Stroke::new(1.5_f32, SECONDARY),
        );

        // Centre readout.
        let sounding: Vec<(Cycle, Phase, Cycle)> = (0..self.rhythm.len())
            .filter_map(|index| {
                let (now_cycle, phase) = self.track_now(index)?;
                let target = self.playing_target(index).unwrap_or(now_cycle);
                Some((now_cycle, phase, target))
            })
            .collect();
        let cycle = euclid::lcm_of(
            sounding
                .iter()
                .map(|(_, _, target)| target.steps.max(1) as u64),
            ALIGNMENT_CAP,
        );
        let phases: Vec<euclid::TrackPhase> = sounding
            .iter()
            .map(|(now_cycle, phase, target)| timeline::settled_phase(*phase, *now_cycle, *target))
            .collect();
        let alignment = euclid::next_alignment(&phases, ALIGNMENT_CAP);
        let cycle_text = cycle
            .map(|cycle| cycle.to_string())
            .unwrap_or_else(|| format!(">{ALIGNMENT_CAP}"));
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            cycle_text,
            egui::FontId::monospace(38.0),
            TEXT,
        );
        painter.text(
            center + egui::vec2(0.0, 26.0),
            egui::Align2::CENTER_CENTER,
            "step cycle",
            egui::FontId::proportional(13.0),
            SECONDARY,
        );
        let steps_per_bar = (4 * PPQ as u64 / self.rhythm_ticks_per_step.max(1) as u64).max(1);
        let align_text = match alignment {
            euclid::Alignment::In(0) if self.playing => "all aligned now".to_string(),
            euclid::Alignment::In(0) => "all start together".to_string(),
            euclid::Alignment::In(steps) => {
                let bars = steps as f64 / steps_per_bar as f64;
                format!("all align in {steps} steps ({bars:.1} bars)")
            }
            euclid::Alignment::Never => "offsets keep them apart".to_string(),
            euclid::Alignment::BeyondCap => format!("all align > {ALIGNMENT_CAP} steps"),
        };
        painter.text(
            center + egui::vec2(0.0, 44.0),
            egui::Align2::CENTER_CENTER,
            align_text,
            egui::FontId::proportional(12.0),
            HINT,
        );

        // "Now" readout, top left.
        painter.text(
            rect.left_top() + egui::vec2(10.0, 8.0),
            egui::Align2::LEFT_TOP,
            "Now",
            egui::FontId::proportional(11.0),
            HINT,
        );
        let hits = self.hits_now();
        if !hits.is_empty() {
            let mut label = hits.iter().take(3).cloned().collect::<Vec<_>>().join(" + ");
            if hits.len() > 3 {
                label.push_str(" +…");
            } else if hits.len() > 1 {
                label.push_str(" together");
            }
            painter.text(
                rect.left_top() + egui::vec2(10.0, 22.0),
                egui::Align2::LEFT_TOP,
                label,
                egui::FontId::proportional(12.0),
                SECONDARY,
            );
        }

        // Scroll rotates the ring under the pointer; click selects its row.
        if let Some(pos) = response.hover_pos() {
            let distance = (pos - center).length();
            let ring = ((max_radius - distance) / gap).round();
            if ring >= 0.0 && (ring as usize) < self.rhythm.len() {
                let ring = ring as usize;
                // Trackpads send many small deltas: one step per 40 points.
                self.scroll_accum += ui.input(|input| input.raw_scroll_delta.y);
                let notches = (self.scroll_accum / 40.0).trunc();
                if notches != 0.0 {
                    self.scroll_accum -= notches * 40.0;
                    // Only a Euclidean pattern rotates.
                    if let Some(clip) = self.rhythm[ring].clip_mut().filter(|clip| !clip.by_hand) {
                        clip.rotation = (clip.rotation as i32 + notches as i32)
                            .rem_euclid(clip.steps.max(1) as i32)
                            as u32;
                        self.push_rhythm();
                    }
                }
                if response.clicked() {
                    self.selected_track = Some(ring);
                }
            }
        }

        ui.horizontal(|ui| {
            let current = RHYTHM_STEP_LENGTHS
                .iter()
                .find(|(_, ticks)| *ticks == self.rhythm_ticks_per_step)
                .map(|(label, _)| *label)
                .unwrap_or("16th");
            egui::ComboBox::from_id_salt("step_length")
                .selected_text(current)
                .width(104.0)
                .show_ui(ui, |ui| {
                    let mut changed = false;
                    for (label, ticks) in RHYTHM_STEP_LENGTHS {
                        changed |= ui
                            .selectable_value(&mut self.rhythm_ticks_per_step, ticks, label)
                            .changed();
                    }
                    if changed {
                        self.push_rhythm();
                    }
                });
            if ui.button("Reset").clicked()
                && let Some(engine) = &mut self.engine
                && let Err(err) = engine.reset_clock()
            {
                self.status = Some(engine_error_message(&err));
            }
            if ui
                .button("Stop all clips")
                .on_hover_text("Every lane goes quiet on the next bar")
                .clicked()
            {
                self.perform(PerformAction::StopAll);
            }
            // The hint goes when the sample browser leaves no room for it.
            if ui.available_width() > 150.0 {
                ui.label(
                    RichText::new("scroll a ring to rotate it")
                        .color(HINT)
                        .size(12.0),
                );
            }
        });
    }

    fn track_rows(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(bold("Tracks", 15.0));
            ui.label(
                RichText::new(format!("{} of {}", self.rhythm.len(), MAX_EUCLID_TRACKS))
                    .color(SECONDARY)
                    .size(12.0),
            );
        });
        ui.add_space(4.0);

        let mut changed = false;
        let mut delete_requested = None;
        let selected = self.selected_track;
        let menu_items = self.sample_menu_items();
        let mut audition = None;
        let mut menu_open = false;
        let mut select_row = None;
        let mut dropped: Option<(usize, PathBuf)> = None;
        let last_drop_hover = self.drop_hover;
        let mut drop_hover = None;
        let labels: Vec<Option<String>> = self
            .rhythm
            .iter()
            .map(|track| track.sample.as_deref().map(|name| self.sample_label(name)))
            .collect();
        let mut pick: Option<(usize, SamplePick)> = None;
        let mut clip_input: Option<(usize, ClipInput)> = None;
        // The table scrolls when it has to, so the step strip always shows.
        let add_height = if self.rhythm.len() < MAX_EUCLID_TRACKS {
            44.0
        } else {
            0.0
        };
        let table_height =
            (ui.available_height() - 26.0 - add_height - STEP_STRIP_HEIGHT).max(TRACK_ROW_HEIGHT);
        // Queued clips blink on the beat until their bar.
        let beat_on = !self.playing || self.engine_tick() / PPQ as u64 % 2 == 0;

        TableBuilder::new(ui)
            .id_salt("rhythm_rows")
            .min_scrolled_height(TRACK_ROW_HEIGHT)
            .max_scroll_height(table_height)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(3.0))
            .column(Column::exact(26.0))
            .column(Column::exact(140.0))
            .column(Column::exact(46.0))
            .column(Column::exact(46.0))
            .column(Column::exact(46.0))
            .column(Column::exact(46.0))
            .column(Column::exact(130.0))
            .column(Column::exact(56.0))
            .column(Column::exact(48.0))
            .column(Column::exact(22.0))
            .column(Column::exact(22.0))
            .column(Column::exact(20.0))
            .header(18.0, |mut header| {
                for title in [
                    "", "", "", "Steps", "Hits", "Rotate", "Offset", "Sample", "Level", "Pitch",
                    "M", "S", "",
                ] {
                    header.col(|ui| {
                        if !title.is_empty() {
                            ui.label(RichText::new(title).color(SECONDARY).size(11.0));
                        }
                    });
                }
            })
            .body(|mut body| {
                for index in 0..self.rhythm.len() {
                    body.row(TRACK_ROW_HEIGHT, |mut row| {
                        row.set_selected(selected == Some(index));
                        row.set_hovered(last_drop_hover == Some(SampleTarget::Rhythm(index)));
                        let color = track_color(self.rhythm[index].colour);

                        row.col(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(3.0, 34.0), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 1.5, color);
                        });
                        row.col(|ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                            let painter = ui.painter_at(rect);
                            let pattern = self.rhythm[index].pattern();
                            let steps = pattern.len().max(1) as u32;
                            for step in 0..steps {
                                let angle = -std::f32::consts::FRAC_PI_2
                                    + std::f32::consts::TAU * step as f32 / steps as f32;
                                let pos =
                                    rect.center() + egui::vec2(angle.cos(), angle.sin()) * 9.0;
                                if pattern.get(step as usize).copied().unwrap_or(false) {
                                    painter.circle_filled(pos, 1.6, color);
                                } else {
                                    painter.circle_filled(pos, 0.9, HINT);
                                }
                            }
                        });
                        row.col(|ui| {
                            if self.renaming == Some(index) {
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut self.rhythm[index].name)
                                        .desired_width(80.0)
                                        .font(egui::TextStyle::Small),
                                );
                                if response.lost_focus()
                                    || ui.input(|input| input.key_pressed(egui::Key::Enter))
                                {
                                    self.renaming = None;
                                    changed = true;
                                }
                            } else {
                                ui.vertical(|ui| {
                                    let label = ui.add(
                                        egui::Label::new(
                                            RichText::new(&self.rhythm[index].name)
                                                .color(TEXT)
                                                .size(13.0),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    );
                                    if label.double_clicked() {
                                        self.renaming = Some(index);
                                    }
                                    let (playing, queued) = self.lane_state(index);
                                    let strip = clip_strip(
                                        ui,
                                        index,
                                        &StripSlots::rhythm(&self.rhythm[index]),
                                        color,
                                        playing,
                                        queued,
                                        self.track_now(index).map(|(_, phase)| phase),
                                        beat_on,
                                    );
                                    clip_input = clip_input.or(strip);
                                });
                            }
                        });

                        // Steps, Hits, Rotate, Offset. The engine decides when
                        // each lands; the rings show the edit until it has.
                        let mut timing_changed = false;
                        for field in 0..4 {
                            row.col(|ui| {
                                let Some(clip) = self.rhythm[index].clip_mut() else {
                                    // The step strip offers to fill the slot.
                                    ui.label(RichText::new("–").color(HINT));
                                    return;
                                };
                                // Hits placed by hand are counted, not set,
                                // and there's nothing to rotate.
                                if clip.by_hand && (field == 1 || field == 2) {
                                    ui.add_space(14.0);
                                    if field == 1 {
                                        ui.label(
                                            RichText::new(clip.hits().to_string())
                                                .monospace()
                                                .color(SECONDARY),
                                        );
                                    } else {
                                        ui.label(RichText::new("–").color(HINT));
                                    }
                                    return;
                                }
                                let value = match field {
                                    0 => &mut clip.steps,
                                    1 => &mut clip.pulses,
                                    2 => &mut clip.rotation,
                                    _ => &mut clip.offset,
                                };
                                let range = match field {
                                    0 => 1..=32,
                                    1 => 0..=32,
                                    2 => 0..=31,
                                    _ => 0..=31,
                                };
                                if number_field(
                                    ui,
                                    egui::DragValue::new(value).range(range).speed(0.2),
                                )
                                .changed()
                                {
                                    timing_changed = true;
                                }
                            });
                        }
                        self.rhythm[index].normalize();
                        changed |= timing_changed;

                        row.col(|ui| {
                            let track = &self.rhythm[index];
                            let track_label = labels.get(index).cloned().flatten();
                            let outcome = sample_menu(
                                ui,
                                ("row_sample", index),
                                120.0,
                                track.sample.as_deref(),
                                track_label.as_deref(),
                                &menu_items,
                            );
                            if let Some(choice) = outcome.pick {
                                pick = Some((index, choice));
                            }
                            if outcome.audition.is_some() {
                                audition = outcome.audition;
                            }
                            menu_open |= outcome.open;
                        });
                        row.col(|ui| {
                            let track = &mut self.rhythm[index];
                            changed |= velocity_bar(ui, &mut track.velocity, color);
                        });
                        row.col(|ui| {
                            let track = &mut self.rhythm[index];
                            changed |= number_field(
                                ui,
                                egui::DragValue::new(&mut track.pitch)
                                    .speed(0.1)
                                    .range(-24.0..=24.0)
                                    .suffix("st"),
                            )
                            .changed();
                        });
                        row.col(|ui| {
                            let track = &mut self.rhythm[index];
                            let fill = if track.muted { PLAYHEAD } else { INPUT };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("M").size(11.0).color(if track.muted {
                                            BG
                                        } else {
                                            TEXT
                                        }),
                                    )
                                    .fill(fill)
                                    .min_size(egui::vec2(20.0, 20.0)),
                                )
                                .clicked()
                            {
                                track.muted = !track.muted;
                                changed = true;
                            }
                        });
                        row.col(|ui| {
                            let track = &mut self.rhythm[index];
                            let fill = if track.soloed { PLAYHEAD } else { INPUT };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("S").size(11.0).color(if track.soloed {
                                            BG
                                        } else {
                                            TEXT
                                        }),
                                    )
                                    .fill(fill)
                                    .min_size(egui::vec2(20.0, 20.0)),
                                )
                                .clicked()
                            {
                                track.soloed = !track.soloed;
                                changed = true;
                            }
                        });
                        row.col(|ui| {
                            let armed = self.delete_armed == Some(index);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(if armed { "!" } else { "×" })
                                            .size(13.0)
                                            .color(if armed { ERROR } else { SECONDARY }),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("Delete track")
                                .clicked()
                            {
                                if armed || self.rhythm.len() > 1 {
                                    delete_requested = Some(index);
                                } else {
                                    self.delete_armed = Some(index);
                                }
                            }
                        });
                        let response = row.response();
                        // Pressing anywhere on a row selects it, so the
                        // browser knows where a double-click goes.
                        if response.contains_pointer()
                            && response.ctx.input(|input| input.pointer.any_pressed())
                        {
                            select_row = Some(index);
                        }
                        if response.dnd_hover_payload::<PathBuf>().is_some() {
                            drop_hover = Some(SampleTarget::Rhythm(index));
                        }
                        if let Some(path) = response.dnd_release_payload::<PathBuf>() {
                            dropped = Some((index, (*path).clone()));
                        }
                    });
                }
            });

        if drop_hover.is_some() {
            self.drop_hover_next = drop_hover;
        }
        if let Some(index) = select_row {
            self.selected_track = Some(index);
        }
        if let Some((index, input)) = clip_input {
            self.selected_track = Some(index);
            // An empty slot is only shown: the step strip asks what goes in.
            let input = match input {
                ClipInput::Create(slot) => ClipInput::Select(slot),
                input => input,
            };
            self.clip_input(index, input);
        }
        if let Some((index, path)) = dropped {
            self.selected_track = Some(index);
            self.assign_sample(SampleTarget::Rhythm(index), SamplePick::File(path));
        }

        self.sample_menu_open |= menu_open;
        if let Some(choice) = audition {
            self.toggle_audition(choice);
        }
        if changed {
            self.push_rhythm();
        }
        if let Some((index, choice)) = pick {
            self.assign_sample(SampleTarget::Rhythm(index), choice);
        }
        if let Some(index) = delete_requested {
            if index < self.rhythm.len() {
                self.rhythm.remove(index);
            }
            self.delete_armed = None;
            self.selected_track = None;
            self.push_rhythm();
        }

        if self.rhythm.len() < MAX_EUCLID_TRACKS {
            ui.add_space(4.0);
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().min(700.0), 34.0),
                egui::Sense::click(),
            );
            dashed_rect(ui.painter(), rect, BORDER);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!(
                    "+ Add track   ({} of {})",
                    self.rhythm.len(),
                    MAX_EUCLID_TRACKS
                ),
                egui::FontId::proportional(13.0),
                if response.hovered() { TEXT } else { SECONDARY },
            );
            if response.clicked() {
                let index = self.rhythm.len();
                let mut track = EuclidTrackState::new(index);
                track.slot = (0..MAX_RHYTHM)
                    .find(|slot| !self.rhythm.iter().any(|track| track.slot == *slot))
                    .unwrap_or(index);
                track.colour = (0..TRACK_COLORS.len())
                    .find(|colour| !self.rhythm.iter().any(|track| track.colour == *colour))
                    .unwrap_or(index);
                self.rhythm.push(track);
                self.selected_track = Some(index);
                self.push_rhythm_all();
            }
        }
    }

    /// The selected clip's steps, under the track table: a switch between
    /// Euclidean and by hand, and for a by-hand clip, steps to click.
    fn step_strip(&mut self, ui: &mut egui::Ui) {
        let index = self.selected_track.unwrap_or(0);
        let Some(track) = self.rhythm.get(index) else {
            return;
        };
        let slot = track.selected;
        let color = track_color(track.colour);
        let ticks_per_step = self.rhythm_ticks_per_step;
        let bar = steps_per_bar(ticks_per_step);
        let clip = track.clip();
        let playing_clip = track
            .launched
            .is_some_and(|playing| track.clips[playing].is_some());
        // The step sounding now, when this is the clip that's playing.
        let playhead = match self.track_now(index) {
            Some((_, Phase::At(step)))
                if self.playing && self.lane_state(index).0 == Some(slot) =>
            {
                Some(step)
            }
            _ => None,
        };

        let mut switch = None;
        let mut create = None;
        let mut blank = false;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.set_height(24.0);
            let name = one_line_font(
                ui,
                &track.name,
                egui::FontId::new(13.0, bold_family()),
                color,
                150.0,
            );
            ui.label(name);
            ui.label(
                RichText::new(format!("clip {}", slot + 1))
                    .size(12.0)
                    .color(SECONDARY),
            );
            ui.add_space(6.0);
            let Some(clip) = clip else {
                ui.label(RichText::new("is empty").size(12.0).color(SECONDARY));
                ui.add_space(6.0);
                let copy = if playing_clip {
                    "Copy the playing clip"
                } else {
                    "New Euclidean"
                };
                if ui.button(RichText::new(copy).size(12.0)).clicked() {
                    create = Some(slot);
                }
                blank = ui
                    .button(RichText::new("Blank by hand").size(12.0))
                    .on_hover_text("One bar of empty steps to click")
                    .clicked();
                return;
            };
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (label, by_hand) in [("Euclidean", false), ("By hand", true)] {
                    let on = clip.by_hand == by_hand;
                    let button = egui::Button::new(RichText::new(label).size(12.0).color(if on {
                        BG
                    } else {
                        TEXT
                    }))
                    .fill(if on { TEXT } else { INPUT })
                    .min_size(egui::vec2(78.0, 22.0));
                    if ui.add(button).clicked() && !on {
                        switch = Some(by_hand);
                    }
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(if clip.by_hand {
                    "Click a step to add or remove a hit"
                } else {
                    "Switch to By hand to move these hits"
                })
                .size(12.0)
                .color(HINT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(bar_fit(clip.steps, bar))
                        .size(12.0)
                        .color(SECONDARY),
                );
            });
        });
        ui.add_space(4.0);

        let by_hand = clip.is_some_and(|clip| clip.by_hand);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), STEP_HEIGHT),
            if by_hand {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            },
        );
        if let Some(clip) = clip {
            let cells = step_cells(clip.steps, ticks_per_step, rect.width());
            let end = cells.last().map_or(0.0, |(_, right)| *right);
            let hovered = response
                .hover_pos()
                .map(|pos| pos.x - rect.left())
                .filter(|x| by_hand && *x <= end)
                .and_then(|x| nearest_step(&cells, x));
            if hovered.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let painter = ui.painter();
            for ((step, hit), (left, right)) in
                (0u32..).zip(clip.pattern()).zip(cells.iter().copied())
            {
                let cell = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + left, rect.top()),
                    egui::pos2(rect.left() + right, rect.bottom()),
                );
                let fill = match (by_hand, hit) {
                    (true, true) => color,
                    (true, false) if hovered == Some(step) => BORDER.gamma_multiply(1.4),
                    (true, false) => INPUT,
                    (false, true) => color.gamma_multiply(0.75),
                    (false, false) => INPUT.gamma_multiply(0.6),
                };
                if by_hand {
                    painter.rect_filled(cell, 4.0, fill);
                } else {
                    painter.rect_filled(cell.shrink2(egui::vec2(0.0, 9.0)), 3.0, fill);
                }
                if playhead == Some(step) {
                    painter.rect_stroke(
                        cell,
                        4.0,
                        Stroke::new(2.0_f32, Color32::WHITE),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            self.paint_steps(index, &response, rect.left(), &cells);
        }

        if let Some(by_hand) = switch {
            self.step_paint = None;
            if let Some(clip) = self.rhythm[index].clip_mut() {
                clip.set_by_hand(by_hand);
            }
            self.rhythm[index].normalize();
            self.push_rhythm();
        }
        if let Some(slot) = create {
            self.selected_track = Some(index);
            self.clip_input(index, ClipInput::Create(slot));
        }
        if blank {
            self.rhythm[index].clips[slot] = Some(Cycle {
                steps: bar.min(32),
                by_hand: true,
                placed: Some(0),
                ..DEFAULT_CYCLE
            });
            self.push_rhythm();
        }
    }

    /// Clicking a step in the strip turns its hit on or off; dragging on
    /// does the same to every step crossed.
    fn paint_steps(
        &mut self,
        index: usize,
        response: &egui::Response,
        left: f32,
        cells: &[(f32, f32)],
    ) {
        let held = response.is_pointer_button_down_on()
            && response
                .ctx
                .input(|input| input.pointer.button_down(egui::PointerButton::Primary));
        // A quick tap can press and release within one frame, so it's never
        // seen held.
        let tapped = response.clicked() && self.step_paint.is_none();
        let running = self.step_paint.take();
        if !held && !tapped {
            return;
        }
        let Some(x) = response.interact_pointer_pos().map(|pos| pos.x - left) else {
            return;
        };
        // The empty space after a short clip isn't a step.
        if running.is_none() && cells.last().is_none_or(|(_, right)| x > *right) {
            return;
        }
        let Some(step) = nearest_step(cells, x) else {
            return;
        };
        let Some(clip) = self.rhythm[index].clip_mut() else {
            return;
        };
        let paint = running.unwrap_or(StepPaint {
            hit: !clip.pattern()[step as usize],
            last: step,
        });
        let before = clip.placed;
        // A fast drag skips steps between frames, so fill in the gap.
        for crossed in paint.last.min(step)..=paint.last.max(step) {
            clip.place(crossed, paint.hit);
        }
        let changed = clip.placed != before;
        self.step_paint = held.then_some(StepPaint {
            last: step,
            ..paint
        });
        if changed {
            self.push_rhythm();
        }
    }

    fn lanes_panel(&mut self, ui: &mut egui::Ui) {
        let count = self.rhythm.len().max(1);
        let header = 24.0;
        // Lanes shrink to fit when there are many tracks, so the panel never
        // grows over the track table.
        let lane_height = ((ui.available_height() - header) / count as f32).clamp(14.0, 32.0);
        let height = header + lane_height * count as f32;
        let step_width = 22.0;
        let history = 6i64;
        let future = 50i64;
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, PANEL);

        let now = self.global_step() as i64;
        let lanes_top = rect.top() + header;
        let now_x = rect.left() + history as f32 * step_width;
        let steps_per_bar = (4 * PPQ as i64 / self.rhythm_ticks_per_step.max(1) as i64).max(1);

        // Each lane from what the engine is playing plus the edits still to
        // land, so the future columns show what will be heard.
        let lanes: Vec<Vec<Option<timeline::Cell>>> = (0..self.rhythm.len())
            .map(|index| {
                let Some((now_cycle, phase)) = self.track_now(index) else {
                    return Vec::new();
                };
                timeline::timeline(
                    phase,
                    now_cycle,
                    self.playing_target(index).unwrap_or(now_cycle),
                    history as usize,
                    future as usize,
                )
            })
            .collect();
        let hit_at = |index: usize, column: i64| -> bool {
            if now + column < 0 {
                return false;
            }
            lanes[index]
                .get((column + history) as usize)
                .copied()
                .flatten()
                .is_some_and(|cell| cell.hit)
        };

        // Coincidence highlights and bar lines behind the lanes.
        for column in -history..=future {
            let global = now + column;
            if global < 0 {
                continue;
            }
            let x = now_x + column as f32 * step_width;
            let hits = (0..self.rhythm.len())
                .filter(|&index| self.audible(index) && hit_at(index, column))
                .count();
            if hits >= 2 {
                let alpha = if hits == 2 { 0.06 } else { 0.13 };
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(x, lanes_top),
                        egui::vec2(step_width, lane_height * count as f32),
                    ),
                    0.0,
                    Color32::WHITE.gamma_multiply(alpha),
                );
            }
            if global % steps_per_bar == 0 {
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    Stroke::new(1.0_f32, BORDER),
                );
                painter.text(
                    egui::pos2(x + 2.0, rect.top() + 1.0),
                    egui::Align2::LEFT_TOP,
                    format!("bar {}", global / steps_per_bar + 1),
                    egui::FontId::proportional(9.0),
                    HINT,
                );
            }
        }

        // Lane dots.
        for (index, track) in self.rhythm.iter().enumerate() {
            let y = lanes_top + index as f32 * lane_height + lane_height / 2.0;
            let color = track_color(track.colour);
            let dim = if self.audible(index) { 1.0 } else { 0.3 };
            for column in -history..=future {
                let x = now_x + column as f32 * step_width + step_width / 2.0;
                let history_alpha = if column < 0 { 0.4 } else { 1.0 };
                if hit_at(index, column) {
                    painter.circle_filled(
                        egui::pos2(x, y),
                        3.0,
                        color.gamma_multiply(dim * history_alpha),
                    );
                } else {
                    painter.circle_filled(
                        egui::pos2(x, y),
                        1.2,
                        HINT.gamma_multiply(dim * history_alpha),
                    );
                }
            }
        }

        // Playhead through the current column.
        let playhead_x = now_x + step_width / 2.0;
        painter.line_segment(
            [
                egui::pos2(playhead_x, rect.top()),
                egui::pos2(playhead_x, rect.bottom()),
            ],
            Stroke::new(1.5_f32, Color32::WHITE),
        );
        painter.text(
            egui::pos2(playhead_x + 3.0, rect.top() + 12.0),
            egui::Align2::LEFT_TOP,
            "now",
            egui::FontId::proportional(9.0),
            TEXT,
        );
    }

    fn start_rename(&mut self, target: RenameTarget, current: String) {
        self.rename = Some((target, current));
        self.rename_focus = true;
    }

    /// A small box for naming a clip or scene: Enter keeps the name, Esc
    /// (or Cancel) leaves it as it was, and an empty name clears it.
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((target, mut text)) = self.rename.take() else {
            return;
        };
        let title = match target {
            RenameTarget::Clip { lane, slot } => {
                format!("Name clip {} on {}", slot + 1, self.lane_name(lane))
            }
            RenameTarget::Scene(scene) => format!("Name scene {}", scene + 1),
            RenameTarget::Sequence(_) | RenameTarget::NewSequence { .. } => {
                "Name this sequence".to_string()
            }
        };
        let mut done = None;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .char_limit(project::MAX_NAME_CHARS)
                        .hint_text("No name")
                        .desired_width(200.0),
                );
                if std::mem::take(&mut self.rename_focus) {
                    response.request_focus();
                }
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    done = Some(false);
                } else if response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    done = Some(true);
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
        match done {
            Some(true) => {
                let name = project::clean_name(&text);
                match target {
                    RenameTarget::Clip { lane, slot } => {
                        if let Some(entry) = self
                            .lane_clip_names_mut(lane)
                            .and_then(|names| names.get_mut(slot))
                        {
                            *entry = name;
                        }
                    }
                    RenameTarget::Scene(scene) => {
                        if let Some(entry) = self.scene_names.get_mut(scene) {
                            *entry = name;
                        }
                    }
                    RenameTarget::NewSequence { index, slot } => {
                        self.save_clip_to_list(index, slot, name);
                    }
                    RenameTarget::Sequence(own) => {
                        // A listed sequence always has a name.
                        if let Some(entry) = self.sequences.sequences.get_mut(own)
                            && let Some(name) = name
                        {
                            entry.name = name;
                            self.save_sequences();
                        }
                    }
                }
            }
            Some(false) => {}
            None => self.rename = Some((target, text)),
        }
    }

    /// The Perform grid's columns: every Rhythm track, then every roll,
    /// then every chord track.
    fn perform_columns(&self) -> Vec<PerformColumn> {
        let mut columns = Vec::new();
        for (index, track) in self.rhythm.iter().enumerate() {
            let (playing, queued) = self.lane_state(index);
            let position = match self.track_now(index) {
                Some((cycle, Phase::At(step))) if self.playing => {
                    Some((step as usize, cycle.steps.max(1) as usize))
                }
                _ => None,
            };
            columns.push(PerformColumn {
                lane: Lane::Rhythm(index),
                name: track.name.clone(),
                colour: track.colour,
                muted: track.muted,
                soloed: track.soloed,
                playing,
                queued,
                position,
                picks: std::array::from_fn(|scene| track.scene_pick(scene)),
                clips: std::array::from_fn(|slot| {
                    track.clips[slot].map(|clip| {
                        (
                            clip_label(track.clip_name(slot), clip),
                            ClipIcon::Ring(clip.pattern()),
                        )
                    })
                }),
            });
        }
        for (track, roll) in self.rolls.iter().enumerate() {
            let (playing, queued) = self.roll_lane_state(track);
            let position = match (self.playing, self.current_step[track], playing) {
                (true, Some(step), Some(slot)) => roll.clips[slot]
                    .as_ref()
                    .map(|clip| (step, clip.steps.max(1) as usize)),
                _ => None,
            };
            columns.push(PerformColumn {
                lane: Lane::Roll(track),
                name: format!("Roll {}", track + 1),
                colour: roll.colour,
                muted: roll.muted,
                soloed: roll.soloed,
                playing,
                queued,
                position,
                picks: std::array::from_fn(|scene| roll.scene_pick(scene)),
                clips: std::array::from_fn(|slot| {
                    roll.clips[slot].as_ref().map(|clip| {
                        (
                            roll.clip_label(slot),
                            ClipIcon::Notes {
                                steps: clip.steps.max(1) as usize,
                                notes: clip
                                    .notes
                                    .iter()
                                    .filter(|note| (note.start as u32) < clip.steps)
                                    .map(|note| {
                                        (note.start as usize, note.length as usize, note.degree)
                                    })
                                    .collect(),
                            },
                        )
                    })
                }),
            });
        }
        for (index, track) in self.chords.iter().enumerate() {
            let (playing, queued) = self.chord_lane_state(index);
            columns.push(PerformColumn {
                lane: Lane::Chords(index),
                name: track.name.clone(),
                colour: track.colour,
                muted: track.muted,
                soloed: track.soloed,
                playing,
                queued,
                position: self.chord_position(index).map(|(_, _, position)| position),
                picks: std::array::from_fn(|scene| track.scene_pick(scene)),
                clips: std::array::from_fn(|slot| {
                    Some((track.clip_label(slot), track.icon(slot)?))
                }),
            });
        }
        columns
    }

    /// The clip grid: a column per Rhythm track and roll, a row per scene,
    /// and the scene buttons beside it. Here a click launches.
    fn perform_view(&mut self, ui: &mut egui::Ui) {
        let columns = self.perform_columns();
        let count = columns.len();
        let rhythm_count = self.rhythm.len();
        let chords_from = rhythm_count + self.rolls.len();
        // A little more room between the Rhythm tracks, the rolls and the
        // chords.
        let gap_before = |index: usize| {
            [rhythm_count, chords_from]
                .into_iter()
                .filter(|first| *first > 0 && *first <= index && *first < count)
                .count() as f32
                * 10.0
        };
        let group_gap = gap_before(count.saturating_sub(1));
        let scene_width = 150.0;
        let scene_gap = 18.0;
        let header = 46.0;
        let footer = 34.0;
        let gap = 6.0;
        let available = ui.available_size();
        let column = ((available.x - group_gap - scene_gap - scene_width) / count.max(1) as f32
            - gap)
            .clamp(48.0, 125.0);
        let row = ((available.y - header - footer) / MAX_CLIPS as f32 - gap).clamp(30.0, 62.0);
        let width = count as f32 * (column + gap) + group_gap + scene_gap + scene_width;
        let height = header + MAX_CLIPS as f32 * (row + gap) + footer;
        let (area, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let left = area.left();
        let top = area.top();
        let column_x = |index: usize| left + index as f32 * (column + gap) + gap_before(index);
        let scenes_left = left + count as f32 * (column + gap) + group_gap + scene_gap;
        let beat_on = !self.playing || self.engine_tick() / PPQ as u64 % 2 == 0;
        let scene_rect = |scene: usize| {
            egui::Rect::from_min_size(
                egui::pos2(scenes_left, top + header + scene as f32 * (row + gap)),
                egui::vec2(scene_width, row),
            )
        };
        // Hovering a scene outlines its row and the ■ of what it stops.
        let hovered_scene =
            (0..MAX_CLIPS).find(|scene| ui.rect_contains_pointer(scene_rect(*scene)));

        let mut action = None;
        let mut clip_input: Option<(Lane, ClipInput)> = None;
        let mut edit: Option<(Lane, usize)> = None;
        // (lane, scene, clip or stop) for a cell's menu.
        let mut set_pick: Option<(Lane, usize, Option<usize>)> = None;
        // (lane, scene): make a clip and put it in that cell.
        let mut new_clip_in_scene: Option<(Lane, usize)> = None;
        let mut scene_menu: Option<(usize, SceneMenu)> = None;
        // (lane, solo?) toggled in a header.
        let mut mix_toggle: Option<(Lane, bool)> = None;

        // Headers: name, then mute and solo. "Scenes" over the scenes.
        for (index, col) in columns.iter().enumerate() {
            let x = column_x(index);
            let color = track_color(col.colour);
            let name_rect = egui::Rect::from_min_size(egui::pos2(x, top), egui::vec2(column, 18.0));
            ui.painter().rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, top + 19.0), egui::vec2(column, 2.0)),
                1.0,
                color,
            );
            let galley = one_line(ui, &col.name, 13.0, TEXT, column);
            ui.painter().galley(name_rect.left_top(), galley, TEXT);
            for (offset, solo) in [(0.0, false), (26.0, true)] {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(x + offset, top + 24.0),
                    egui::vec2(22.0, 18.0),
                );
                let on = if solo { col.soloed } else { col.muted };
                let button = egui::Button::new(
                    RichText::new(if solo { "S" } else { "M" })
                        .size(11.0)
                        .color(if on { BG } else { TEXT }),
                )
                .fill(if on { PLAYHEAD } else { INPUT });
                if ui.put(rect, button).clicked() {
                    mix_toggle = Some((col.lane, solo));
                }
            }
        }
        ui.painter().text(
            egui::pos2(scenes_left, top),
            egui::Align2::LEFT_TOP,
            "Scenes",
            egui::FontId::proportional(13.0),
            TEXT,
        );
        ui.painter().text(
            egui::pos2(scenes_left, top + 22.0),
            egui::Align2::LEFT_TOP,
            "right-click to save a mix",
            egui::FontId::proportional(11.0),
            HINT,
        );
        if self.launchpad.is_connected() {
            ui.painter().text(
                egui::pos2(scenes_left + scene_width, top + 1.0),
                egui::Align2::RIGHT_TOP,
                "Launchpad",
                egui::FontId::proportional(11.0),
                SECONDARY,
            );
            // With more tracks than pads, a bracket over the ones it shows.
            if count > PAD_COLUMNS {
                let first = self.launchpad.first_lane().min(count - PAD_COLUMNS);
                let from = column_x(first);
                let to = column_x(first + PAD_COLUMNS - 1) + column;
                let y = top - 5.0;
                let stroke = Stroke::new(1.5_f32, SECONDARY);
                ui.painter().hline(from..=to, y, stroke);
                for x in [from, to] {
                    ui.painter().vline(x, y..=y + 4.0, stroke);
                }
            }
        }

        // The grid: row n is scene n, and each cell shows the clip that
        // lane plays in it (a reference: one clip can be in many rows).
        for scene in 0..MAX_CLIPS {
            let y = top + header + scene as f32 * (row + gap);
            for (index, col) in columns.iter().enumerate() {
                let lane = col.lane;
                let x = column_x(index);
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(column, row));
                let color = track_color(col.colour);
                let response = ui.interact(
                    rect,
                    ui.id().with(("perform_cell", index, scene)),
                    egui::Sense::click(),
                );
                let in_hovered_scene = hovered_scene == Some(scene);
                let pick = col.picks[scene];
                // The lane's clips, for the "Play clip" menu.
                let choices: Vec<(usize, String)> = (0..MAX_CLIPS)
                    .filter_map(|slot| {
                        let (label, _) = col.clips[slot].as_ref()?;
                        Some((slot, format!("{}  {label}", clip_address(index, slot))))
                    })
                    .collect();
                let has_free_slot = col.clips.iter().any(Option::is_none);
                let play_clip_menu =
                    |ui: &mut egui::Ui, set: &mut Option<(Lane, usize, Option<usize>)>| {
                        ui.menu_button("Play clip", |ui| {
                            for (slot, label) in &choices {
                                let current = pick == Some(*slot);
                                if ui.add_enabled(!current, egui::Button::new(label)).clicked() {
                                    *set = Some((lane, scene, Some(*slot)));
                                    ui.close();
                                }
                            }
                        });
                    };
                let painter = ui.painter();
                let Some((slot, (label, icon))) =
                    pick.and_then(|slot| Some((slot, col.clips[slot].as_ref()?)))
                else {
                    painter.rect_stroke(
                        rect,
                        4.0,
                        Stroke::new(
                            if in_hovered_scene { 2.5_f32 } else { 1.0_f32 },
                            if in_hovered_scene { TEXT } else { BORDER },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    if response.hovered() {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "■",
                            egui::FontId::proportional(12.0),
                            SECONDARY,
                        );
                    }
                    let response = response.on_hover_text(
                        "Stop this track on the next bar. Right-click to put a clip here",
                    );
                    // Not on a double-click as well: its first click would
                    // already have stopped the track.
                    if response.clicked() {
                        action = Some(PerformAction::StopLane(lane));
                    }
                    response.context_menu(|ui| {
                        if !choices.is_empty() {
                            play_clip_menu(ui, &mut set_pick);
                        }
                        if ui
                            .add_enabled(has_free_slot, egui::Button::new("New clip"))
                            .on_disabled_hover_text("All 8 clip slots are used")
                            .clicked()
                        {
                            new_clip_in_scene = Some((lane, scene));
                            ui.close();
                        }
                    });
                    continue;
                };
                let address = clip_address(index, slot);
                let is_playing = col.playing == Some(slot);
                let is_queued = col.queued == Some(Queued::Clip(slot as u8));
                let stopping = is_playing && col.queued == Some(Queued::Stop);
                let lit = if is_queued || stopping {
                    beat_on != stopping
                } else {
                    is_playing
                };
                painter.rect_filled(
                    rect,
                    4.0,
                    if lit {
                        color
                    } else {
                        color.gamma_multiply(0.22)
                    },
                );
                if in_hovered_scene {
                    painter.rect_stroke(
                        rect,
                        4.0,
                        Stroke::new(2.5_f32, TEXT),
                        egui::StrokeKind::Inside,
                    );
                } else if response.hovered() {
                    painter.rect_stroke(
                        rect,
                        4.0,
                        Stroke::new(1.0_f32, TEXT),
                        egui::StrokeKind::Inside,
                    );
                }
                // A mini picture of the clip, then its name.
                let ink = if lit { BG } else { TEXT };
                let radius = (row / 2.0 - 7.0).clamp(5.0, 11.0);
                let icon_left = rect.left() + 8.0;
                let icon_right = paint_clip_icon(
                    painter,
                    icon,
                    egui::pos2(icon_left, rect.center().y),
                    radius,
                    if lit { BG } else { color },
                    if lit { BG } else { HINT },
                );
                let text_left = icon_right + 8.0;
                let address_galley = one_line_font(
                    ui,
                    &address,
                    egui::FontId::monospace(10.0),
                    if lit { BG } else { HINT },
                    f32::INFINITY,
                );
                let address_width = address_galley.size().x;
                ui.painter().galley(
                    egui::pos2(
                        rect.right() - 6.0 - address_width,
                        rect.center().y - address_galley.size().y / 2.0,
                    ),
                    address_galley,
                    ink,
                );
                let label_width = rect.right() - text_left - 12.0 - address_width;
                if label_width >= 24.0 {
                    let galley = one_line(ui, label, 12.0, ink, label_width);
                    let text_pos = egui::pos2(text_left, rect.center().y - galley.size().y / 2.0);
                    ui.painter().galley(text_pos, galley, ink);
                }
                if is_playing && let Some((step, steps)) = col.position {
                    let fraction = (step + 1) as f32 / steps as f32;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            rect.left_bottom() - egui::vec2(0.0, 3.0),
                            egui::vec2(rect.width() * fraction.min(1.0), 3.0),
                        ),
                        0.0,
                        if lit { BG.gamma_multiply(0.6) } else { color },
                    );
                }
                let response = response.on_hover_text(match icon {
                    ClipIcon::Chords { names, .. } if names != label => {
                        format!("{address}  {label}: {names}")
                    }
                    _ => format!("{address}  {label}"),
                });
                if response.clicked() {
                    action = Some(PerformAction::LaunchClip { lane, slot });
                }
                response.context_menu(|ui| {
                    if ui.button("Rename clip").clicked() {
                        clip_input = Some((lane, ClipInput::Rename(slot)));
                        ui.close();
                    }
                    if ui.button("Edit clip").clicked() {
                        edit = Some((lane, slot));
                        ui.close();
                    }
                    if choices.len() > 1 {
                        play_clip_menu(ui, &mut set_pick);
                    }
                    // No delete here: the Perform view can't destroy
                    // anything. Clearing a cell keeps the clip; this scene
                    // stops the lane instead.
                    if ui.button("Remove from scene").clicked() {
                        set_pick = Some((lane, scene, None));
                        ui.close();
                    }
                });
            }
        }

        // The scene buttons.
        for scene in 0..MAX_CLIPS {
            let rect = scene_rect(scene);
            let lanes_now: Vec<(Option<usize>, Option<usize>)> = columns
                .iter()
                .map(|col| (col.playing, col.picks[scene]))
                .collect();
            let empty = lanes_now.iter().all(|(_, pick)| pick.is_none());
            let lit = scene_lit(&lanes_now);
            let response = ui.interact(
                rect,
                ui.id().with(("perform_scene", scene)),
                egui::Sense::click(),
            );
            let fill = if lit {
                PLAYHEAD
            } else if response.hovered() && !empty {
                BORDER
            } else {
                INPUT
            };
            let ink = if lit {
                BG
            } else if empty {
                HINT
            } else {
                TEXT
            };
            ui.painter().rect_filled(rect, 4.0, fill);
            ui.painter().text(
                egui::pos2(rect.left() + 12.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "▶",
                egui::FontId::proportional(11.0),
                ink,
            );
            let name = self.scene_names[scene]
                .clone()
                .unwrap_or_else(|| format!("Scene {}", scene + 1));
            let picks: Vec<Option<usize>> = lanes_now.iter().map(|(_, pick)| *pick).collect();
            let galley = one_line(ui, &name, 13.0, ink, rect.width() - 52.0);
            let summary = one_line_font(
                ui,
                &scene_summary(&picks),
                egui::FontId::monospace(10.0),
                if lit { BG } else { HINT },
                rect.width() - 52.0,
            );
            let block = galley.size().y + 2.0 + summary.size().y;
            let text_top = rect.center().y - block / 2.0;
            let summary_top = text_top + galley.size().y + 2.0;
            ui.painter()
                .galley(egui::pos2(rect.left() + 28.0, text_top), galley, ink);
            ui.painter()
                .galley(egui::pos2(rect.left() + 28.0, summary_top), summary, ink);
            ui.painter().text(
                egui::pos2(rect.right() - 10.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{}", scene + 1),
                egui::FontId::monospace(11.0),
                if lit { BG } else { HINT },
            );
            let response = response.on_hover_text(if empty {
                "Empty. Right-click to save what's playing".to_string()
            } else {
                format!(
                    "{}. Play this scene from the next bar (key {})",
                    scene_summary(&picks),
                    scene + 1
                )
            });
            if response.clicked() && !empty {
                action = Some(PerformAction::LaunchScene(scene));
            }
            response.context_menu(|ui| {
                if ui.button("Save what's playing").clicked() {
                    scene_menu = Some((scene, SceneMenu::Save));
                    ui.close();
                }
                if ui.button("Rename").clicked() {
                    scene_menu = Some((scene, SceneMenu::Rename));
                    ui.close();
                }
                if ui.add_enabled(!empty, egui::Button::new("Clear")).clicked() {
                    scene_menu = Some((scene, SceneMenu::Clear));
                    ui.close();
                }
            });
        }

        // Stop buttons under each column, and Stop all under the scenes. A
        // hovered scene marks the lanes it stops.
        let y = top + header + MAX_CLIPS as f32 * (row + gap);
        for (index, col) in columns.iter().enumerate() {
            let rect =
                egui::Rect::from_min_size(egui::pos2(column_x(index), y), egui::vec2(column, 24.0));
            let stopped_by_scene = hovered_scene.is_some_and(|scene| col.picks[scene].is_none());
            let mut button =
                egui::Button::new(RichText::new("■").size(11.0).color(TEXT)).fill(INPUT);
            if stopped_by_scene {
                button = button.stroke(Stroke::new(2.0_f32, TEXT));
            }
            if ui
                .put(rect, button)
                .on_hover_text("Stop on the next bar")
                .clicked()
            {
                action = Some(PerformAction::StopLane(col.lane));
            }
        }
        let rect =
            egui::Rect::from_min_size(egui::pos2(scenes_left, y), egui::vec2(scene_width, 24.0));
        if ui
            .put(
                rect,
                egui::Button::new(RichText::new("■  Stop all clips").size(12.0).color(TEXT))
                    .fill(INPUT),
            )
            .on_hover_text("Everything goes quiet on the next bar (key 0)")
            .clicked()
        {
            action = Some(PerformAction::StopAll);
        }

        if let Some((lane, solo)) = mix_toggle {
            self.toggle_mix(lane, solo);
        }
        if let Some(action) = action {
            self.perform(action);
        }
        if let Some((lane, input)) = clip_input {
            self.lane_clip_input(lane, input);
        }
        if let Some((lane, scene, choice)) = set_pick
            && let Some(pick) = self
                .lane_scene_clips_mut(lane)
                .and_then(|picks| picks.get_mut(scene))
        {
            *pick = choice;
        }
        if let Some((lane, scene)) = new_clip_in_scene {
            let free = match lane {
                Lane::Rhythm(index) => self
                    .rhythm
                    .get(index)
                    .and_then(|track| track.clips.iter().position(Option::is_none)),
                Lane::Roll(track) => self
                    .rolls
                    .get(track)
                    .and_then(|roll| roll.clips.iter().position(Option::is_none)),
                Lane::Chords(index) => self
                    .chords
                    .get(index)
                    .and_then(|track| track.clips.iter().position(Option::is_none)),
            };
            if let Some(free) = free {
                self.lane_clip_input(lane, ClipInput::Create(free));
                if let Some(picks) = self.lane_scene_clips_mut(lane) {
                    picks[scene] = Some(free);
                }
            }
        }
        match edit {
            Some((Lane::Rhythm(index), slot)) => {
                self.selected_track = Some(index);
                if let Some(track) = self.rhythm.get_mut(index) {
                    track.selected = slot;
                }
                self.view = View::Rhythm;
            }
            Some((Lane::Roll(track), slot)) => {
                self.selected_roll = Some(track);
                if let Some(roll) = self.rolls.get_mut(track) {
                    roll.selected = slot;
                }
                self.view = View::Rolls;
            }
            Some((Lane::Chords(index), slot)) => {
                if let Some(track) = self.chords.get_mut(index) {
                    track.selected = slot;
                }
                self.view = View::Chords;
            }
            None => {}
        }
        match scene_menu {
            Some((scene, SceneMenu::Rename)) => {
                let current = self.scene_names[scene].clone().unwrap_or_default();
                self.start_rename(RenameTarget::Scene(scene), current);
            }
            Some((scene, SceneMenu::Save)) => {
                if columns.iter().any(|col| col.picks[scene].is_some()) {
                    self.confirm_scene_save = Some(scene);
                } else {
                    self.save_scene(scene);
                }
            }
            Some((scene, SceneMenu::Clear)) => {
                for track in &mut self.rhythm {
                    track.scene_clips[scene] = None;
                }
                for roll in &mut self.rolls {
                    roll.scene_clips[scene] = None;
                }
                for track in &mut self.chords {
                    track.scene_clips[scene] = None;
                }
            }
            None => {}
        }
    }

    /// Mute or solo on any lane.
    fn toggle_mix(&mut self, lane: Lane, solo: bool) {
        match lane {
            Lane::Rhythm(index) => {
                if let Some(track) = self.rhythm.get_mut(index) {
                    if solo {
                        track.soloed = !track.soloed;
                    } else {
                        track.muted = !track.muted;
                    }
                    self.push_rhythm();
                }
            }
            Lane::Roll(track) => {
                if let Some(roll) = self.rolls.get_mut(track) {
                    if solo {
                        roll.soloed = !roll.soloed;
                    } else {
                        roll.muted = !roll.muted;
                    }
                    self.push_roll_mix();
                }
            }
            Lane::Chords(index) => {
                if let Some(track) = self.chords.get_mut(index) {
                    if solo {
                        track.soloed = !track.soloed;
                    } else {
                        track.muted = !track.muted;
                    }
                    self.push_roll_mix();
                }
            }
        }
    }

    /// Each lane's playing clip (or the one starting on the next bar)
    /// becomes its choice in `scene`; silent lanes stop.
    fn save_scene(&mut self, scene: usize) {
        for track in &mut self.rhythm {
            track.save_scene(scene);
        }
        for roll in &mut self.rolls {
            roll.save_scene(scene);
        }
        for track in &mut self.chords {
            track.save_scene(scene);
        }
    }

    /// Asks before deleting a clip that scenes play.
    fn clip_delete_window(&mut self, ctx: &egui::Context) {
        let Some((lane, slot)) = self.confirm_clip_delete else {
            return;
        };
        let scenes: Vec<String> = self
            .lane_scenes_using(lane, slot)
            .into_iter()
            .map(|scene| {
                self.scene_names[scene]
                    .clone()
                    .unwrap_or_else(|| format!("Scene {}", scene + 1))
            })
            .collect();
        let message = clip_delete_message(
            &clip_address(self.column_of(lane), slot),
            self.lane_clip_name(lane, slot).as_deref(),
            &scenes,
            &self.lane_name(lane),
        );
        let mut done = None;
        egui::Window::new("Delete clip")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(message);
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        if let Some(delete) = done {
            if delete {
                self.delete_lane_clip(lane, slot);
            }
            self.confirm_clip_delete = None;
        }
    }

    /// Asks before Save what's playing replaces a scene that has choices.
    fn scene_save_window(&mut self, ctx: &egui::Context) {
        let Some(scene) = self.confirm_scene_save else {
            return;
        };
        let name = self.scene_names[scene]
            .clone()
            .unwrap_or_else(|| format!("scene {}", scene + 1));
        let mut done = None;
        egui::Window::new("Save what's playing")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!(
                    "Replace {name} with what's playing now? Its clips stay in the grid."
                ));
                ui.horizontal(|ui| {
                    if ui.button("Replace").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        if let Some(replace) = done {
            if replace {
                self.save_scene(scene);
            }
            self.confirm_scene_save = None;
        }
    }

    fn rhythm_view(&mut self, ui: &mut egui::Ui) {
        // The track table keeps its width; the rings take what's left, so
        // opening the sample browser shrinks the rings, not the table.
        StripBuilder::new(ui)
            .size(Size::remainder())
            .size(Size::exact(TRACK_TABLE_WIDTH))
            .horizontal(|mut strip| {
                strip.cell(|ui| {
                    self.rings_panel(ui);
                });
                strip.cell(|ui| {
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .corner_radius(8.0)
                        .show(ui, |ui| {
                            self.track_rows(ui);
                            self.step_strip(ui);
                        });
                });
            });
    }
}

impl MononymApp {
    fn project_title(&self) -> String {
        self.project_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string())
    }

    fn to_project(&self) -> Project {
        Project {
            version: PROJECT_VERSION,
            tempo: self.bpm,
            master_db: self.master_db,
            take_names: self.take_names.clone(),
            tuning: self.tuning.to_project(),
            rhythm: RhythmSettings {
                ticks_per_step: self.rhythm_ticks_per_step,
            },
            scenes: self
                .scene_names
                .iter()
                .map(|name| project::Scene { name: name.clone() })
                .collect(),
            rhythm_tracks: self
                .rhythm
                .iter()
                .map(|track| project::RhythmTrack {
                    name: track.name.clone(),
                    colour: track.colour,
                    clips: track
                        .clips
                        .iter()
                        .zip(&track.clip_names)
                        .map(|(clip, name)| {
                            clip.map(|clip| project::RhythmClip {
                                name: name.clone(),
                                steps: clip.steps,
                                hits: clip.pulses,
                                rotation: clip.rotation,
                                offset: clip.offset,
                                by_hand: clip.by_hand,
                                placed: clip
                                    .placed
                                    .map(|bits| project::placed_text(bits, clip.steps)),
                            })
                        })
                        .collect(),
                    playing: track.launched,
                    scene_clips: track.scene_clips.to_vec(),
                    sample: track.sample.clone(),
                    level: track.velocity,
                    pitch: track.pitch,
                    muted: track.muted,
                    soloed: track.soloed,
                    ..project::RhythmTrack::default()
                })
                .collect(),
            rolls: self
                .rolls
                .iter()
                .map(|roll| Roll {
                    name: roll.name.clone(),
                    colour: roll.colour,
                    voice: if roll.sampled {
                        SAMPLE_VOICE_ID.to_string()
                    } else {
                        waveform_id(roll.waveform)
                    },
                    sample: roll.sample.clone(),
                    root_note: roll.root_note,
                    note_length: roll.note_length,
                    clips: roll
                        .clips
                        .iter()
                        .zip(&roll.clip_names)
                        .map(|(clip, name)| {
                            clip.as_ref().map(|clip| RollClip {
                                name: name.clone(),
                                steps: clip.steps,
                                notes: clip
                                    .notes
                                    .iter()
                                    .map(|note| RollNote {
                                        // Rolls end at step 64.
                                        start: note.start.min(255) as u8,
                                        length: note.length.min(255) as u8,
                                        degree: note.degree,
                                        velocity: note.velocity,
                                    })
                                    .collect(),
                            })
                        })
                        .collect(),
                    playing: roll.launched,
                    scene_clips: roll.scene_clips.to_vec(),
                    level: roll.level,
                    muted: roll.muted,
                    soloed: roll.soloed,
                    ..Roll::default()
                })
                .collect(),
            chord_tracks: self
                .chords
                .iter()
                .map(ChordTrackState::to_project)
                .collect(),
            samples: self.registry.to_project(&self.samples_in_use()),
            view: ProjectView {
                view: match self.view {
                    View::Rhythm => "rhythm",
                    View::Rolls => "rolls",
                    View::Chords => "chords",
                    View::Perform => "perform",
                }
                .to_string(),
                selected_track: self.selected_track,
                lanes_height: self.lanes_height,
            },
        }
    }

    fn apply_project(&mut self, project: Project, project_dir: Option<PathBuf>) {
        if self.playing {
            self.toggle_playing();
        }
        // Its take belongs to the project being closed.
        self.stop_recording_notes();
        self.note_take = None;
        self.bpm = project.tempo;
        self.master_db = project.master_db;
        self.take_names = project.take_names.clone();
        self.tuning = Tuning::from_project(&project.tuning);
        self.rhythm_ticks_per_step = project.rhythm.ticks_per_step;
        self.scene_names = std::array::from_fn(|scene| {
            project
                .scenes
                .get(scene)
                .and_then(|scene| scene.name.clone())
        });
        self.rename = None;
        self.confirm_scene_save = None;
        self.confirm_clip_delete = None;
        self.confirm_sequence = None;
        self.rhythm = project
            .rhythm_tracks
            .iter()
            .map(|track| EuclidTrackState {
                name: track.name.clone(),
                colour: track.colour,
                clips: std::array::from_fn(|slot| {
                    track.clips.get(slot).cloned().flatten().map(|clip| Cycle {
                        steps: clip.steps,
                        pulses: clip.hits,
                        rotation: clip.rotation,
                        offset: clip.offset,
                        by_hand: clip.by_hand,
                        placed: clip.placed.as_deref().map(project::placed_bits),
                    })
                }),
                clip_names: std::array::from_fn(|slot| {
                    track
                        .clips
                        .get(slot)
                        .and_then(Option::as_ref)
                        .and_then(|clip| clip.name.clone())
                }),
                scene_clips: std::array::from_fn(|scene| {
                    track.scene_clips.get(scene).copied().flatten()
                }),
                selected: track
                    .playing
                    .or_else(|| track.clips.iter().position(Option::is_some))
                    .unwrap_or(0),
                launched: track.playing,
                sample: track.sample.clone(),
                velocity: track.level,
                pitch: track.pitch,
                muted: track.muted,
                soloed: track.soloed,
                slot: 0,
            })
            .collect();
        for (slot, track) in self.rhythm.iter_mut().enumerate() {
            track.slot = slot;
        }
        if self.rhythm.is_empty() {
            self.rhythm.push(EuclidTrackState::new(0));
        }
        self.rolls = project
            .rolls
            .iter()
            .map(|roll| {
                let clip = |slot: usize| {
                    roll.clips.get(slot).cloned().flatten().map(|clip| {
                        (
                            clip.name,
                            RollClipState {
                                steps: clip.steps,
                                notes: clip
                                    .notes
                                    .iter()
                                    .map(|note| {
                                        NoteEvent::new(
                                            note.start as usize,
                                            note.length as usize,
                                            note.degree,
                                            note.velocity,
                                        )
                                    })
                                    .collect(),
                            },
                        )
                    })
                };
                let loaded: [Option<(Option<String>, RollClipState)>; MAX_CLIPS] =
                    std::array::from_fn(clip);
                let launched = roll.playing;
                RollTrackState {
                    name: roll.name.clone(),
                    colour: roll.colour,
                    clip_names: std::array::from_fn(|slot| {
                        loaded[slot].as_ref().and_then(|(name, _)| name.clone())
                    }),
                    clips: loaded.map(|entry| entry.map(|(_, clip)| clip)),
                    selected: launched.unwrap_or(0),
                    launched,
                    scene_clips: std::array::from_fn(|scene| {
                        roll.scene_clips.get(scene).copied().flatten()
                    }),
                    level: roll.level,
                    muted: roll.muted,
                    soloed: roll.soloed,
                    waveform: waveform_from_id(&roll.voice),
                    sampled: roll.voice == SAMPLE_VOICE_ID,
                    sample: roll.sample.clone(),
                    root_note: roll.root_note,
                    note_length: roll.note_length,
                }
            })
            .collect();
        self.stop_listening();
        self.chords = project
            .chord_tracks
            .iter()
            .map(ChordTrackState::from_project)
            .collect();
        self.view = match project.view.view.as_str() {
            "rolls" => View::Rolls,
            "chords" => View::Chords,
            "perform" => View::Perform,
            _ => View::Rhythm,
        };
        self.selected_track = project.view.selected_track;
        self.lanes_height_override = Some(project.view.lanes_height);
        // Samples come from the project folder, or (for a project restored
        // before its first save) from where they were picked.
        let (cleared, uploads) = self
            .registry
            .load_project(&project.samples, project_dir.as_deref());
        if let Some(engine) = &mut self.engine {
            for id in cleared {
                let _ = engine.set_sample(id, None);
            }
            for (id, data) in uploads {
                let _ = engine.set_sample(id, Some(data));
            }
        }

        if let Some(engine) = &mut self.engine {
            let _ = engine.set_tempo(self.bpm);
            let _ = engine.set_tuning(&self.tuning.system);
            let _ = engine.set_master_volume(self.master_db);
        }
        self.push_all_rolls();
        self.push_rhythm_all();
        self.project_path = project_dir;
        self.last_autosave = Instant::now();
        self.saved_project = self.to_project();
    }

    fn is_dirty(&self) -> bool {
        !self.saved_project.content_eq(&self.to_project())
    }

    fn request_action(&mut self, action: PendingAction) {
        self.stop_recording();
        if self.is_dirty() {
            self.pending_action = Some(action);
        } else {
            self.perform_action(action);
        }
    }

    fn perform_action(&mut self, action: PendingAction) {
        match action {
            PendingAction::New => {
                self.apply_project(default_project(), None);
                self.project_path = None;
                self.takes.clear();
                self.saved_project = self.to_project();
            }
            PendingAction::Open(path) => self.open_project(path),
            PendingAction::Quit => self.begin_quit(),
        }
    }

    fn open_dialog(&mut self) {
        let Some(dir) = rfd::FileDialog::new()
            .set_title("Open Mononym project")
            .pick_folder()
        else {
            return;
        };
        if dir.join(project::PROJECT_FILE).exists() {
            self.request_action(PendingAction::Open(dir));
        } else {
            self.status = Some(format!(
                "Couldn’t open {}: it doesn’t contain a project.ron.",
                dir.display()
            ));
        }
    }

    fn open_project(&mut self, dir: PathBuf) {
        let title = dir
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());
        match project::load_project(&dir) {
            Ok(project) => {
                self.apply_project(project, Some(dir.clone()));
                for message in recover_parts(&dir.join("recordings")) {
                    self.status = Some(message);
                }
                self.takes = list_takes(&self.recordings_dir(), &self.take_names);
                self.add_recent(dir.clone());
                let recovery = dir.join(project::RECOVERY_FILE);
                if let Some(project) = project::read_recovery(&recovery) {
                    self.recovery_prompt = Some(RecoveryPrompt {
                        path: recovery,
                        project,
                        project_dir: Some(dir),
                    });
                }
            }
            Err(err) => {
                self.status = Some(err.open_message(&title));
            }
        }
    }

    fn save_project(&mut self, save_as: bool) -> bool {
        let path = if save_as || self.project_path.is_none() {
            let title = self.project_title();
            let Some(chosen) = rfd::FileDialog::new()
                .set_title("Save Mononym project")
                .set_file_name(format!("{title}.mononym"))
                .add_filter("Mononym project", &["mononym"])
                .save_file()
            else {
                return false;
            };
            Some(project::project_dir_from_choice(&chosen))
        } else {
            self.project_path.clone()
        };
        let Some(path) = path else {
            return false;
        };
        match self.write_project(&path) {
            Ok(()) => {
                self.project_path = Some(path.clone());
                self.adopt_untitled_takes(&path);
                self.takes = list_takes(&self.recordings_dir(), &self.take_names);
                self.add_recent(path);
                true
            }
            Err(message) => {
                self.status = Some(message);
                false
            }
        }
    }

    fn write_project(&mut self, dir: &Path) -> Result<(), String> {
        let mut project = self.to_project();
        let mut to_store = Vec::new();
        let mut preserved = Vec::new();
        for name in self.samples_in_use() {
            let Some(entry) = self.registry.get(&name) else {
                continue;
            };
            // Copy from wherever the audio was read: the bank, or the old
            // project folder after a Save As.
            let source = entry
                .data
                .as_ref()
                .and_then(|data| data.source.clone())
                .or_else(|| entry.source.clone());
            match source {
                Some(source) if entry.data.is_some() => to_store.push(SampleToStore {
                    name: entry.name.clone(),
                    source,
                    original_name: entry.original_name.clone(),
                    bank: entry.bank.clone(),
                }),
                _ => {
                    // Missing: keep the reference so it can be found later.
                    if let Some(listed) = project.samples.iter().find(|sample| sample.name == name)
                    {
                        preserved.push(listed.clone());
                    }
                }
            }
        }
        project::save_project(&mut project, dir, &to_store, &preserved)
            .map_err(|err| err.save_message(&self.project_title()))?;
        self.registry.mark_saved(&project.samples);
        self.saved_project = self.to_project();
        self.last_autosave = Instant::now();
        self.clear_recovery();
        Ok(())
    }

    /// Moves takes recorded before the first save into the new project folder.
    fn adopt_untitled_takes(&mut self, project_dir: &Path) {
        let old_dir = self.config_dir.join("recordings").join("untitled");
        let new_dir = project_dir.join("recordings");
        if !old_dir.is_dir() {
            return;
        }
        let _ = std::fs::create_dir_all(&new_dir);
        carry_take_counter(&old_dir, &new_dir);
        let title = self
            .project_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string());
        let mut files: Vec<PathBuf> = std::fs::read_dir(&old_dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        for file in files {
            if file.extension().and_then(|extension| extension.to_str()) != Some("wav") {
                continue;
            }
            let number = file
                .file_name()
                .and_then(|name| {
                    name.to_string_lossy()
                        .rsplit(" - take ")
                        .next()
                        .map(str::to_string)
                })
                .and_then(|rest| {
                    rest.split(['.', ' '])
                        .next()
                        .and_then(|n| n.parse::<u32>().ok())
                })
                .unwrap_or(1);
            let mut target = new_dir.join(format!("{title} - take {number}.wav"));
            let mut next = number;
            while target.exists() {
                next += 1;
                target = new_dir.join(format!("{title} - take {next}.wav"));
            }
            let _ = std::fs::rename(&file, &target);
        }
        let _ = std::fs::remove_dir(&old_dir);
    }

    fn add_recent(&mut self, path: PathBuf) {
        self.recent.retain(|entry| entry != &path);
        self.recent.insert(0, path);
        self.recent.truncate(8);
        save_recent(&self.config_dir, &self.recent);
    }

    fn recovery_path(&self) -> PathBuf {
        match &self.project_path {
            Some(dir) => dir.join(project::RECOVERY_FILE),
            None => self.config_dir.join(project::RECOVERY_FILE),
        }
    }

    fn autosave_if_due(&mut self) {
        if self.is_dirty() && self.last_autosave.elapsed().as_secs() >= 60 {
            let project = self.to_project();
            let _ = project::write_recovery(&self.recovery_path(), &project);
            self.last_autosave = Instant::now();
        }
    }

    fn clear_recovery(&mut self) {
        let _ = std::fs::remove_file(self.config_dir.join(project::RECOVERY_FILE));
        if let Some(dir) = &self.project_path {
            let _ = std::fs::remove_file(dir.join(project::RECOVERY_FILE));
        }
    }

    fn file_menu(&mut self, ui: &mut egui::Ui) {
        let is_mac = ui.ctx().os().is_mac();
        let item =
            |name: &str, shortcut| format!("{name}        {}", shortcut_label(shortcut, is_mac));
        ui.menu_button("File", |ui| {
            if ui.button(item("New", &NEW)).clicked() {
                ui.close();
                self.request_action(PendingAction::New);
            }
            if ui.button(item("Open…", &OPEN)).clicked() {
                ui.close();
                self.open_dialog();
            }
            let recent = self.recent.clone();
            ui.menu_button("Open Recent", |ui| {
                if recent.is_empty() {
                    ui.label(RichText::new("No recent projects").color(HINT));
                }
                for path in recent {
                    let name = path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    if ui.button(name).clicked() {
                        ui.close();
                        self.request_action(PendingAction::Open(path));
                    }
                }
            });
            ui.separator();
            if ui.button(item("Save", &SAVE)).clicked() {
                ui.close();
                self.save_project(false);
            }
            if ui.button(item("Save As…", &SAVE_AS)).clicked() {
                ui.close();
                self.save_project(true);
            }
        });
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let (new, open, save, save_as, record) = ctx.input_mut(|input| {
            (
                input.consume_shortcut(&NEW),
                input.consume_shortcut(&OPEN),
                input.consume_shortcut(&SAVE),
                input.consume_shortcut(&SAVE_AS),
                input.consume_key(egui::Modifiers::NONE, egui::Key::R),
            )
        });
        if record {
            self.toggle_record();
        }
        if self.view == View::Perform {
            use egui::{Key, Modifiers};
            const SCENE_KEYS: [Key; MAX_CLIPS] = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
            ];
            let (scene, stop) = ctx.input_mut(|input| {
                (
                    SCENE_KEYS
                        .iter()
                        .position(|key| input.consume_key(Modifiers::NONE, *key)),
                    input.consume_key(Modifiers::NONE, Key::Num0),
                )
            });
            if let Some(scene) = scene {
                self.perform(PerformAction::LaunchScene(scene));
            }
            if stop {
                self.perform(PerformAction::StopAll);
            }
        }
        if new {
            self.request_action(PendingAction::New);
        }
        if open {
            self.open_dialog();
        }
        if save_as {
            self.save_project(true);
        } else if save {
            self.save_project(false);
        }
    }

    fn prompts(&mut self, ctx: &egui::Context) {
        if let Some(action) = self.pending_action.clone() {
            let title = self.project_title();
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Save changes to {title}?"));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() && self.save_project(false) {
                            self.pending_action = None;
                            self.perform_action(action.clone());
                        }
                        if ui.button("Don’t save").clicked() {
                            if self.project_path.is_none() && !self.takes.is_empty() {
                                self.delete_prompt = Some(action.clone());
                            } else {
                                self.pending_action = None;
                                self.clear_recovery();
                                self.perform_action(action.clone());
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_action = None;
                        }
                    });
                });
        }

        if let Some(action) = self.delete_prompt.clone() {
            egui::Window::new("Recordings")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Also delete {} recordings?", self.takes.len()));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            let message = trash_untitled_takes(&self.config_dir);
                            self.takes.clear();
                            self.delete_prompt = None;
                            self.pending_action = None;
                            self.clear_recovery();
                            self.perform_action(action.clone());
                            self.status = Some(message);
                        }
                        if ui.button("Keep").clicked() {
                            let message = match keep_untitled_takes(
                                &self.config_dir,
                                &chrono::Local::now().format("%Y-%m-%d %H.%M").to_string(),
                            ) {
                                Ok(Some(dir)) => {
                                    format!("Kept the recordings in {}.", dir.display())
                                }
                                Ok(None) => "No recordings to keep.".to_string(),
                                Err(err) => format!(
                                    "Couldn’t move the recordings out of the way: {err}. They’re still in the Untitled recordings folder."
                                ),
                            };
                            self.delete_prompt = None;
                            self.pending_action = None;
                            self.clear_recovery();
                            self.perform_action(action.clone());
                            self.status = Some(message);
                        }
                    });
                });
        }

        if let Some(prompt) = self.recovery_prompt.clone() {
            let title = prompt
                .project_dir
                .as_ref()
                .and_then(|dir| dir.file_stem())
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_string());
            egui::Window::new("Recovered project")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Mononym closed before {title} was saved. Restore the unsaved changes?"
                    ));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Restore").clicked() {
                            // The restored changes are still unsaved: compare
                            // against what is on disk, and keep the recovery
                            // file until they are saved.
                            let on_disk = match &prompt.project_dir {
                                Some(dir) => project::load_project(dir).ok(),
                                None => Some(default_project()),
                            };
                            self.apply_project(prompt.project.clone(), prompt.project_dir.clone());
                            if let Some(on_disk) = on_disk {
                                self.saved_project = on_disk;
                            }
                            self.recovery_prompt = None;
                        }
                        if ui.button("Discard").clicked() {
                            let _ = std::fs::remove_file(&prompt.path);
                            self.recovery_prompt = None;
                        }
                    });
                });
        }
    }

    fn missing_banner(&mut self, ui: &mut egui::Ui, missing: usize) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} {} missing",
                    missing,
                    if missing == 1 {
                        "sample is"
                    } else {
                        "samples are"
                    }
                ))
                .color(PLAYHEAD)
                .size(12.0),
            );
            if ui.button("Find samples…").clicked() {
                self.find_samples();
            }
        });
    }

    fn find_samples(&mut self) {
        let Some(dir) = rfd::FileDialog::new()
            .set_title("Find missing samples")
            .pick_folder()
        else {
            return;
        };
        let mut files = Vec::new();
        collect_files(&dir, &mut files);

        let project_dir = self.project_path.clone();
        let mut found = 0;
        for name in self.missing_samples() {
            let Some(entry) = self.registry.get(&name).cloned() else {
                continue;
            };
            let candidate = files.iter().find(|candidate| {
                let name_matches = candidate.file_name().is_some_and(|file| {
                    file.to_string_lossy() == entry.original_name
                        || candidate
                            .file_stem()
                            .is_some_and(|stem| stem.to_string_lossy() == entry.name)
                });
                name_matches
                    && match &entry.hash {
                        Some(wanted) => project::sha256_file(candidate).as_ref() == Some(wanted),
                        None => true,
                    }
            });
            let Some(candidate) = candidate else {
                continue;
            };
            // A saved project gets its copy back at once; otherwise the next
            // save copies it in.
            let mut path = candidate.clone();
            if let (Some(project_dir), Some(file)) = (&project_dir, &entry.file) {
                let target = project_dir.join(file);
                if project::copy_atomic(candidate, &target).is_ok() {
                    path = target;
                }
            }
            match mononym_engine::load_sample(&path) {
                Ok(data) => {
                    if let Some((id, data)) = self.registry.relink(&name, data)
                        && let Some(engine) = &mut self.engine
                    {
                        let _ = engine.set_sample(id, Some(data));
                    }
                    found += 1;
                }
                Err(err) => self.status = Some(err.to_string()),
            }
        }
        if found > 0 {
            // Tracks that were silent can now play their sample.
            self.push_rhythm();
            self.push_all_voices();
        }
        let still_missing = self.missing_samples().len();
        self.status = Some(match (found, still_missing) {
            (0, _) => format!(
                "None of the missing samples are in {}. Try another folder.",
                dir.display()
            ),
            (_, 0) => "Found every missing sample.".to_string(),
            (found, left) => {
                format!("Found {found}; {left} still missing. Try another folder for the rest.")
            }
        });
    }
}

/// The layout a brand-new project starts with.
fn default_project() -> Project {
    let mut project = Project::default();
    project.rhythm_tracks = (0..3)
        .map(|index| project::RhythmTrack {
            name: format!("Track {}", index + 1),
            colour: index,
            ..project::RhythmTrack::default()
        })
        .collect();
    project.rolls = vec![
        Roll {
            name: "Roll 1".to_string(),
            colour: 0,
            voice: "sine".to_string(),
            steps: 16,
            note_length: 2,
            ..Roll::default()
        },
        Roll {
            name: "Roll 2".to_string(),
            colour: 1,
            voice: "triangle".to_string(),
            steps: 16,
            note_length: 1,
            ..Roll::default()
        },
    ];
    project.chord_tracks = vec![project::ChordTrack::default()];
    project
}

impl MononymApp {
    fn recordings_dir(&self) -> PathBuf {
        match &self.project_path {
            Some(dir) => dir.join("recordings"),
            None => self.config_dir.join("recordings").join("untitled"),
        }
    }

    fn next_take(&self) -> (u32, PathBuf) {
        let dir = self.recordings_dir();
        let number = next_take_number(&dir);
        let path = dir.join(format!("{} - take {number}.wav", self.project_title()));
        (number, path)
    }

    /// Starts closing a take (if one is running) before the window closes.
    fn begin_quit(&mut self) {
        if self.capture.is_some() {
            self.stop_recording();
            self.status = Some("Finishing the recording…".to_string());
            self.quit_deadline
                .get_or_insert(Instant::now() + std::time::Duration::from_secs(5));
        } else {
            self.closing = true;
        }
    }

    fn start_recording(&mut self) {
        if self.capture.is_some() || self.engine.is_none() {
            return;
        }
        let (number, path) = self.next_take();
        let Some(engine) = &mut self.engine else {
            return;
        };
        match engine.start_capture(path) {
            Ok(take) => {
                // Claim the number so it is never reused, even if the take is
                // later deleted or renamed.
                if let Some(dir) = take.path.parent() {
                    let _ = write_take_counter(dir, number);
                }
                self.capture = Some(take);
                self.armed = false;
                self.recording_started = Some(Instant::now());
            }
            Err(err) => {
                self.status = Some(format!(
                    "Couldn’t start recording: {err}. Playback carries on."
                ))
            }
        }
    }

    fn stop_recording(&mut self) {
        if let Some(engine) = &mut self.engine {
            let _ = engine.stop_capture();
        }
    }

    /// Shows the status message for about 8 seconds, then clears it.
    fn track_status(&mut self, ctx: &egui::Context) {
        const STATUS_SECONDS: f32 = 8.0;
        if self.status != self.status_seen {
            self.status_seen = self.status.clone();
            self.status_since = self.status.as_ref().map(|_| Instant::now());
        }
        if let Some(since) = self.status_since {
            let elapsed = since.elapsed().as_secs_f32();
            if elapsed >= STATUS_SECONDS {
                self.status = None;
                self.status_seen = None;
                self.status_since = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f32(
                    STATUS_SECONDS - elapsed,
                ));
            }
        }
    }

    /// If the sound output has gone away, stops playback and closes any take.
    fn check_device(&mut self, ctx: &egui::Context) {
        let lost = self
            .engine
            .as_ref()
            .is_some_and(|engine| engine.device_lost());
        if !lost || self.device_lost_handled {
            return;
        }
        self.device_lost_handled = true;
        let was_recording = self.capture.is_some();
        self.stop_recording();
        self.playing = false;
        self.armed = false;
        self.playing_take = None;
        self.status = Some(if was_recording {
            "The sound output was disconnected. Your recording up to that point is saved. Reconnect it and restart Mononym to keep playing.".to_string()
        } else {
            "The sound output was disconnected. Reconnect it and restart Mononym to keep playing."
                .to_string()
        });
        ctx.request_repaint();
    }

    fn toggle_record(&mut self) {
        if self.capture.is_some() {
            self.stop_recording();
        } else if self.playing {
            self.start_recording();
        } else {
            self.armed = !self.armed;
        }
    }

    fn poll_capture(&mut self) {
        self.poll_take_load();
        let finished = self
            .capture
            .as_ref()
            .is_some_and(|take| take.shared.finished());
        if !finished {
            return;
        }
        let Some(take) = self.capture.take() else {
            return;
        };
        if let Some(error) = take.shared.error() {
            self.status = Some(format!(
                "Recording stopped: {error}. The take so far is saved."
            ));
        }
        self.recording_started = None;
        let path = take.path.clone();
        let gaps = take.shared.dropped_blocks() > 0;
        self.takes = list_takes(&self.recordings_dir(), &self.take_names);
        if gaps && let Some(entry) = self.takes.iter_mut().find(|entry| entry.path == path) {
            entry.may_have_gaps = true;
        }
    }

    fn record_controls(&mut self, ui: &mut egui::Ui) {
        let recording = self.capture.is_some();
        let red = RECORD;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
        let painter = ui.painter_at(rect);
        if recording {
            let pulse = 0.5 + 0.5 * (ui.input(|input| input.time) as f32 * 2.0).sin();
            painter.circle_stroke(
                rect.center(),
                9.0 + pulse * 2.0,
                Stroke::new(1.0_f32, red.gamma_multiply(0.4)),
            );
        }
        if recording || self.armed {
            painter.circle_filled(rect.center(), 6.5, red);
        } else {
            painter.circle_stroke(rect.center(), 6.5, Stroke::new(1.5_f32, red));
        }
        if response.on_hover_text("Record (R)").clicked() {
            self.toggle_record();
        }

        if let Some(started) = self.recording_started {
            let secs = started.elapsed().as_secs();
            ui.label(
                RichText::new(format!("{}:{:02}", secs / 60, secs % 60))
                    .color(red)
                    .monospace(),
            );
        } else if self.armed {
            ui.label(RichText::new("Armed").color(red).size(12.0));
        }

        let takes = self.takes.len();
        if ui
            .selectable_label(self.takes_open, format!("Takes {takes}"))
            .clicked()
        {
            self.takes_open = !self.takes_open;
        }
    }

    fn meter_controls(&mut self, ui: &mut egui::Ui) {
        if let Some(meter) = &self.meter {
            let (left, right) = meter.take();
            update_hold(&mut self.meter_hold[0], &mut self.meter_hold_at[0], left);
            update_hold(&mut self.meter_hold[1], &mut self.meter_hold_at[1], right);
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(54.0, 13.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        for (channel, hold) in self.meter_hold.iter().enumerate() {
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left(), rect.top() + channel as f32 * 7.0),
                egui::vec2(rect.width(), 5.0),
            );
            painter.rect_filled(bar, 2.0, INPUT);
            let db = dbfs(*hold);
            let fraction = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let color = if db > 0.0 {
                Color32::from_rgb(0xE8, 0x4A, 0x4A)
            } else if db > -6.0 {
                PLAYHEAD
            } else {
                SECONDARY
            };
            painter.rect_filled(
                egui::Rect::from_min_size(
                    bar.min,
                    egui::vec2(bar.width() * fraction, bar.height()),
                ),
                2.0,
                color,
            );
        }
        let clipped = self.meter.as_ref().is_some_and(|meter| meter.clipped());
        let (dot, dot_response) =
            ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::click());
        ui.painter().circle_filled(
            dot.center(),
            3.5,
            if clipped {
                Color32::from_rgb(0xE8, 0x4A, 0x4A)
            } else {
                HINT
            },
        );
        if clipped
            && dot_response.clicked()
            && let Some(meter) = &self.meter
        {
            meter.clear_clip();
        }

        ui.label(RichText::new("Master").color(SECONDARY).size(12.0));
        if number_field(
            ui,
            egui::DragValue::new(&mut self.master_db)
                .range(-24.0..=6.0)
                .speed(0.5)
                .suffix(" dB"),
        )
        .changed()
        {
            if let Some(engine) = &mut self.engine {
                let _ = engine.set_master_volume(self.master_db);
            }
        }
    }

    fn takes_window(&mut self, ctx: &egui::Context) {
        if !self.takes_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Takes")
            .open(&mut open)
            .resizable(true)
            .default_width(460.0)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 64.0])
            .show(ctx, |ui| {
                self.takes_list(ui);
            });
        self.takes_open = open;
    }

    fn takes_list(&mut self, ui: &mut egui::Ui) {
        if self.takes.is_empty() {
            ui.label(RichText::new("No takes yet.").color(SECONDARY));
            return;
        }
        let mut play = None;
        let mut reveal = None;
        let mut delete = None;
        let mut commit_rename = None;

        egui::Grid::new("takes_grid")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                ui.label(RichText::new("Name").color(SECONDARY).size(11.0));
                ui.label(RichText::new("Length").color(SECONDARY).size(11.0));
                ui.label(RichText::new("Recorded").color(SECONDARY).size(11.0));
                ui.label(RichText::new("").color(SECONDARY).size(11.0));
                ui.end_row();

                for index in 0..self.takes.len() {
                    let take = self.takes[index].clone();
                    if self.renaming_take == Some(index) {
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.takes[index].name)
                                .desired_width(150.0),
                        );
                        if response.lost_focus()
                            || ui.input(|input| input.key_pressed(egui::Key::Enter))
                        {
                            commit_rename = Some(index);
                        }
                    } else {
                        let label = ui.add(
                            egui::Label::new(RichText::new(&take.name).color(TEXT))
                                .truncate()
                                .sense(egui::Sense::click()),
                        );
                        if label.double_clicked() {
                            self.renaming_take = Some(index);
                        }
                        if take.may_have_gaps {
                            ui.label(RichText::new("may have gaps").color(PLAYHEAD).size(10.0));
                        }
                    }
                    ui.label(
                        RichText::new(format!(
                            "{}:{:02}",
                            take.seconds as u64 / 60,
                            take.seconds as u64 % 60
                        ))
                        .color(SECONDARY)
                        .monospace(),
                    );
                    ui.label(RichText::new(&take.recorded).color(HINT).size(11.0));
                    ui.horizontal(|ui| {
                        let playing = self.playing_take.as_ref() == Some(&take.path);
                        if ui.small_button(if playing { "■" } else { "▶" }).clicked() {
                            play = Some((take.path.clone(), playing));
                        }
                        if ui.small_button("Find").clicked() {
                            reveal = Some(take.path.clone());
                        }
                        let armed = self.delete_take_armed == Some(index);
                        if ui
                            .small_button(if armed { "sure?" } else { "Delete" })
                            .clicked()
                        {
                            if armed {
                                delete = Some((index, take.path.clone()));
                            } else {
                                self.delete_take_armed = Some(index);
                            }
                        }
                    });
                    ui.end_row();
                }
            });

        if let Some((path, playing)) = play {
            if playing {
                self.stop_take();
            } else {
                self.start_take(&path);
            }
        }
        if let Some(path) = reveal {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn();
        }
        if let Some((index, path)) = delete {
            match trash::delete(&path) {
                Ok(()) => {
                    self.takes.remove(index);
                    self.delete_take_armed = None;
                }
                Err(err) => self.status = Some(format!("Couldn’t delete the take: {err}")),
            }
        }
        if let Some(index) = commit_rename {
            self.renaming_take = None;
            self.rename_take(index);
        }
    }

    fn start_take(&mut self, path: &Path) {
        // A take and Mononym's own playback are mutually exclusive.
        if self.playing {
            self.toggle_playing();
        }
        if self.take_loading.as_ref().is_some_and(|(p, _)| p == path) {
            return;
        }
        // Decode on a background thread; long takes would stall the UI.
        let (tx, rx) = std::sync::mpsc::channel();
        let file = path.to_path_buf();
        let ctx = self.egui_ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("mononym-take-load".to_string())
            .spawn(move || {
                let result = mononym_engine::load_take(&file).map_err(|err| err.to_string());
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.take_loading = Some((path.to_path_buf(), rx));
                self.status = Some("Loading the take…".to_string());
            }
            Err(err) => self.status = Some(format!("Couldn’t play the take: {err}")),
        }
    }

    fn poll_take_load(&mut self) {
        let Some((path, rx)) = &self.take_loading else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("the file couldn’t be read".to_string())
            }
        };
        let path = path.clone();
        self.take_loading = None;
        match result {
            Ok(sample) => {
                let data = Arc::new(sample);
                if let Some(engine) = &mut self.engine {
                    let _ = engine.play_take(Arc::clone(&data));
                }
                self.playing_take = Some(path);
                self.playing_take_data = Some(data);
                self.status = None;
            }
            Err(err) => self.status = Some(format!("Couldn’t play the take: {err}")),
        }
    }

    fn stop_take(&mut self) {
        self.take_loading = None;
        if let Some(engine) = &mut self.engine {
            let _ = engine.stop_take();
        }
        self.playing_take = None;
        self.playing_take_data = None;
    }

    fn rename_take(&mut self, index: usize) {
        let display = self.takes[index].name.clone();
        let stem = sanitize_file_name(&display);
        let old = self.takes[index].path.clone();
        let file_name = old
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem.is_empty() {
            self.takes[index].name = self
                .take_names
                .iter()
                .find(|(file, _)| file == &file_name)
                .map(|(_, display)| display.clone())
                .unwrap_or_else(|| take_display_name(&file_name));
            self.status = Some("A take needs a name. Type one and press Enter.".to_string());
            return;
        }
        let Some(dir) = old.parent() else {
            return;
        };
        if old.file_name().and_then(|name| name.to_str()) == Some(&format!("{stem}.wav")) {
            return;
        }
        let new_path = unique_wav_path(dir, &stem);
        match std::fs::rename(&old, &new_path) {
            Ok(()) => {
                let new_name = new_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // If the name was taken, show the name the file really has.
                let shown = if new_name == format!("{stem}.wav") {
                    display
                } else {
                    new_name
                        .strip_suffix(".wav")
                        .unwrap_or(&new_name)
                        .to_string()
                };
                self.takes[index].path = new_path;
                self.takes[index].name = shown.clone();
                self.take_names.retain(|(file, _)| file != &file_name);
                self.take_names.push((new_name, shown));
            }
            Err(err) => {
                self.status = Some(format!("Couldn’t rename the take: {err}"));
            }
        }
    }
}

/// Tracks a peak with a 1.5 s hold.
fn update_hold(hold: &mut f32, at: &mut Instant, peak: f32) {
    if peak > *hold {
        *hold = peak;
        *at = Instant::now();
    } else if at.elapsed().as_secs_f32() > 1.5 {
        *hold = peak;
    }
}

const NEW: KeyboardShortcut = KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::N);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
const SAVE_AS: KeyboardShortcut = KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    egui::Key::S,
);

/// A shortcut as its platform writes it: "⇧⌘S" on a Mac, "Ctrl+Shift+S" elsewhere.
fn shortcut_label(shortcut: &KeyboardShortcut, is_mac: bool) -> String {
    let names = if is_mac {
        egui::ModifierNames::SYMBOLS
    } else {
        egui::ModifierNames::NAMES
    };
    shortcut.format(&names, is_mac)
}

/// Keeps a rename from breaking paths, on Windows too: a project may move
/// between computers.
fn sanitize_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .trim()
        .to_string()
}

/// Lists the takes in a folder, newest first.
fn list_takes(dir: &Path, names: &[(String, String)]) -> Vec<TakeEntry> {
    let mut takes: Vec<(std::time::SystemTime, TakeEntry)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("wav") {
            continue;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let seconds = hound::WavReader::open(&path)
            .ok()
            .map(|reader| {
                let spec = reader.spec();
                reader.len() as f32 / spec.channels as f32 / spec.sample_rate as f32
            })
            .unwrap_or(0.0);
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        let recorded = chrono::DateTime::<chrono::Local>::from(modified)
            .format("%b %d, %H:%M")
            .to_string();
        let name = names
            .iter()
            .find(|(file, _)| file == &file_name)
            .map(|(_, display)| display.clone())
            .unwrap_or_else(|| take_display_name(&file_name));
        takes.push((
            modified,
            TakeEntry {
                path,
                name,
                seconds,
                recorded,
                may_have_gaps: false,
            },
        ));
    }
    takes.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    takes.into_iter().map(|(_, take)| take).collect()
}

fn take_display_name(file_name: &str) -> String {
    let stem = file_name.strip_suffix(".wav").unwrap_or(file_name);
    match stem.rsplit(" - take ").next() {
        Some(number) if number.parse::<u32>().is_ok() => format!("Take {number}"),
        _ => stem.to_string(),
    }
}

/// Repairs `.wav.part` files left by a crash and renames them "(recovered)".
fn recover_parts(dir: &Path) -> Vec<String> {
    let mut messages = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return messages;
    };
    let mut parts: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".wav.part"))
        })
        .collect();
    parts.sort();
    for path in parts {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        match repair_part(&path) {
            Ok(target) => messages.push(format!("Recovered a take as {}", target.display())),
            Err(why) => messages.push(format!(
                "Couldn’t repair {name}: {why}. The file was left as it was."
            )),
        }
    }
    messages
}

/// Repairs one part without reading it into memory: finds the `data` chunk,
/// trims a half-written last frame, patches the sizes and renames it.
fn repair_part(path: &Path) -> Result<PathBuf, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let io = |err: std::io::Error| err.to_string();
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(io)?;
    let len = file.metadata().map_err(io)?.len();
    let mut head = [0u8; 12];
    if len < 12
        || file.read_exact(&mut head).is_err()
        || &head[0..4] != b"RIFF"
        || &head[8..12] != b"WAVE"
    {
        return Err("it isn’t a WAV file".to_string());
    }
    let mut offset = 12u64;
    let mut block_align = 0u64;
    let data_start = loop {
        if offset + 8 > len {
            return Err("there is no audio in it".to_string());
        }
        file.seek(SeekFrom::Start(offset)).map_err(io)?;
        let mut chunk = [0u8; 8];
        file.read_exact(&mut chunk).map_err(io)?;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        match &chunk[0..4] {
            b"data" => break offset + 8,
            b"fmt " => {
                if size < 16 {
                    return Err("its format header is damaged".to_string());
                }
                let mut fmt = [0u8; 16];
                file.read_exact(&mut fmt).map_err(io)?;
                block_align = u16::from_le_bytes([fmt[12], fmt[13]]) as u64;
            }
            _ => {}
        }
        offset += 8 + size + (size & 1);
    };
    if block_align == 0 {
        return Err("it has no usable format header".to_string());
    }
    let data_len = (len - data_start) / block_align * block_align;
    if data_len == 0 {
        return Err("there is no audio in it".to_string());
    }
    let riff_size = data_start - 8 + data_len;
    let (Ok(riff_size), Ok(data_size)) = (u32::try_from(riff_size), u32::try_from(data_len)) else {
        return Err("it is too big for a WAV file (over 4 GB)".to_string());
    };
    file.set_len(data_start + data_len).map_err(io)?;
    file.seek(SeekFrom::Start(4)).map_err(io)?;
    file.write_all(&riff_size.to_le_bytes()).map_err(io)?;
    file.seek(SeekFrom::Start(data_start - 4)).map_err(io)?;
    file.write_all(&data_size.to_le_bytes()).map_err(io)?;
    file.sync_all().map_err(io)?;
    drop(file);

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".wav.part").unwrap_or(&name);
    let dir = path.parent().unwrap_or(Path::new("."));
    let target = unique_wav_path(dir, &format!("{stem} (recovered)"));
    std::fs::rename(path, &target).map_err(io)?;
    Ok(target)
}

/// `<stem>.wav` in `dir`, or `<stem> (2).wav`, `(3)`, ... if that exists.
fn unique_wav_path(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.wav"));
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| dir.join(format!("{stem} ({n}).wav")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

const TAKE_COUNTER: &str = ".take-counter";

/// The number in a take's file name ("X - take 12.wav", "... .wav.part").
fn take_number_of(file_name: &str) -> Option<u32> {
    let (_, rest) = file_name.rsplit_once(" - take ")?;
    rest.split(['.', ' ']).next()?.parse().ok()
}

fn highest_take_number(dir: &Path) -> u32 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| take_number_of(&entry.file_name().to_string_lossy()))
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

fn read_take_counter(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join(TAKE_COUNTER))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Records the highest take number used in this folder (atomic write).
fn write_take_counter(dir: &Path, number: u32) -> std::io::Result<()> {
    use std::io::Write;
    let temp = dir.join(format!("{TAKE_COUNTER}.tmp"));
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(number.to_string().as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temp, dir.join(TAKE_COUNTER))
}

/// The next take number: past both the counter and any take still on disk.
fn next_take_number(dir: &Path) -> u32 {
    read_take_counter(dir).max(highest_take_number(dir)) + 1
}

/// When Untitled takes move into a project, its counter comes too.
fn carry_take_counter(old_dir: &Path, new_dir: &Path) {
    let counter = read_take_counter(old_dir).max(read_take_counter(new_dir));
    if counter > 0 {
        let _ = write_take_counter(new_dir, counter);
    }
}

/// Moves the Untitled takes to the Trash. Returns a status message.
fn trash_untitled_takes(config_dir: &Path) -> String {
    let dir = config_dir.join("recordings").join("untitled");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return "No recordings to delete.".to_string();
    };
    let (mut done, mut failed) = (0, 0);
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.file_name().is_some_and(|name| name == TAKE_COUNTER) {
            continue;
        }
        match trash::delete(&path) {
            Ok(()) => done += 1,
            Err(_) => failed += 1,
        }
    }
    if failed == 0 {
        format!("Moved {done} recordings to the Trash.")
    } else {
        format!(
            "Moved {done} recordings to the Trash, but {failed} couldn’t be moved. They’re still in {}.",
            dir.display()
        )
    }
}

/// Moves the Untitled recordings folder to `kept <stamp>` next to it, so the
/// next Untitled project doesn't adopt them. Returns the new folder.
fn keep_untitled_takes(config_dir: &Path, stamp: &str) -> std::io::Result<Option<PathBuf>> {
    let recordings = config_dir.join("recordings");
    let dir = recordings.join("untitled");
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut target = recordings.join(format!("kept {stamp}"));
    let mut n = 2;
    while target.exists() {
        target = recordings.join(format!("kept {stamp} ({n})"));
        n += 1;
    }
    std::fs::rename(&dir, &target)?;
    Ok(Some(target))
}

fn config_dir() -> PathBuf {
    directories::BaseDirs::new()
        .map(|dirs| dirs.config_dir().join("Mononym"))
        .unwrap_or_else(|| PathBuf::from(".mononym-config"))
}

fn recent_path(config: &Path) -> PathBuf {
    config.join("recent.ron")
}

fn load_recent(config: &Path) -> Vec<PathBuf> {
    let mut recent: Vec<PathBuf> = std::fs::read_to_string(recent_path(config))
        .ok()
        .and_then(|text| ron::from_str(&text).ok())
        .unwrap_or_default();
    recent.retain(|path| path.exists());
    recent
}

fn save_recent(config: &Path, recent: &[PathBuf]) {
    let text =
        ron::ser::to_string_pretty(recent, ron::ser::PrettyConfig::default()).unwrap_or_default();
    let _ = project::write_atomic(&recent_path(config), &text);
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn segments(current: usize) -> usize {
    (current * 3).max(2)
}

fn dashed_rect(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let dash = 6.0;
    let gap = 4.0;
    let stroke = Stroke::new(1.0_f32, color);
    for (from, to) in [
        (rect.left_top(), rect.right_top()),
        (rect.right_top(), rect.right_bottom()),
        (rect.right_bottom(), rect.left_bottom()),
        (rect.left_bottom(), rect.left_top()),
    ] {
        let length = (to - from).length();
        let direction = (to - from) / length;
        let mut travelled = 0.0;
        while travelled < length {
            let end = (travelled + dash).min(length);
            painter.line_segment(
                [from + direction * travelled, from + direction * end],
                stroke,
            );
            travelled += dash + gap;
        }
    }
}

fn velocity_bar(ui: &mut egui::Ui, velocity: &mut f32, color: Color32) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(52.0, 10.0), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, INPUT);
    painter.rect_filled(
        egui::Rect::from_min_size(
            rect.min,
            egui::vec2(rect.width() * *velocity, rect.height()),
        ),
        3.0,
        color,
    );
    let mut changed = false;
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let value = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        if (*velocity - value).abs() > f32::EPSILON {
            *velocity = value;
            changed = true;
        }
    }
    changed
}

/// A roll's or chord track's level, mute and solo. Returns whether any
/// changed.
fn mix_controls(
    ui: &mut egui::Ui,
    level: &mut f32,
    muted: &mut bool,
    soloed: &mut bool,
    color: Color32,
) -> bool {
    ui.label("Level");
    let mut changed = velocity_bar(ui, level, color);
    for (on, label, hint) in [
        (muted, "M", "Mute"),
        (soloed, "S", "Solo: only what's soloed plays"),
    ] {
        let button =
            egui::Button::new(
                RichText::new(label)
                    .size(11.0)
                    .color(if *on { BG } else { TEXT }),
            )
            .fill(if *on { PLAYHEAD } else { INPUT })
            .min_size(egui::vec2(20.0, 20.0));
        if ui.add(button).on_hover_text(hint).clicked() {
            *on = !*on;
            changed = true;
        }
    }
    changed
}

/// How the browser lists a folder's samples: without the prefix a pack's
/// names share. Sounds the person recorded keep the names they gave them, or
/// "clap" and "clap 2" would be "clap" and "2".
fn folder_labels(folder: &Path, names: Vec<String>) -> Vec<String> {
    if folder.ends_with(sound_recorder::FOLDER) {
        names
    } else {
        short_sample_names(&names)
    }
}

/// Strips the prefix shared by every sample in a bank, e.g.
/// "30 Strings To Tape TOM 1501 F#0" -> "F#0".
fn short_sample_names(names: &[String]) -> Vec<String> {
    let Some(first) = names.first() else {
        return Vec::new();
    };
    let mut prefix = first.clone();
    for name in &names[1..] {
        while !name.starts_with(&prefix) {
            prefix.pop();
            if prefix.is_empty() {
                break;
            }
        }
    }
    // Only cut at a word boundary, so "Snare 01" and "Snare 02" become "01"
    // and "02", never "1" and "2".
    let is_boundary = |c: char| matches!(c, ' ' | '-' | '_' | '.');
    while !prefix.is_empty() {
        let ends_on_boundary = prefix.ends_with(is_boundary);
        let next_is_boundary = names
            .iter()
            .all(|name| name[prefix.len()..].chars().next().is_none_or(is_boundary));
        if ends_on_boundary || next_is_boundary {
            break;
        }
        prefix.pop();
    }
    names
        .iter()
        .map(|name| {
            let rest = name
                .strip_prefix(&prefix)
                .unwrap_or(name)
                .trim_start_matches([' ', '-', '_', '.']);
            if rest.is_empty() {
                name.clone()
            } else {
                rest.to_string()
            }
        })
        .collect()
}

impl eframe::App for MononymApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut steps = [None; MAX_TRACKS];
        if let Some(engine) = &mut self.engine {
            // Frees whatever the audio thread has finished with.
            engine.collect_garbage();
            for (track, slot) in steps.iter_mut().enumerate() {
                *slot = engine.current_step(track);
            }
        }
        self.current_step = steps;
        self.drop_hover = self.drop_hover_next.take();
        if !std::mem::take(&mut self.sample_menu_open) {
            // Every sample menu has closed: the audition stops with it.
            self.stop_audition();
        }
        self.settle_chord_edits();
        self.poll_listening();
        if self.audition.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.shortcuts(ctx);
        self.drive_launchpad(ctx);
        self.drive_keyboard(ctx);
        self.collect_recorded_notes();
        self.autosave_if_due();
        self.poll_capture();

        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.handle_dropped(dropped);
        }

        // Space toggles transport from either view, unless a text field has focus.
        if !ctx.wants_keyboard_input()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space))
        {
            self.toggle_playing();
        }

        if self.playing || self.capture.is_some() || self.playing_take.is_some() {
            ctx.request_repaint();
        }

        if let Some(deadline) = self.quit_deadline {
            let done = self.capture.is_none() || Instant::now() >= deadline;
            if done {
                self.closing = true;
            } else {
                ctx.request_repaint();
            }
        }
        if self.closing {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.is_dirty() {
                self.pending_action = Some(PendingAction::Quit);
            } else {
                self.begin_quit();
            }
        }

        egui::TopBottomPanel::top("bar")
            .exact_height(56.0)
            .frame(
                egui::Frame::new()
                    .fill(TOP_BAR)
                    .inner_margin(egui::Margin::symmetric(14, 0)),
            )
            .show(ctx, |ui| {
                self.top_bar(ui);
            });

        self.check_device(ctx);
        self.track_status(ctx);
        // The bottom strip: messages, and the MIDI keyboard while there is one.
        let keyboard = self.keyboard.is_connected() && self.keyboard_roll().is_some();
        if self.status.is_some() || keyboard {
            egui::TopBottomPanel::bottom("status")
                .frame(
                    egui::Frame::new()
                        .fill(TOP_BAR)
                        .inner_margin(egui::Margin::symmetric(12, 4)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if keyboard {
                            self.keyboard_menu(ui);
                        }
                        let Some(status) = self.status.clone() else {
                            return;
                        };
                        ui.label(RichText::new(&status).color(ERROR).size(12.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(RichText::new("×").size(14.0)).frame(false))
                                .on_hover_text("Dismiss")
                                .clicked()
                            {
                                self.status = None;
                            }
                        });
                    });
                });
        }

        if self.library.open {
            // The browser counts as an open sample menu: its audition plays
            // on while it's open.
            self.sample_menu_open = true;
            egui::SidePanel::right("samples")
                .resizable(true)
                .default_width(BROWSER_WIDTH)
                .width_range(BROWSER_WIDTH..=420.0)
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(10, 8)),
                )
                .show(ctx, |ui| {
                    self.sample_browser(ui);
                });
        }

        if self.view == View::Rhythm {
            // Four lanes at full height; more share it, to leave room for the
            // track table.
            let default_height = 24.0 + 32.0 * self.rhythm.len().clamp(1, 4) as f32 + 16.0;
            let mut panel = egui::TopBottomPanel::bottom("lanes").frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(8, 6)),
            );
            panel = match self.lanes_height_override.take() {
                Some(height) => panel.exact_height(height),
                None => panel
                    .resizable(true)
                    .min_height(70.0)
                    .max_height((ctx.screen_rect().height() * 0.28).max(120.0))
                    .default_height(default_height),
            };
            let response = panel.show(ctx, |ui| {
                self.lanes_panel(ui);
            });
            self.lanes_height = response.response.rect.height();
        }

        let missing = self.missing_samples().len();
        if missing > 0 {
            egui::TopBottomPanel::top("missing")
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(egui::Margin::symmetric(12, 4)),
                )
                .show(ctx, |ui| {
                    self.missing_banner(ui, missing);
                });
        }

        match self.view {
            View::Rhythm => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(8, 8)),
                    )
                    .show(ctx, |ui| {
                        self.rhythm_view(ui);
                    });
            }
            View::Rolls => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(12, 8)),
                    )
                    .show(ctx, |ui| {
                        self.rolls_view(ui);
                    });
            }
            View::Chords => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(12, 8)),
                    )
                    .show(ctx, |ui| {
                        self.chords_view(ui);
                    });
            }
            View::Perform => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG)
                            .inner_margin(egui::Margin::symmetric(12, 10)),
                    )
                    .show(ctx, |ui| {
                        self.perform_view(ui);
                    });
            }
        }
        self.rename_window(ctx);
        self.scene_save_window(ctx);
        self.clip_delete_window(ctx);
        self.sequence_window(ctx);

        self.prompts(ctx);
        self.takes_window(ctx);
        self.sound_recorder_window(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.launchpad.disconnect();
    }
}

fn main() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 760.0])
        .with_min_inner_size([1280.0, 760.0]);
    // On a Mac the icon comes from the app bundle.
    #[cfg(windows)]
    let viewport = viewport.with_icon(
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/mononym-256.png"))
            .expect("the built-in icon is a valid PNG"),
    );
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Mononym",
        options,
        Box::new(|cc| Ok(Box::new(MononymApp::new(cc)))),
    )
}

#[cfg(test)]
mod perform_tests {
    use super::*;

    #[test]
    fn roll_clips_save_into_scenes_and_deleting_stops_them() {
        let mut roll = RollTrackState::new("Roll 1", 0, Waveform::Sine, 2);
        assert_eq!(roll.clip_label(0), "16 steps");
        roll.clips[3] = Some(RollClipState {
            steps: 12,
            notes: vec![NoteEvent::new(0, 2, 4, 100)],
        });
        roll.clip_names[3] = Some("Bass line".to_string());
        assert_eq!(roll.clip_label(3), "Bass line");
        roll.launched = Some(3);
        roll.save_scene(2);
        roll.save_scene(5);
        assert_eq!(roll.scene_pick(2), Some(3));
        assert_eq!(roll.scenes_using(3), vec![2, 5]);
        roll.selected = 3;
        assert_eq!(roll.steps(), 12);
        roll.delete_clip(3);
        assert_eq!(roll.scene_pick(2), None);
        assert_eq!(roll.launched, None);
        assert!(roll.notes().is_empty(), "an empty slot has no notes");
        assert_eq!(roll.steps(), 16);
    }

    #[test]
    fn a_roll_mix_carries_level_mute_and_solo() {
        let mut roll = RollTrackState::new("Roll 1", 0, Waveform::Sine, 2);
        roll.level = 1.7;
        roll.soloed = true;
        assert_eq!(
            roll.mix(),
            RollMix {
                level: 1.0,
                muted: false,
                soloed: true,
            }
        );
    }

    #[test]
    fn deleting_a_clip_in_scenes_names_them() {
        let scenes = ["Scene 1".to_string(), "Scene 4".to_string()];
        assert_eq!(
            clip_delete_message("3.1", None, &scenes, "Euclid 3"),
            "Clip 3.1 is in Scene 1 and Scene 4. Delete it? Those scenes will stop Euclid 3."
        );
        assert_eq!(
            clip_delete_message("2.3", Some("Fast kick"), &scenes[..1], "Euclid 2"),
            "Clip 2.3 (Fast kick) is in Scene 1. Delete it? That scene will stop Euclid 2."
        );
        let three = [
            "Intro".to_string(),
            "Drop".to_string(),
            "Scene 4".to_string(),
        ];
        assert_eq!(and_list(&three), "Intro, Drop and Scene 4");
    }

    #[test]
    fn scene_summary_lists_clip_addresses() {
        assert_eq!(clip_address(1, 2), "2.3");
        assert_eq!(scene_summary(&[Some(0), Some(2), Some(1)]), "1.1 2.3 3.2");
        assert_eq!(scene_summary(&[None, Some(4), None]), "2.5");
        assert_eq!(scene_summary(&[None, None]), "Empty");
    }

    #[test]
    fn copies_count_up_from_two() {
        assert_eq!(copy_name(None, &[]), None);
        assert_eq!(
            copy_name(Some("Fast kick"), &["Fast kick"]).as_deref(),
            Some("Fast kick 2")
        );
        assert_eq!(
            copy_name(Some("Fast kick 2"), &["Fast kick", "Fast kick 2"]).as_deref(),
            Some("Fast kick 3")
        );
        assert_eq!(
            copy_name(Some("Fast kick"), &["Fast kick", "Fast kick 2"]).as_deref(),
            Some("Fast kick 3")
        );
        // Still 16 characters at most.
        let long = copy_name(Some("Sixteen chars ab"), &[]).unwrap();
        assert_eq!(long, "Sixteen chars 2");
        assert!(long.chars().count() <= project::MAX_NAME_CHARS);
    }

    #[test]
    fn a_clip_without_a_name_shows_its_pattern() {
        let hand = Cycle {
            steps: 16,
            pulses: 5,
            rotation: 3,
            by_hand: true,
            placed: Some(0b101_0000_1001_0000),
            ..DEFAULT_CYCLE
        };
        assert_eq!(clip_label(None, hand), "Hand 4/16");
        let cycle = Cycle {
            steps: 7,
            pulses: 5,
            rotation: 2,
            offset: 1,
            ..DEFAULT_CYCLE
        };
        assert_eq!(clip_label(None, cycle), "5/7 r2 +1");
        assert_eq!(clip_label(None, DEFAULT_CYCLE), "3/8");
        assert_eq!(clip_label(Some("Rim"), cycle), "Rim");
    }

    #[test]
    fn a_by_hand_clip_keeps_its_euclidean_numbers() {
        let mut clip = Cycle {
            steps: 16,
            pulses: 9,
            rotation: 12,
            ..DEFAULT_CYCLE
        };
        clip.set_by_hand(true);
        clip.steps = 4;
        clip = normalized(clip);
        assert_eq!((clip.pulses, clip.rotation), (9, 12));
        assert_eq!(engine_clip(clip).hand, clip.placed);
        clip.set_by_hand(false);
        clip = normalized(clip);
        assert_eq!((clip.pulses, clip.rotation), (4, 3));
        assert_eq!(engine_clip(clip).hand, None);
    }

    #[test]
    fn the_strip_says_how_a_clip_fits_the_bar() {
        assert_eq!(
            [48, 24, 12, 16].map(steps_per_bar),
            [8, 16, 32, 24],
            "8ths, 16ths, 32nds and 16th triplets"
        );
        assert_eq!(bar_fit(16, 16), "16 steps, 1 bar");
        assert_eq!(bar_fit(32, 16), "32 steps, 2 bars");
        assert_eq!(bar_fit(8, 16), "8 steps, twice a bar");
        assert_eq!(bar_fit(1, 16), "1 step, 16 times a bar");
        assert_eq!(bar_fit(7, 16), "7 steps, drifts against the bar");
    }

    #[test]
    fn every_step_in_the_strip_can_be_clicked() {
        for ticks in [48, 24, 12, 16] {
            for steps in 1..=32 {
                let cells = step_cells(steps, ticks, 735.0);
                assert_eq!(cells.len(), steps as usize);
                assert!(cells.last().unwrap().1 <= 735.0);
                for (step, (left, right)) in cells.iter().enumerate() {
                    assert!(right - left > 14.0, "{steps} steps of {ticks}");
                    for x in [*left, (left + right) / 2.0, *right] {
                        assert_eq!(nearest_step(&cells, x), Some(step as u32));
                    }
                }
            }
        }
    }

    #[test]
    fn a_scene_is_lit_only_when_exactly_its_mix_plays() {
        // 1.1 + 2.3 + stop, playing exactly that.
        assert!(scene_lit(&[
            (Some(0), Some(0)),
            (Some(2), Some(2)),
            (None, None)
        ]));
        // One track plays another clip.
        assert!(!scene_lit(&[(Some(0), Some(0)), (Some(1), Some(2))]));
        // A track the scene stops is still playing.
        assert!(!scene_lit(&[(Some(0), Some(0)), (Some(4), None)]));
        // An empty scene is never lit, even when everything is silent.
        assert!(!scene_lit(&[(None, None), (None, None)]));
    }

    #[test]
    fn saving_a_scene_keeps_each_tracks_playing_clip() {
        let mut track = EuclidTrackState::new(0);
        track.clips[2] = Some(DEFAULT_CYCLE);
        track.launched = Some(2);
        track.save_scene(4);
        assert_eq!(track.scene_pick(4), Some(2));
        track.launched = None;
        track.save_scene(4);
        assert_eq!(track.scene_pick(4), None, "a silent track is saved as stop");
    }

    #[test]
    fn deleting_a_clip_stops_the_scenes_that_used_it() {
        let mut track = EuclidTrackState::new(0);
        track.clips[3] = Some(DEFAULT_CYCLE);
        track.scene_clips = [Some(3), Some(0), Some(3), None, None, None, None, None];
        track.launched = Some(3);
        assert_eq!(track.scenes_using(3), vec![0, 2]);
        assert!(track.scenes_using(5).is_empty());
        track.delete_clip(3);
        assert_eq!(track.scene_clips[..3], [None, Some(0), None]);
        assert_eq!(track.launched, None);
        assert_eq!(track.scene_pick(1), Some(0));
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    fn short(names: &[&str]) -> Vec<String> {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        short_sample_names(&names)
    }

    #[test]
    fn only_cuts_at_word_boundaries() {
        assert_eq!(short(&["Snare 01", "Snare 02"]), ["01", "02"]);
        assert_eq!(short(&["Kick-a", "Kick-b"]), ["a", "b"]);
        assert_eq!(short(&["Kick_one", "Kick_two"]), ["one", "two"]);
        // No shared word: leave the names alone.
        assert_eq!(short(&["Snare", "Snore"]), ["Snare", "Snore"]);
        assert_eq!(short(&["Hat open", "Hat shut"]), ["open", "shut"]);
        assert_eq!(short(&["Hat", "Hat 2"]), ["Hat", "2"]);
    }

    #[test]
    fn recorded_sounds_keep_their_names() {
        let names = || vec!["clap".to_string(), "clap 2".to_string()];
        let folder = Path::new("/Music").join(sound_recorder::FOLDER);
        assert_eq!(folder_labels(&folder, names()), ["clap", "clap 2"]);
        assert_eq!(folder_labels(Path::new("/Packs"), names()), ["clap", "2"]);
    }

    #[test]
    fn long_shared_prefixes_and_single_names() {
        assert_eq!(
            short(&[
                "30 Strings To Tape TOM 1501 F#0",
                "30 Strings To Tape TOM 1501 G#0"
            ]),
            ["F#0", "G#0"]
        );
        assert_eq!(short(&["Clap"]), ["Clap"]);
        assert!(short(&[]).is_empty());
    }
}

#[cfg(test)]
mod take_tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mononym-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rename_never_overwrites() {
        let dir = temp("rename");
        assert_eq!(unique_wav_path(&dir, "Bass"), dir.join("Bass.wav"));
        std::fs::write(dir.join("Bass.wav"), b"a").unwrap();
        assert_eq!(unique_wav_path(&dir, "Bass"), dir.join("Bass (2).wav"));
        std::fs::write(dir.join("Bass (2).wav"), b"b").unwrap();
        assert_eq!(unique_wav_path(&dir, "Bass"), dir.join("Bass (3).wav"));
        assert_eq!(sanitize_file_name("  ../ "), "-");
        assert_eq!(sanitize_file_name("  "), "");
        assert_eq!(sanitize_file_name(" .. "), "");
        assert_eq!(
            sanitize_file_name("What? \"A*B\" <1|2>."),
            "What- -A-B- -1-2-"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shortcuts_read_the_way_each_platform_writes_them() {
        assert_eq!(shortcut_label(&SAVE_AS, true), "⇧⌘S");
        assert_eq!(shortcut_label(&SAVE_AS, false), "Ctrl+Shift+S");
        assert_eq!(shortcut_label(&NEW, false), "Ctrl+N");
    }

    #[test]
    fn take_numbers_are_never_reused() {
        let dir = temp("numbers");
        assert_eq!(next_take_number(&dir), 1);
        std::fs::write(dir.join("Song - take 1.wav"), b"").unwrap();
        std::fs::write(dir.join("Song - take 4.wav.part"), b"").unwrap();
        assert_eq!(next_take_number(&dir), 5);
        write_take_counter(&dir, 5).unwrap();
        // Delete the highest take and rename another: still 6.
        std::fs::remove_file(dir.join("Song - take 4.wav.part")).unwrap();
        std::fs::rename(dir.join("Song - take 1.wav"), dir.join("Bass.wav")).unwrap();
        assert_eq!(next_take_number(&dir), 6);
        assert_eq!(take_number_of("Song - take 12 (recovered).wav"), Some(12));
        assert_eq!(take_number_of("Bass.wav"), None);

        let project = temp("numbers-project");
        carry_take_counter(&dir, &project);
        assert_eq!(next_take_number(&project), 6);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn keeping_untitled_takes_moves_them_aside() {
        let config = temp("keep");
        let untitled = config.join("recordings").join("untitled");
        std::fs::create_dir_all(&untitled).unwrap();
        std::fs::write(untitled.join("Untitled - take 1.wav"), b"x").unwrap();
        let kept = keep_untitled_takes(&config, "2026-12-21 10.00")
            .unwrap()
            .unwrap();
        assert!(kept.join("Untitled - take 1.wav").exists());
        assert!(!untitled.exists());
        assert_eq!(keep_untitled_takes(&config, "x").unwrap(), None);
        let _ = std::fs::remove_dir_all(config);
    }

    fn crashed_wav(dir: &Path, name: &str, frames: usize, extra: &[u8]) -> PathBuf {
        let path = dir.join(name);
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..frames * 2 {
            writer.write_sample(i as f32 / 1000.0).unwrap();
        }
        writer.finalize().unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4..8].fill(0);
        let data = bytes.windows(4).position(|w| w == b"data").unwrap();
        bytes[data + 4..data + 8].fill(0);
        bytes.extend_from_slice(extra);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_crashed_part_is_repaired() {
        let dir = temp("recover");
        crashed_wav(&dir, "Song - take 1.wav.part", 100, &[1, 2, 3]);
        // A recovered file of that name already exists: it must survive.
        std::fs::write(dir.join("Song - take 1 (recovered).wav"), b"keep").unwrap();
        let messages = recover_parts(&dir);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].starts_with("Recovered"));
        let target = dir.join("Song - take 1 (recovered) (2).wav");
        assert_eq!(
            std::fs::read(dir.join("Song - take 1 (recovered).wav")).unwrap(),
            b"keep"
        );
        let reader = hound::WavReader::open(&target).unwrap();
        assert_eq!(reader.len(), 200);
        assert_eq!(reader.into_samples::<f32>().count(), 200);
        assert!(!dir.join("Song - take 1.wav.part").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_part_that_is_not_a_wav_is_left_alone() {
        let dir = temp("notwav");
        let path = dir.join("x.wav.part");
        std::fs::write(&path, b"hello this is not a riff file at all").unwrap();
        let messages = recover_parts(&dir);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("Couldn’t repair"), "{messages:?}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"hello this is not a riff file at all"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod roll_voice_tests {
    use super::*;

    #[test]
    fn note_names_round_trip() {
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(61), "C#4");
        assert_eq!(note_name(57), "A3");
        assert_eq!(note_name(24), "C1");
        for note in project::ROOT_NOTE_RANGE {
            assert_eq!(parse_note_name(&note_name(note)), Some(note));
        }
    }

    #[test]
    fn typed_note_names_are_read() {
        assert_eq!(parse_note_name("c4"), Some(60));
        assert_eq!(parse_note_name("F#3"), Some(54));
        assert_eq!(parse_note_name("Bb2"), Some(46));
        assert_eq!(parse_note_name(" A4 "), Some(69));
        assert_eq!(parse_note_name("72"), Some(72));
        assert_eq!(parse_note_name("H2"), None);
        assert_eq!(parse_note_name("C"), None);
        assert_eq!(parse_note_name(""), None);
    }

    #[test]
    fn a_sampled_roll_plays_its_registered_sample_at_its_root() {
        let mut registry = SampleRegistry::default();
        let data = Arc::new(SampleData {
            name: "Pluck".to_string(),
            samples: Arc::new(vec![0.5; 16]),
            sample_rate: 48_000,
            source: None,
        });
        let (registered, _) = registry.register(data, None, &[]).unwrap();
        let mut roll = RollTrackState::new("Roll 1", 0, Waveform::Saw, 2);
        assert_eq!(roll.voice(&registry), TrackVoice::Synth(Waveform::Saw));

        roll.sampled = true;
        roll.root_note = 57;
        // No sample chosen yet: silent, not a sine.
        assert!(matches!(
            roll.voice(&registry),
            TrackVoice::Sample { id: None, .. }
        ));
        roll.sample = Some(registered.name.clone());
        let id = registry.playable_id(&registered.name);
        assert_eq!(
            roll.voice(&registry),
            TrackVoice::Sample {
                id,
                root: Cents::from_midi_note(57.0),
            }
        );
        // Switching back keeps the waveform it had.
        roll.sampled = false;
        assert_eq!(roll.voice(&registry), TrackVoice::Synth(Waveform::Saw));
    }
}
