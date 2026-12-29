//! The Mononym project format: a `.mononym` folder holding `project.ron`, a
//! `samples/` folder with every used sample, and a `recovery.ron` autosave.
//!
//! `project.ron` is pretty-printed RON with a version header. Writes are
//! atomic (write `.tmp`, flush, rename), so a crash mid-save keeps the
//! previous file intact.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mononym_core::chord::{Chord, MAX_CHORDS};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use mononym_engine::MAX_TRACKS;

/// Version 9 added the scale.
pub const PROJECT_VERSION: u32 = 10;
pub const PROJECT_FILE: &str = "project.ron";
pub const RECOVERY_FILE: &str = "recovery.ron";
pub const SAMPLES_DIR: &str = "samples";
pub const PROJECT_EXTENSION: &str = "mononym";

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("could not read or write {path}: {message}")]
    Io {
        path: String,
        kind: std::io::ErrorKind,
        os_code: Option<i32>,
        message: String,
    },
    #[error("the sample \"{name}\" couldn't be read ({message})")]
    SampleUnreadable { name: String, message: String },
    #[error("project.ron is damaged ({message})")]
    Damaged { message: String },
    #[error(
        "this project was saved by a newer version of Mononym (format {found}, this app supports {supported})"
    )]
    NewerVersion { found: u32, supported: u32 },
}

impl ProjectError {
    fn io(path: &Path, err: &std::io::Error) -> Self {
        ProjectError::Io {
            path: path.display().to_string(),
            kind: err.kind(),
            os_code: err.raw_os_error(),
            message: err.to_string(),
        }
    }

    /// Plain-language message for a failed save.
    pub fn save_message(&self, title: &str) -> String {
        match self {
            ProjectError::Io { kind, os_code, .. }
                if *kind == std::io::ErrorKind::StorageFull || *os_code == Some(28) =>
            {
                format!(
                    "Couldn’t save {title}: the disk is full. Your work is still open; try Save As somewhere else."
                )
            }
            ProjectError::Io { kind, os_code, .. }
                if *kind == std::io::ErrorKind::PermissionDenied
                    || *kind == std::io::ErrorKind::ReadOnlyFilesystem
                    || *os_code == Some(30) =>
            {
                format!(
                    "Couldn’t save {title}: Mononym isn’t allowed to write there. Your work is still open; try Save As somewhere else."
                )
            }
            ProjectError::SampleUnreadable { name, .. } => format!(
                "Couldn’t save {title}: the sample \"{name}\" couldn’t be read. Your work is still open."
            ),
            other => format!(
                "Couldn’t save {title}: {}. Your work is still open; try Save As somewhere else.",
                other.short_reason()
            ),
        }
    }

    /// Plain-language message for a failed open.
    pub fn open_message(&self, title: &str) -> String {
        match self {
            ProjectError::Damaged { message } => {
                format!("Couldn’t open {title}: project.ron is damaged ({message}).")
            }
            ProjectError::NewerVersion { .. } => format!(
                "{title} was saved by a newer version of Mononym. Update Mononym to open it."
            ),
            other => format!("Couldn’t open {title}: {}.", other.short_reason()),
        }
    }

    fn short_reason(&self) -> String {
        match self {
            ProjectError::Io { kind, .. } => match kind {
                std::io::ErrorKind::NotFound => "the file or folder is missing".to_string(),
                std::io::ErrorKind::PermissionDenied => {
                    "Mononym isn’t allowed to read it".to_string()
                }
                other => format!("{other}"),
            },
            ProjectError::SampleUnreadable { name, .. } => {
                format!("the sample \"{name}\" couldn’t be read")
            }
            ProjectError::Damaged { message } => format!("project.ron is damaged ({message})"),
            ProjectError::NewerVersion { .. } => "it was saved by a newer version".to_string(),
        }
    }
}

// ------------------------------------------------------------------ format

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub version: u32,
    pub tempo: f64,
    /// Master output volume in dB.
    pub master_db: f32,
    /// Display names for renamed takes, keyed by file name.
    pub take_names: Vec<(String, String)>,
    pub tuning: ProjectTuning,
    pub rhythm: RhythmSettings,
    pub rhythm_tracks: Vec<RhythmTrack>,
    /// [`CLIP_SLOTS`] scenes; scene n is clip slot n on every track.
    pub scenes: Vec<Scene>,
    pub rolls: Vec<Roll>,
    pub chord_tracks: Vec<ChordTrack>,
    pub samples: Vec<ProjectSample>,
    pub view: ProjectView,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: PROJECT_VERSION,
            tempo: 120.0,
            master_db: 0.0,
            take_names: Vec::new(),
            tuning: ProjectTuning::default(),
            rhythm: RhythmSettings::default(),
            rhythm_tracks: Vec::new(),
            scenes: vec![Scene::default(); CLIP_SLOTS],
            rolls: Vec::new(),
            chord_tracks: Vec::new(),
            samples: Vec::new(),
            view: ProjectView::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectTuning {
    /// Stable identifier of a built-in tuning, e.g. "edo19".
    pub id: String,
    /// Full definition, so a custom or renamed tuning still loads.
    pub divisions: Option<u32>,
    pub ratios: Option<Vec<(u32, u32)>>,
    pub reference_hz: f64,
    /// The seven degrees of the scale, lowest first. Empty means the ones
    /// nearest a major scale.
    pub scale: Vec<u16>,
}

impl Default for ProjectTuning {
    fn default() -> Self {
        Self {
            id: "edo19".to_string(),
            divisions: Some(19),
            ratios: None,
            reference_hz: 261.625_565_3,
            scale: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RhythmSettings {
    pub ticks_per_step: u16,
}

impl Default for RhythmSettings {
    fn default() -> Self {
        Self { ticks_per_step: 24 }
    }
}

/// Clip slots per Rhythm track.
pub const CLIP_SLOTS: usize = 8;

/// Longest clip or scene name, in characters.
pub const MAX_NAME_CHARS: usize = 16;

/// A name as stored: trimmed, at most [`MAX_NAME_CHARS`], `None` if blank.
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
}

/// One Rhythm clip: a Euclidean pattern or hits placed by hand, and an
/// optional name. It keeps both, and `by_hand` says which one plays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RhythmClip {
    pub name: Option<String>,
    pub steps: u32,
    pub hits: u32,
    pub rotation: u32,
    pub offset: u32,
    pub by_hand: bool,
    /// The hits placed by hand, a character a step: `x` is a hit. It can be
    /// longer than `steps`: a shortened clip keeps the rest.
    pub placed: Option<String>,
}

/// Hits placed by hand as text: "x..x" for steps 0 and 3. At least `steps`
/// characters, and more when there are hits past the end.
pub fn placed_text(bits: u32, steps: u32) -> String {
    (0..steps.max(32 - bits.leading_zeros()))
        .map(|step| if bits & (1 << step) != 0 { 'x' } else { '.' })
        .collect()
}

/// Reads [`placed_text`]. Anything that isn't an `x` is a rest, and anything
/// past step 32 is dropped.
pub fn placed_bits(text: &str) -> u32 {
    text.chars()
        .take(32)
        .enumerate()
        .filter(|(_, character)| matches!(character, 'x' | 'X'))
        .fold(0, |bits, (step, _)| bits | 1 << step)
}

impl Default for RhythmClip {
    fn default() -> Self {
        Self {
            name: None,
            steps: 8,
            hits: 3,
            rotation: 0,
            offset: 0,
            by_hand: false,
            placed: None,
        }
    }
}

impl RhythmClip {
    fn clamped(mut self) -> Self {
        self.name = self.name.as_deref().and_then(clean_name);
        self.steps = self.steps.clamp(1, 32);
        self.hits = self.hits.min(self.steps);
        self.rotation = self.rotation.min(self.steps - 1);
        self.offset = self.offset.min(31);
        self.placed = self
            .placed
            .map(|text| placed_text(placed_bits(&text), self.steps));
        self
    }
}

/// A new track plays its clip 1 in scene 1 and stops in the others.
pub fn default_scene_clips() -> Vec<Option<usize>> {
    let mut picks = vec![None; CLIP_SLOTS];
    picks[0] = Some(0);
    picks
}

/// A scene's name. What it plays is stored on each track
/// ([`RhythmTrack::scene_clips`]), so deleting a track takes its choices
/// with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RhythmTrack {
    pub name: String,
    pub colour: usize,
    /// [`CLIP_SLOTS`] slots, each empty or holding a clip.
    pub clips: Vec<Option<RhythmClip>>,
    /// The slot playing, or `None` for a silent track.
    pub playing: Option<usize>,
    /// Entry n is this track's choice in scene n: a clip slot, or `None` to
    /// stop.
    pub scene_clips: Vec<Option<usize>>,
    /// Sample name; `Project::samples` maps it to a file in the project.
    pub sample: Option<String>,
    pub level: f32,
    pub pitch: f32,
    pub muted: bool,
    pub soloed: bool,
    /// Format 2 kept one pattern per track. Read only, to migrate it into
    /// clip 1.
    #[serde(skip_serializing)]
    pub steps: u32,
    #[serde(skip_serializing)]
    pub hits: u32,
    #[serde(skip_serializing)]
    pub rotation: u32,
    #[serde(skip_serializing)]
    pub offset: u32,
}

impl Default for RhythmTrack {
    fn default() -> Self {
        let legacy = RhythmClip::default();
        let mut clips = vec![None; CLIP_SLOTS];
        clips[0] = Some(legacy.clone());
        Self {
            name: "Track".to_string(),
            colour: 0,
            clips,
            playing: Some(0),
            scene_clips: default_scene_clips(),
            sample: None,
            level: 0.8,
            pitch: 0.0,
            muted: false,
            soloed: false,
            steps: legacy.steps,
            hits: legacy.hits,
            rotation: legacy.rotation,
            offset: legacy.offset,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Roll {
    pub name: String,
    pub colour: usize,
    /// A waveform id such as "sine", or "sample" to play `sample`.
    pub voice: String,
    /// The roll's sample, by name in `Project::samples`. Kept while the
    /// roll plays a waveform, so switching back finds it again.
    pub sample: Option<String>,
    /// The pitch the sample was recorded at, as a MIDI note (60 = C4).
    pub root_note: u8,
    /// The length new notes get in the editor, in steps.
    pub note_length: u8,
    /// [`CLIP_SLOTS`] slots, each empty or holding a clip.
    pub clips: Vec<Option<RollClip>>,
    /// The slot playing, or `None` for a silent roll.
    pub playing: Option<usize>,
    /// Entry n is this roll's choice in scene n: a clip slot, or `None` to
    /// stop.
    pub scene_clips: Vec<Option<usize>>,
    pub level: f32,
    pub muted: bool,
    pub soloed: bool,
    /// Format 5 kept one set of notes per roll. Read only, to migrate it
    /// into clip 1.
    #[serde(skip_serializing)]
    pub steps: u32,
    #[serde(skip_serializing)]
    pub notes: Vec<RollNote>,
}

impl Default for Roll {
    fn default() -> Self {
        let mut clips = vec![None; CLIP_SLOTS];
        clips[0] = Some(RollClip::default());
        Self {
            name: "Roll".to_string(),
            colour: 0,
            voice: "sine".to_string(),
            sample: None,
            root_note: DEFAULT_ROOT_NOTE,
            note_length: 2,
            clips,
            playing: Some(0),
            scene_clips: default_scene_clips(),
            level: 1.0,
            muted: false,
            soloed: false,
            steps: 16,
            notes: Vec::new(),
        }
    }
}

/// A roll's notes: one clip in its column of the Perform grid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RollClip {
    pub name: Option<String>,
    pub steps: u32,
    pub notes: Vec<RollNote>,
}

impl Default for RollClip {
    fn default() -> Self {
        Self {
            name: None,
            steps: 16,
            notes: Vec::new(),
        }
    }
}

impl RollClip {
    fn clamped(mut self) -> Self {
        self.name = self.name.as_deref().and_then(clean_name);
        self.steps = self.steps.clamp(1, 64);
        self.notes.retain(|note| note.start < 64);
        self.notes.truncate(mononym_engine::MAX_NOTES);
        for note in &mut self.notes {
            note.length = note.length.max(1);
        }
        self
    }
}

/// A chord track: its sound, its mix and up to [`CLIP_SLOTS`] sequences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChordTrack {
    pub name: String,
    pub colour: usize,
    /// A pad sound id such as "warm", or "sample" to play `sample`.
    pub sound: String,
    /// The track's sample, by name in `Project::samples`. Kept while another
    /// sound plays.
    pub sample: Option<String>,
    /// The pitch the sample was recorded at: a MIDI note, and how many cents
    /// it's off by.
    pub root_note: u8,
    pub root_cents: f32,
    /// Repeats the sample's middle for as long as a chord lasts.
    pub hold: bool,
    /// [`CLIP_SLOTS`] slots, each empty or holding a sequence.
    pub clips: Vec<Option<ChordClip>>,
    /// The slot playing, or `None` for a silent track.
    pub playing: Option<usize>,
    /// Entry n is this track's choice in scene n: a clip slot, or `None` to
    /// stop. A slot that's still empty is kept: it's silent until it gets a
    /// sequence.
    pub scene_clips: Vec<Option<usize>>,
    pub level: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for ChordTrack {
    fn default() -> Self {
        Self {
            name: "Chords 1".to_string(),
            colour: 4,
            sound: "warm".to_string(),
            sample: None,
            root_note: DEFAULT_ROOT_NOTE,
            root_cents: 0.0,
            hold: false,
            clips: vec![None; CLIP_SLOTS],
            playing: None,
            scene_clips: default_scene_clips(),
            level: 0.8,
            muted: false,
            soloed: false,
        }
    }
}

/// One chord sequence. It stores chords, not notes, so the app can arrange
/// them for whatever tuning is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChordClip {
    pub name: Option<String>,
    pub chords: Vec<Chord>,
}

impl ChordClip {
    fn clamped(mut self) -> Self {
        self.name = self.name.as_deref().and_then(clean_name);
        self.chords.truncate(MAX_CHORDS);
        for chord in &mut self.chords {
            *chord = chord.clamped();
        }
        self
    }
}

/// C4, which is degree 0 of every built-in tuning.
pub const DEFAULT_ROOT_NOTE: u8 = 60;
/// Root notes run from C1 to C8.
pub const ROOT_NOTE_RANGE: std::ops::RangeInclusive<u8> = 24..=108;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RollNote {
    pub start: u8,
    pub length: u8,
    pub degree: i16,
    pub velocity: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSample {
    /// Name tracks use to refer to the sample (the file stem).
    pub name: String,
    /// Path relative to the project folder, e.g. "samples/Kick.wav".
    pub file: String,
    /// The sample's file name where it came from, for relinking.
    pub original_name: String,
    /// Bank folder it was loaded from.
    pub bank: Option<String>,
    /// Content hash, for dedupe and relinking.
    pub hash: Option<String>,
    /// Absolute path of the original file. Only written to recovery files for
    /// unsaved projects, so samples can be reloaded; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectView {
    pub view: String,
    pub selected_track: Option<usize>,
    pub lanes_height: f32,
}

impl Default for ProjectView {
    fn default() -> Self {
        Self {
            view: "rhythm".to_string(),
            selected_track: Some(0),
            lanes_height: 200.0,
        }
    }
}

// ------------------------------------------------------------------ read/write

#[derive(Deserialize)]
struct VersionHeader {
    #[serde(default = "default_version")]
    version: u32,
}

fn default_version() -> u32 {
    1
}

fn damaged(err: &ron::error::SpannedError, _text: &str) -> ProjectError {
    ProjectError::Damaged {
        message: format!("line {}", err.span.start.line + 1),
    }
}

impl Project {
    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .unwrap_or_else(|_| String::new())
    }

    pub fn from_ron(text: &str) -> Result<Self, ProjectError> {
        let header: VersionHeader = ron::from_str(text).map_err(|err| damaged(&err, text))?;
        if header.version > PROJECT_VERSION {
            return Err(ProjectError::NewerVersion {
                found: header.version,
                supported: PROJECT_VERSION,
            });
        }
        let project: Self = ron::from_str(text).map_err(|err| damaged(&err, text))?;
        Ok(project)
    }

    /// Projects from before a format bump are migrated in memory.
    pub fn migrated(mut self) -> Self {
        if self.version < 2 {
            self = migrate_v1_to_v2(self);
        }
        if self.version < 3 {
            self = migrate_v2_to_v3(self);
        }
        if self.version < 4 {
            self = migrate_v3_to_v4(self);
        }
        if self.version < 5 {
            self = migrate_v4_to_v5(self);
        }
        if self.version < 6 {
            self = migrate_v5_to_v6(self);
        }
        if self.version < 7 {
            self = migrate_v6_to_v7(self);
        }
        if self.version < 8 {
            self = migrate_v7_to_v8(self);
        }
        if self.version < 9 {
            self = migrate_v8_to_v9(self);
        }
        if self.version < 10 {
            self = migrate_v9_to_v10(self);
        }
        self.version = PROJECT_VERSION;
        self
    }

    /// Clamps everything a hand-edited or damaged file could get wrong.
    pub fn validated(mut self) -> Self {
        fn finite(value: f64, fallback: f64) -> f64 {
            if value.is_finite() { value } else { fallback }
        }
        self.tempo = finite(self.tempo, 120.0).clamp(20.0, 300.0);
        self.master_db = (finite(f64::from(self.master_db), 0.0) as f32).clamp(-24.0, 6.0);
        if ![48, 24, 12, 16].contains(&self.rhythm.ticks_per_step) {
            self.rhythm.ticks_per_step = 24;
        }
        self.rhythm_tracks.truncate(8);
        self.scenes.resize(CLIP_SLOTS, Scene::default());
        for scene in &mut self.scenes {
            scene.name = scene.name.as_deref().and_then(clean_name);
        }
        for track in &mut self.rhythm_tracks {
            track.clips.resize(CLIP_SLOTS, None);
            for clip in track.clips.iter_mut().flatten() {
                *clip = clip.clone().clamped();
            }
            track.playing = track
                .playing
                .filter(|slot| track.clips.get(*slot).is_some_and(Option::is_some));
            track.scene_clips.resize(CLIP_SLOTS, None);
            let clips = &track.clips;
            for pick in &mut track.scene_clips {
                *pick = pick.filter(|slot| clips.get(*slot).is_some_and(Option::is_some));
            }
            track.level = finite(f64::from(track.level), 0.8) as f32;
            track.level = track.level.clamp(0.0, 1.0);
            track.pitch = (finite(f64::from(track.pitch), 0.0) as f32).clamp(-24.0, 24.0);
        }
        self.rolls.truncate(8);
        for roll in &mut self.rolls {
            roll.note_length = roll.note_length.clamp(1, 16);
            roll.root_note = roll
                .root_note
                .clamp(*ROOT_NOTE_RANGE.start(), *ROOT_NOTE_RANGE.end());
            roll.clips.resize(CLIP_SLOTS, None);
            for clip in roll.clips.iter_mut().flatten() {
                *clip = clip.clone().clamped();
            }
            roll.playing = roll
                .playing
                .filter(|slot| roll.clips.get(*slot).is_some_and(Option::is_some));
            roll.scene_clips.resize(CLIP_SLOTS, None);
            let clips = &roll.clips;
            for pick in &mut roll.scene_clips {
                *pick = pick.filter(|slot| clips.get(*slot).is_some_and(Option::is_some));
            }
            roll.level = (finite(f64::from(roll.level), 1.0) as f32).clamp(0.0, 1.0);
        }
        // Chord tracks and rolls share the engine's 8 roll lanes.
        self.chord_tracks
            .truncate(MAX_TRACKS.saturating_sub(self.rolls.len()));
        for track in &mut self.chord_tracks {
            track.clips.resize(CLIP_SLOTS, None);
            for slot in &mut track.clips {
                // A sequence with no chords is an empty slot.
                *slot = slot
                    .take()
                    .map(ChordClip::clamped)
                    .filter(|clip| !clip.chords.is_empty());
            }
            track.playing = track
                .playing
                .filter(|slot| track.clips.get(*slot).is_some_and(Option::is_some));
            track.scene_clips.resize(CLIP_SLOTS, None);
            for pick in &mut track.scene_clips {
                *pick = pick.filter(|slot| *slot < CLIP_SLOTS);
            }
            track.level = (finite(f64::from(track.level), 0.8) as f32).clamp(0.0, 1.0);
            track.root_note = track
                .root_note
                .clamp(*ROOT_NOTE_RANGE.start(), *ROOT_NOTE_RANGE.end());
            track.root_cents = (finite(f64::from(track.root_cents), 0.0) as f32).clamp(-50.0, 50.0);
        }
        self.view.lanes_height =
            finite(f64::from(self.view.lanes_height), 200.0).clamp(70.0, 600.0) as f32;
        self
    }

    pub fn content_eq(&self, other: &Self) -> bool {
        // View state doesn't count as a change.
        let mut a = self.clone();
        let mut b = other.clone();
        a.view = ProjectView::default();
        b.view = ProjectView::default();
        a.samples.clear();
        b.samples.clear();
        a == b
    }
}

/// Version 1 had no sampled roll voices. Its rolls only played waveforms,
/// which the defaults for the new fields (no sample, root C4) already
/// describe, so nothing changes; the bump stops an older Mononym from
/// quietly playing a sampled roll as a sine.
fn migrate_v1_to_v2(project: Project) -> Project {
    project
}

/// Version 2 had one pattern per Rhythm track. It becomes the track's clip
/// 1, playing, so the project sounds exactly as before.
fn migrate_v2_to_v3(mut project: Project) -> Project {
    for track in &mut project.rhythm_tracks {
        let mut clips = vec![None; CLIP_SLOTS];
        clips[0] = Some(RhythmClip {
            name: None,
            steps: track.steps,
            hits: track.hits,
            rotation: track.rotation,
            offset: track.offset,
            ..RhythmClip::default()
        });
        track.clips = clips;
        track.playing = Some(0);
    }
    project
}

/// Version 4 added clip and scene names. A version 3 project has none, which
/// the defaults describe; the bump stops an older Mononym from dropping
/// names silently when it saves.
fn migrate_v3_to_v4(project: Project) -> Project {
    project
}

/// Version 5 lets a scene pick any clip on each track. In version 4 scene n
/// was clip slot n on every track, with an empty slot stopping the track;
/// writing that out as choices keeps old projects playing the same.
fn migrate_v4_to_v5(mut project: Project) -> Project {
    for track in &mut project.rhythm_tracks {
        track.scene_clips = (0..CLIP_SLOTS)
            .map(|scene| {
                track
                    .clips
                    .get(scene)
                    .is_some_and(Option::is_some)
                    .then_some(scene)
            })
            .collect();
    }
    project
}

/// Version 6 gave rolls clips, scenes and a mix. A version 5 roll's notes
/// become its clip 1, playing, and every scene plays it, because rolls used
/// to play whatever scene was launched: old projects sound the same.
fn migrate_v5_to_v6(mut project: Project) -> Project {
    for roll in &mut project.rolls {
        let mut clips = vec![None; CLIP_SLOTS];
        clips[0] = Some(RollClip {
            name: None,
            steps: roll.steps,
            notes: std::mem::take(&mut roll.notes),
        });
        roll.clips = clips;
        roll.playing = Some(0);
        roll.scene_clips = vec![Some(0); CLIP_SLOTS];
        // The legacy fields are spent; reset them so a migrated project
        // equals the same project loaded back from version 6.
        roll.steps = Roll::default().steps;
    }
    project
}

/// Version 7 added chord tracks. An older project gets one with no
/// sequences, so it sounds the same (if the rolls left a lane for it).
fn migrate_v6_to_v7(mut project: Project) -> Project {
    if project.rolls.len() < MAX_TRACKS {
        project.chord_tracks = vec![ChordTrack::default()];
    }
    project
}

/// Version 8 added samples to chord tracks. Older ones only played Warm,
/// which the defaults for the new fields already describe; the bump keeps an
/// older Mononym from quietly playing a sampled track as Warm.
fn migrate_v7_to_v8(project: Project) -> Project {
    project
}

/// Version 9 added the scale. An older project has none, which means the
/// notes nearest a major scale; the bump keeps an older Mononym from
/// dropping a scale when it saves.
fn migrate_v8_to_v9(project: Project) -> Project {
    project
}

/// Version 10 added Rhythm clips with hits placed by hand. Older clips are
/// all Euclidean, as the defaults say; the bump keeps an older Mononym from
/// playing a by-hand clip as a Euclidean one.
fn migrate_v9_to_v10(project: Project) -> Project {
    project
}

/// Writes `contents` to `path` via a temporary file and a rename, so a crash
/// never leaves a half-written file.
pub fn write_atomic(path: &Path, contents: &str) -> Result<(), ProjectError> {
    use std::io::Write;

    let io_error = |err: std::io::Error| ProjectError::io(path, &err);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_error)?;
    }
    let temporary = PathBuf::from(format!("{}.tmp", path.display()));
    {
        let mut file = std::fs::File::create(&temporary).map_err(io_error)?;
        file.write_all(contents.as_bytes()).map_err(io_error)?;
        file.flush().map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
    }
    std::fs::rename(&temporary, path).map_err(|err| {
        let _ = std::fs::remove_file(&temporary);
        io_error(err)
    })?;
    Ok(())
}

/// A sample that must be stored in the project folder.
pub struct SampleToStore {
    pub name: String,
    pub source: PathBuf,
    pub original_name: String,
    pub bank: Option<String>,
}

pub fn sha256_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let digest = Sha256::digest(&bytes);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

/// Copies `source` to `target` through a temporary name in the same folder.
pub fn copy_atomic(source: &Path, target: &Path) -> Result<(), ProjectError> {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = target.with_file_name(format!(".{name}.tmp"));
    let result = (|| {
        // Not `fs::copy`, which also copies a read-only flag. Windows then
        // refuses to flush the copy now, or to delete it later.
        let mut file = std::fs::File::create(&temporary)?;
        std::io::copy(&mut std::fs::File::open(source)?, &mut file)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, target)
    })();
    result.map_err(|err| {
        let _ = std::fs::remove_file(&temporary);
        ProjectError::io(target, &err)
    })
}

/// Saves the project to `dir`, copying used samples in and, once `project.ron`
/// is safely written, pruning samples nothing references. Sample files are
/// deduplicated by content hash.
pub fn save_project(
    project: &mut Project,
    dir: &Path,
    samples: &[SampleToStore],
    preserved: &[ProjectSample],
) -> Result<(), ProjectError> {
    let samples_dir = dir.join(SAMPLES_DIR);
    std::fs::create_dir_all(&samples_dir).map_err(|err| ProjectError::io(&samples_dir, &err))?;

    // Hash every source first: an unreadable one fails the save before
    // anything is copied or removed.
    let mut hashes = Vec::new();
    for sample in samples {
        let hash = std::fs::read(&sample.source)
            .map(|bytes| {
                Sha256::digest(&bytes)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            })
            .map_err(|err| ProjectError::SampleUnreadable {
                name: sample.name.clone(),
                message: err.to_string(),
            })?;
        hashes.push(hash);
    }

    // Hash everything already stored (ignoring hidden temporary files).
    let mut stored: HashMap<String, String> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(&samples_dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_file()
                && !is_hidden(&path)
                && let Some(hash) = sha256_file(&path)
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
            {
                stored.insert(hash, name.to_string());
            }
        }
    }

    let mut entries = Vec::new();
    for (sample, hash) in samples.iter().zip(hashes) {
        let file_name = match stored.get(&hash) {
            Some(existing) => existing.clone(),
            None => {
                let mut file_name = sample.original_name.clone();
                let mut counter = 2;
                while samples_dir.join(&file_name).exists() {
                    let path = Path::new(&sample.original_name);
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    let extension = path
                        .extension()
                        .map(|extension| format!(".{}", extension.to_string_lossy()))
                        .unwrap_or_default();
                    file_name = format!("{stem} ({counter}){extension}");
                    counter += 1;
                }
                copy_atomic(&sample.source, &samples_dir.join(&file_name))?;
                stored.insert(hash.clone(), file_name.clone());
                file_name
            }
        };
        entries.push(ProjectSample {
            name: sample.name.clone(),
            file: format!("{SAMPLES_DIR}/{file_name}"),
            original_name: sample.original_name.clone(),
            bank: sample.bank.clone(),
            hash: Some(hash),
            source: None,
        });
    }

    // References to samples that are still missing keep their entries, so a
    // later relink can still find them.
    for entry in preserved {
        if !entries.iter().any(|stored| stored.name == entry.name) {
            entries.push(entry.clone());
        }
    }

    project.version = PROJECT_VERSION;
    project.samples = entries;
    write_atomic(&dir.join(PROJECT_FILE), &project.to_ron())?;

    // Only now that project.ron is safe, drop files nothing references,
    // plus stale temporary copies.
    let referenced: Vec<&str> = project
        .samples
        .iter()
        .filter_map(|sample| sample.file.strip_prefix("samples/"))
        .collect();
    if let Ok(files) = std::fs::read_dir(&samples_dir) {
        for entry in files.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let stale_tmp = name.starts_with('.') && name.ends_with(".tmp");
            if stale_tmp || (!is_hidden(&path) && !referenced.contains(&name)) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    Ok(())
}

/// Reads `project.ron` from a project folder.
pub fn load_project(dir: &Path) -> Result<Project, ProjectError> {
    let path = dir.join(PROJECT_FILE);
    let text = std::fs::read_to_string(&path).map_err(|err| ProjectError::io(&path, &err))?;
    Project::from_ron(&text).map(|project| project.migrated().validated())
}

/// Ensures a chosen path names a `.mononym` folder.
pub fn project_dir_from_choice(path: &Path) -> PathBuf {
    if path.extension().and_then(|extension| extension.to_str()) == Some(PROJECT_EXTENSION) {
        return path.to_path_buf();
    }
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!(".{PROJECT_EXTENSION}"));
    path.with_file_name(name)
}

/// Writes the autosave copy (safely, like the project file).
pub fn write_recovery(path: &Path, project: &Project) -> Result<(), ProjectError> {
    write_atomic(path, &project.to_ron())
}

pub fn read_recovery(path: &Path) -> Option<Project> {
    let text = std::fs::read_to_string(path).ok()?;
    Project::from_ron(&text)
        .ok()
        .map(|project| project.migrated().validated())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dense_roll_clip_keeps_every_note_on_reopening() {
        // A note in every cell of a 64-step roll 32 rows tall: a full clip.
        let notes: Vec<RollNote> = (0..64)
            .flat_map(|start| {
                (0..32).map(move |degree| RollNote {
                    start,
                    length: 1,
                    degree,
                    velocity: 100,
                })
            })
            .collect();
        let mut roll = Roll::default();
        roll.clips[0] = Some(RollClip {
            steps: 64,
            notes: notes.clone(),
            ..RollClip::default()
        });
        let project = Project {
            rolls: vec![roll],
            ..Project::default()
        };
        let reopened = Project::from_ron(&project.to_ron())
            .unwrap()
            .migrated()
            .validated();
        assert_eq!(reopened.rolls[0].clips[0].as_ref().unwrap().notes, notes);
    }

    #[test]
    fn a_version_6_project_gets_a_silent_chord_track() {
        let mut project = example_project();
        project.version = 6;
        project.chord_tracks.clear();
        let text = project.to_ron();
        let opened = Project::from_ron(&text).unwrap().migrated().validated();
        assert_eq!(opened.version, PROJECT_VERSION);
        assert_eq!(opened.chord_tracks, vec![ChordTrack::default()]);
        assert_eq!(opened.chord_tracks[0].playing, None);
        assert!(opened.chord_tracks[0].clips.iter().all(Option::is_none));
        assert_eq!(opened.rolls, project.rolls);
    }

    #[test]
    fn chord_sequences_round_trip() {
        let mut project = Project::default();
        let mut track = ChordTrack::default();
        for (slot, preset) in mononym_core::chord::PRESETS
            .iter()
            .take(CLIP_SLOTS)
            .enumerate()
        {
            track.clips[slot] = Some(ChordClip {
                name: Some(preset.name.to_string()),
                chords: preset.chords.to_vec(),
            });
        }
        track.playing = Some(1);
        track.scene_clips[3] = Some(2);
        project.chord_tracks.push(track);
        let opened = Project::from_ron(&project.to_ron())
            .unwrap()
            .migrated()
            .validated();
        assert_eq!(opened, project);
    }

    #[test]
    fn damaged_chord_tracks_are_cleaned_up() {
        let text = "(version: 7, chord_tracks: [(playing: Some(1), level: 9.0, clips: [
            Some((chords: [(root: 14, beats: 5), (kind: minor, seventh: Some(minor), beats: 200)])),
            Some((chords: [])),
        ], scene_clips: [Some(0), Some(99)])])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        let track = &project.chord_tracks[0];
        let clip = track.clips[0].as_ref().unwrap();
        assert_eq!(mononym_core::chord::sequence_names(&clip.chords), "D Cm7");
        assert_eq!((clip.chords[0].beats, clip.chords[1].beats), (4, 16));
        assert_eq!(track.clips[1], None);
        assert_eq!((track.playing, track.level), (None, 1.0));
        assert_eq!(track.scene_clips[..2], [Some(0), None]);
        assert_eq!(track.clips.len(), CLIP_SLOTS);
    }

    #[test]
    fn chord_tracks_leave_room_for_the_rolls() {
        let project = Project {
            rolls: vec![Roll::default(); 7],
            chord_tracks: vec![ChordTrack::default(); 3],
            ..Project::default()
        };
        assert_eq!(project.validated().chord_tracks.len(), 1);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mononym-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn example_project() -> Project {
        let mut project = Project {
            tempo: 96.0,
            rhythm_tracks: (0..8)
                .map(|index| RhythmTrack {
                    name: format!("Euclid {}", index + 1),
                    colour: index,
                    clips: (0..CLIP_SLOTS)
                        .map(|slot| {
                            (slot <= index % 4).then(|| RhythmClip {
                                name: (slot == 1).then(|| format!("Clip {index}")),
                                steps: 5 + index as u32,
                                hits: 2 + slot as u32,
                                rotation: index as u32 % 3,
                                offset: index as u32,
                                by_hand: slot == 2,
                                placed: (slot > 0)
                                    .then(|| placed_text(0b1_0010_1001, 5 + index as u32)),
                            })
                        })
                        .collect(),
                    playing: (index != 5).then_some(index % 4),
                    sample: Some(format!("Sample {index}")),
                    level: 0.5 + index as f32 * 0.05,
                    pitch: index as f32 - 3.0,
                    muted: index % 2 == 0,
                    soloed: index == 3,
                    ..RhythmTrack::default()
                })
                .collect(),
            rolls: vec![
                Roll {
                    name: "Lead".to_string(),
                    colour: 1,
                    voice: "saw".to_string(),
                    sample: None,
                    root_note: DEFAULT_ROOT_NOTE,
                    note_length: 3,
                    clips: vec![
                        Some(RollClip {
                            name: Some("Hook".to_string()),
                            steps: 16,
                            notes: vec![
                                RollNote {
                                    start: 0,
                                    length: 2,
                                    degree: 4,
                                    velocity: 100,
                                },
                                RollNote {
                                    start: 4,
                                    length: 1,
                                    degree: 7,
                                    velocity: 80,
                                },
                            ],
                        }),
                        None,
                        Some(RollClip::default()),
                        None,
                        None,
                        None,
                        None,
                        None,
                    ],
                    playing: Some(2),
                    scene_clips: vec![Some(0), Some(2), None, None, None, None, None, None],
                    level: 0.7,
                    muted: true,
                    soloed: true,
                    steps: 16,
                    notes: Vec::new(),
                },
                Roll {
                    name: "Bass".to_string(),
                    colour: 2,
                    voice: "sample".to_string(),
                    sample: Some("Pluck".to_string()),
                    root_note: 57,
                    note_length: 1,
                    clips: {
                        let mut clips = vec![None; CLIP_SLOTS];
                        clips[0] = Some(RollClip {
                            name: None,
                            steps: 12,
                            notes: vec![RollNote {
                                start: 2,
                                length: 4,
                                degree: -5,
                                velocity: 90,
                            }],
                        });
                        clips
                    },
                    ..Roll::default()
                },
            ],
            view: ProjectView {
                view: "rolls".to_string(),
                selected_track: Some(4),
                lanes_height: 240.0,
            },
            ..Project::default()
        };
        project.tuning = ProjectTuning {
            id: "edo31".to_string(),
            divisions: Some(31),
            ratios: None,
            reference_hz: 440.0,
            scale: vec![0, 5, 8, 13, 18, 23, 28],
        };
        project
    }

    #[test]
    fn round_trips_eight_tracks_and_two_rolls() {
        let dir = temp_dir("round-trip").join("Robot Funk.mononym");
        let mut project = example_project();
        let samples_dir = dir.join(SAMPLES_DIR);
        std::fs::create_dir_all(&samples_dir).unwrap();
        write_atomic(&dir.join(PROJECT_FILE), &project.to_ron()).unwrap();

        let loaded = load_project(&dir).unwrap();
        assert_eq!(loaded, project);

        // Saving without samples keeps the file loadable too.
        save_project(&mut project, &dir, &[], &[]).unwrap();
        assert_eq!(load_project(&dir).unwrap(), project);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_version_8_project_opens_without_a_scale() {
        let text = "(version: 8, tuning: (id: \"edo19\", divisions: Some(19)))";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        assert_eq!(project.tuning, ProjectTuning::default());
    }

    #[test]
    fn a_version_7_chord_track_still_plays_warm() {
        let text = "(version: 7, chord_tracks: [(sound: \"warm\", clips: [Some((chords: [(root: 5)]))], playing: Some(0))])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        let track = &project.chord_tracks[0];
        assert_eq!((track.sound.as_str(), &track.sample), ("warm", &None));
        assert_eq!(track.clips[0].as_ref().unwrap().chords[0].root, 5);
    }

    #[test]
    fn a_sampled_chord_track_round_trips_and_is_clamped() {
        let mut project = Project {
            chord_tracks: vec![ChordTrack {
                sound: "sample".to_string(),
                sample: Some("Aah".to_string()),
                root_note: 57,
                root_cents: -12.5,
                hold: true,
                ..ChordTrack::default()
            }],
            ..Project::default()
        }
        .validated();
        let again = Project::from_ron(&project.to_ron())
            .unwrap()
            .migrated()
            .validated();
        assert_eq!(again.chord_tracks, project.chord_tracks);
        assert_eq!(again.chord_tracks[0].root_cents, -12.5);
        project.chord_tracks[0].root_note = 255;
        project.chord_tracks[0].root_cents = f32::NAN;
        let track = &project.validated().chord_tracks[0];
        assert_eq!(track.root_note, *ROOT_NOTE_RANGE.end());
        assert_eq!(track.root_cents, 0.0);
    }

    #[test]
    fn a_version_1_project_opens_with_waveform_rolls() {
        let text = "(version: 1, rolls: [(name: \"Lead\", voice: \"saw\")])";
        let project = Project::from_ron(text).unwrap().migrated();
        assert_eq!(project.version, PROJECT_VERSION);
        let roll = &project.rolls[0];
        assert_eq!(roll.voice, "saw");
        assert_eq!(roll.sample, None);
        assert_eq!(roll.root_note, DEFAULT_ROOT_NOTE);
    }

    #[test]
    fn a_version_5_roll_becomes_clip_1_in_every_scene() {
        let text = "(version: 5, rolls: [(name: \"Bass\", steps: 12, notes: [(start: 2, length: 3, degree: -4, velocity: 90)])])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        let roll = &project.rolls[0];
        assert_eq!(
            roll.clips[0],
            Some(RollClip {
                name: None,
                steps: 12,
                notes: vec![RollNote {
                    start: 2,
                    length: 3,
                    degree: -4,
                    velocity: 90,
                }],
            })
        );
        assert!(roll.clips[1..].iter().all(Option::is_none));
        assert_eq!(roll.playing, Some(0));
        assert_eq!(roll.scene_clips, vec![Some(0); CLIP_SLOTS]);
        assert_eq!((roll.level, roll.muted, roll.soloed), (1.0, false, false));
        // Saved as version 6, the old fields are gone and it loads the same.
        let text = project.to_ron();
        let again = Project::from_ron(&text).unwrap().migrated().validated();
        assert_eq!(again, project);
    }

    #[test]
    fn a_version_2_project_plays_each_pattern_as_clip_1() {
        let text = "(version: 2, rhythm_tracks: [(name: \"Kick\", steps: 7, hits: 5, rotation: 2, offset: 1, muted: true)])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        let track = &project.rhythm_tracks[0];
        assert_eq!(
            track.clips[0],
            Some(RhythmClip {
                name: None,
                steps: 7,
                hits: 5,
                rotation: 2,
                offset: 1,
                ..RhythmClip::default()
            })
        );
        assert!(track.clips[1..].iter().all(Option::is_none));
        assert_eq!(track.playing, Some(0));
        assert!(track.muted);
        let saved = project.to_ron();
        let again = Project::from_ron(&saved).unwrap().migrated().validated();
        assert_eq!(again.rhythm_tracks[0].clips, track.clips);
    }

    #[test]
    fn a_version_9_project_opens_with_euclidean_clips() {
        let text =
            "(version: 9, rhythm_tracks: [(clips: [Some((steps: 7, hits: 5))], playing: Some(0))])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        let clip = project.rhythm_tracks[0].clips[0].clone().unwrap();
        assert_eq!((clip.steps, clip.hits), (7, 5));
        assert_eq!((clip.by_hand, clip.placed), (false, None));
    }

    #[test]
    fn placed_hits_are_readable_text() {
        assert_eq!(placed_text(0b1001, 4), "x..x");
        assert_eq!(placed_text(0b1001, 6), "x..x..");
        assert_eq!(placed_text(0b1001, 2), "x..x", "hits past the end stay");
        assert_eq!(placed_text(0, 3), "...");
        for bits in [0, 1, 0b1001, 1 << 31, u32::MAX] {
            assert_eq!(placed_bits(&placed_text(bits, 5)), bits);
        }
    }

    #[test]
    fn a_version_3_project_opens_with_eight_unnamed_scenes() {
        let text =
            "(version: 3, rhythm_tracks: [(clips: [Some((steps: 5, hits: 2))], playing: Some(0))])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        assert_eq!(project.version, PROJECT_VERSION);
        assert_eq!(project.scenes, vec![Scene::default(); CLIP_SLOTS]);
        assert_eq!(
            project.rhythm_tracks[0].clips[0].as_ref().unwrap().name,
            None
        );
    }

    #[test]
    fn a_version_4_project_keeps_row_scenes() {
        let text = "(version: 4, rhythm_tracks: [(clips: [Some((steps: 5)), None, Some((steps: 7))], playing: Some(0))])";
        let project = Project::from_ron(text).unwrap().migrated().validated();
        let track = &project.rhythm_tracks[0];
        assert_eq!(
            track.scene_clips,
            vec![Some(0), None, Some(2), None, None, None, None, None]
        );
        let again = Project::from_ron(&project.to_ron())
            .unwrap()
            .migrated()
            .validated();
        assert_eq!(again.rhythm_tracks[0].scene_clips, track.scene_clips);
    }

    #[test]
    fn scene_choices_of_empty_slots_become_stop() {
        let project = Project {
            rhythm_tracks: vec![RhythmTrack {
                scene_clips: vec![Some(0), Some(5), Some(99)],
                ..RhythmTrack::default()
            }],
            ..Project::default()
        }
        .validated();
        assert_eq!(
            project.rhythm_tracks[0].scene_clips,
            vec![Some(0), None, None, None, None, None, None, None]
        );
    }

    #[test]
    fn names_round_trip_and_blank_names_are_none() {
        let mut project = Project::default();
        project.scenes[2].name = Some("Chorus".to_string());
        project.scenes[3].name = Some("   ".to_string());
        let loaded = Project::from_ron(&project.to_ron())
            .unwrap()
            .migrated()
            .validated();
        assert_eq!(loaded.scenes[2].name.as_deref(), Some("Chorus"));
        assert_eq!(loaded.scenes[3].name, None);
        assert_eq!(clean_name(" Fast kick "), Some("Fast kick".to_string()));
    }

    #[test]
    fn root_notes_are_clamped() {
        let project = Project {
            rolls: vec![
                Roll {
                    root_note: 0,
                    ..Roll::default()
                },
                Roll {
                    root_note: 200,
                    ..Roll::default()
                },
            ],
            ..Project::default()
        }
        .validated();
        assert_eq!(project.rolls[0].root_note, *ROOT_NOTE_RANGE.start());
        assert_eq!(project.rolls[1].root_note, *ROOT_NOTE_RANGE.end());
    }

    #[test]
    fn refuses_a_newer_format() {
        let text = "(\n    version: 99,\n    tempo: 120.0,\n)";
        let error = Project::from_ron(text).unwrap_err();
        assert!(matches!(
            error,
            ProjectError::NewerVersion { found: 99, .. }
        ));
    }

    #[test]
    fn reports_damaged_files_with_a_line() {
        let text = "(\n    version: 1,\n    tempo: \"not a number\",\n)";
        let error = Project::from_ron(text).unwrap_err();
        assert!(matches!(error, ProjectError::Damaged { .. }));
    }

    #[test]
    fn missing_fields_get_defaults() {
        let text = "(version: 1)";
        let project = Project::from_ron(text).unwrap();
        assert_eq!(project.tempo, 120.0);
        assert_eq!(project.rhythm.ticks_per_step, 24);
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_tmp() {
        let dir = temp_dir("atomic");
        let path = dir.join(PROJECT_FILE);
        write_atomic(&path, "first").unwrap();
        write_atomic(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert!(!dir.join(format!("{PROJECT_FILE}.tmp")).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_read_only_sample_is_copied_as_a_normal_file() {
        let dir = temp_dir("read-only");
        let source = dir.join("Kick.wav");
        std::fs::write(&source, b"kick").unwrap();
        let writable = std::fs::metadata(&source).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&source, read_only).unwrap();

        let target = dir.join("Copy.wav");
        copy_atomic(&source, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"kick");
        assert!(!std::fs::metadata(&target).unwrap().permissions().readonly());

        std::fs::set_permissions(&source, writable).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn samples_are_deduplicated_and_pruned() {
        let dir = temp_dir("samples").join("Kit.mononym");
        let source_dir = temp_dir("samples-source");
        let kick = source_dir.join("Kick.wav");
        let rim = source_dir.join("Rim.wav");
        std::fs::write(&kick, b"kick content").unwrap();
        std::fs::write(&rim, b"rim content").unwrap();

        let mut project = Project::default();
        let to_store = || {
            vec![
                SampleToStore {
                    name: "Kick".to_string(),
                    source: kick.clone(),
                    original_name: "Kick.wav".to_string(),
                    bank: Some("Kit".to_string()),
                },
                SampleToStore {
                    name: "Kick again".to_string(),
                    source: kick.clone(),
                    original_name: "Kick Copy.wav".to_string(),
                    bank: Some("Kit".to_string()),
                },
                SampleToStore {
                    name: "Rim".to_string(),
                    source: rim.clone(),
                    original_name: "Rim.wav".to_string(),
                    bank: None,
                },
            ]
        };
        save_project(&mut project, &dir, &to_store(), &[]).unwrap();
        let stored: Vec<String> = project.samples.iter().map(|s| s.file.clone()).collect();
        assert_eq!(stored[0], stored[1], "identical content is stored once");
        assert_ne!(stored[0], stored[2]);
        assert_eq!(std::fs::read_dir(dir.join(SAMPLES_DIR)).unwrap().count(), 2);

        // Saving with only Rim prunes the kick.
        let only_rim = vec![SampleToStore {
            name: "Rim".to_string(),
            source: rim.clone(),
            original_name: "Rim.wav".to_string(),
            bank: None,
        }];
        save_project(&mut project, &dir, &only_rim, &[]).unwrap();
        assert_eq!(std::fs::read_dir(dir.join(SAMPLES_DIR)).unwrap().count(), 1);
        assert_eq!(project.samples.len(), 1);

        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(source_dir).unwrap();
    }

    fn sample_source(tag: &str, content: &[u8]) -> (PathBuf, PathBuf) {
        let dir = temp_dir(tag);
        let path = dir.join("Kick.wav");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    fn store(name: &str, source: &Path) -> SampleToStore {
        SampleToStore {
            name: name.to_string(),
            source: source.to_path_buf(),
            original_name: format!("{name}.wav"),
            bank: None,
        }
    }

    #[test]
    fn prune_waits_for_a_successful_write() {
        let root = temp_dir("prune-late");
        let dir = root.join("P.mononym");
        let (src_dir, kick) = sample_source("prune-late-src", b"kick");
        let rim = src_dir.join("Rim.wav");
        std::fs::write(&rim, b"rim").unwrap();
        let mut project = Project::default();
        save_project(&mut project, &dir, &[store("Kick", &kick)], &[]).unwrap();
        // Block project.ron so the write fails.
        std::fs::remove_file(dir.join(PROJECT_FILE)).unwrap();
        std::fs::create_dir(dir.join(PROJECT_FILE)).unwrap();
        let result = save_project(&mut project, &dir, &[store("Rim", &rim)], &[]);
        assert!(result.is_err());
        assert!(dir.join("samples/Kick.wav").exists(), "old sample kept");
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(src_dir).unwrap();
    }

    #[test]
    fn unreadable_source_fails_and_prunes_nothing() {
        let root = temp_dir("unreadable");
        let dir = root.join("P.mononym");
        let (src_dir, kick) = sample_source("unreadable-src", b"kick");
        let mut project = Project::default();
        save_project(&mut project, &dir, &[store("Kick", &kick)], &[]).unwrap();
        let missing = src_dir.join("Gone.wav");
        let err = save_project(&mut project, &dir, &[store("Gone", &missing)], &[]).unwrap_err();
        assert!(matches!(err, ProjectError::SampleUnreadable { ref name, .. } if name == "Gone"));
        assert!(dir.join("samples/Kick.wav").exists());
        assert!(err.save_message("P").contains("\"Gone\" couldn’t be read"));
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(src_dir).unwrap();
    }

    #[test]
    fn preserved_entries_survive_the_prune_and_temp_files_go() {
        let root = temp_dir("preserved");
        let dir = root.join("P.mononym");
        std::fs::create_dir_all(dir.join("samples")).unwrap();
        std::fs::write(dir.join("samples/Old.wav"), b"old").unwrap();
        std::fs::write(dir.join("samples/.Junk.wav.tmp"), b"x").unwrap();
        let keep = ProjectSample {
            name: "Old".into(),
            file: "samples/Old.wav".into(),
            ..ProjectSample::default()
        };
        let mut project = Project::default();
        save_project(&mut project, &dir, &[], &[keep]).unwrap();
        assert!(dir.join("samples/Old.wav").exists());
        assert!(!dir.join("samples/.Junk.wav.tmp").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn validated_clamps_everything() {
        let mut project = Project {
            tempo: f64::NAN,
            master_db: 99.0,
            rhythm: RhythmSettings { ticks_per_step: 7 },
            rhythm_tracks: vec![
                RhythmTrack {
                    clips: vec![Some(RhythmClip {
                        name: Some("  A name far longer than sixteen  ".to_string()),
                        steps: 99,
                        hits: 200,
                        rotation: 500,
                        offset: 100,
                        by_hand: true,
                        placed: Some(format!("x-X{}", "x".repeat(60))),
                    })],
                    playing: Some(3),
                    level: 3.0,
                    pitch: f32::NAN,
                    ..RhythmTrack::default()
                };
                10
            ],
            rolls: vec![
                Roll {
                    note_length: 99,
                    level: f32::NAN,
                    playing: Some(4),
                    scene_clips: vec![Some(0), Some(5)],
                    clips: vec![Some(RollClip {
                        name: None,
                        steps: 0,
                        notes: vec![
                            RollNote {
                                start: 70,
                                length: 1,
                                degree: 0,
                                velocity: 1
                            },
                            RollNote {
                                start: 3,
                                length: 0,
                                degree: 0,
                                velocity: 1
                            },
                        ],
                    })],
                    ..Roll::default()
                };
                9
            ],
            ..Project::default()
        };
        project.view.lanes_height = f32::INFINITY;
        let project = project.validated();
        assert_eq!(project.tempo, 120.0);
        assert_eq!(project.master_db, 6.0);
        assert_eq!(project.rhythm.ticks_per_step, 24);
        assert_eq!(project.rhythm_tracks.len(), 8);
        let track = &project.rhythm_tracks[0];
        assert_eq!(track.clips.len(), CLIP_SLOTS);
        assert_eq!(
            track.clips[0],
            Some(RhythmClip {
                name: Some("A name far longe".to_string()),
                steps: 32,
                hits: 32,
                rotation: 31,
                offset: 31,
                by_hand: true,
                placed: Some(format!("x.x{}", "x".repeat(29))),
            })
        );
        assert_eq!(track.playing, None, "slot 3 is empty");
        assert_eq!((track.level, track.pitch), (1.0, 0.0));
        assert_eq!(project.rolls.len(), 8);
        let roll = &project.rolls[0];
        let clip = roll.clips[0].as_ref().unwrap();
        assert_eq!((clip.steps, roll.note_length), (1, 16));
        assert_eq!(clip.notes.len(), 1);
        assert_eq!(clip.notes[0].length, 1);
        assert_eq!(roll.clips.len(), CLIP_SLOTS);
        assert_eq!(roll.playing, None, "slot 4 is empty");
        assert_eq!(roll.scene_clips.len(), CLIP_SLOTS);
        assert_eq!(&roll.scene_clips[..2], &[Some(0), None]);
        assert_eq!(roll.level, 1.0);
        assert_eq!(project.view.lanes_height, 200.0);

        let mut low = Project {
            tempo: 1.0,
            ..Project::default()
        };
        low.view.lanes_height = 10.0;
        let low = low.validated();
        assert_eq!((low.tempo, low.view.lanes_height), (20.0, 70.0));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let project = Project::from_ron("(version: 1, tempo: 100.0, future_thing: 5)").unwrap();
        assert_eq!(project.tempo, 100.0);
    }

    #[test]
    fn source_round_trips_and_is_omitted_when_none() {
        let mut project = Project::default();
        project.samples.push(ProjectSample {
            name: "A".into(),
            ..ProjectSample::default()
        });
        assert!(!project.to_ron().contains("source"));
        project.samples[0].source = Some("/tmp/A.wav".into());
        let text = project.to_ron();
        assert!(text.contains("source"));
        assert_eq!(Project::from_ron(&text).unwrap(), project);
    }

    #[test]
    fn messages_are_plain_language() {
        let io = |kind, os_code| ProjectError::Io {
            path: "x".into(),
            kind,
            os_code,
            message: "m".into(),
        };
        assert_eq!(
            io(std::io::ErrorKind::Other, Some(28)).save_message("Robot Funk"),
            "Couldn’t save Robot Funk: the disk is full. Your work is still open; try Save As somewhere else."
        );
        assert_eq!(
            io(std::io::ErrorKind::PermissionDenied, None).save_message("R"),
            "Couldn’t save R: Mononym isn’t allowed to write there. Your work is still open; try Save As somewhere else."
        );
        assert!(
            io(std::io::ErrorKind::NotFound, None)
                .save_message("R")
                .ends_with("Your work is still open; try Save As somewhere else.")
        );
        assert_eq!(
            ProjectError::Damaged {
                message: "line 3".into()
            }
            .open_message("R"),
            "Couldn’t open R: project.ron is damaged (line 3)."
        );
        assert_eq!(
            ProjectError::NewerVersion {
                found: 9,
                supported: 1
            }
            .open_message("R"),
            "R was saved by a newer version of Mononym. Update Mononym to open it."
        );
        assert_eq!(
            io(std::io::ErrorKind::NotFound, None).open_message("R"),
            "Couldn’t open R: the file or folder is missing."
        );
    }
}
