//! The Mononym project format: a `.mononym` folder holding `project.ron`, a
//! `samples/` folder with every used sample, and a `recovery.ron` autosave.
//!
//! `project.ron` is pretty-printed RON with a version header. Writes are
//! atomic (write `.tmp`, flush, rename), so a crash mid-save keeps the
//! previous file intact.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PROJECT_VERSION: u32 = 1;
pub const PROJECT_FILE: &str = "project.ron";
pub const RECOVERY_FILE: &str = "recovery.ron";
pub const SAMPLES_DIR: &str = "samples";
pub const PROJECT_EXTENSION: &str = "mononym";

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("could not read or write {path}: {message}")]
    Io { path: String, message: String },
    #[error("project.ron is damaged ({message})")]
    Damaged { message: String },
    #[error(
        "this project was saved by a newer version of Mononym (format {found}, this app supports {supported})"
    )]
    NewerVersion { found: u32, supported: u32 },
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
    pub rolls: Vec<Roll>,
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
            rolls: Vec::new(),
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
}

impl Default for ProjectTuning {
    fn default() -> Self {
        Self {
            id: "edo19".to_string(),
            divisions: Some(19),
            ratios: None,
            reference_hz: 261.625_565_3,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RhythmTrack {
    pub name: String,
    pub colour: usize,
    pub steps: u32,
    pub hits: u32,
    pub rotation: u32,
    pub offset: u32,
    /// Sample name; `Project::samples` maps it to a file in the project.
    pub sample: Option<String>,
    pub level: f32,
    pub pitch: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for RhythmTrack {
    fn default() -> Self {
        Self {
            name: "Euclid".to_string(),
            colour: 0,
            steps: 8,
            hits: 3,
            rotation: 0,
            offset: 0,
            sample: None,
            level: 0.8,
            pitch: 0.0,
            muted: false,
            soloed: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Roll {
    pub name: String,
    pub colour: usize,
    pub voice: String,
    pub steps: u32,
    pub note_length: u8,
    pub notes: Vec<RollNote>,
}

impl Default for Roll {
    fn default() -> Self {
        Self {
            name: "Roll".to_string(),
            colour: 0,
            voice: "sine".to_string(),
            steps: 16,
            note_length: 2,
            notes: Vec::new(),
        }
    }
}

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
        // version 1 is the current format; future migrations go here.
        self.version = PROJECT_VERSION;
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

/// Writes `contents` to `path` via a temporary file and a rename, so a crash
/// never leaves a half-written file.
pub fn write_atomic(path: &Path, contents: &str) -> Result<(), ProjectError> {
    use std::io::Write;

    let io_error = |err: std::io::Error| ProjectError::Io {
        path: path.display().to_string(),
        message: err.to_string(),
    };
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
    std::fs::rename(&temporary, path).map_err(io_error)?;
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

/// Saves the project to `dir`, copying used samples in and pruning unused
/// ones. Sample files are deduplicated by content hash.
pub fn save_project(
    project: &mut Project,
    dir: &Path,
    samples: &[SampleToStore],
    preserved: &[ProjectSample],
) -> Result<(), ProjectError> {
    let samples_dir = dir.join(SAMPLES_DIR);
    std::fs::create_dir_all(&samples_dir).map_err(|err| ProjectError::Io {
        path: samples_dir.display().to_string(),
        message: err.to_string(),
    })?;

    // Hash everything already stored.
    let mut stored: HashMap<String, String> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(&samples_dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_file()
                && let Some(hash) = sha256_file(&path)
                && let Some(name) = path.file_name().and_then(|name| name.to_str())
            {
                stored.insert(hash, name.to_string());
            }
        }
    }

    let mut used_files = Vec::new();
    let mut entries = Vec::new();
    for sample in samples {
        let Some(hash) = sha256_file(&sample.source) else {
            continue;
        };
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
                std::fs::copy(&sample.source, samples_dir.join(&file_name)).map_err(|err| {
                    ProjectError::Io {
                        path: sample.source.display().to_string(),
                        message: err.to_string(),
                    }
                })?;
                stored.insert(hash.clone(), file_name.clone());
                file_name
            }
        };
        used_files.push(file_name.clone());
        entries.push(ProjectSample {
            name: sample.name.clone(),
            file: format!("{SAMPLES_DIR}/{file_name}"),
            original_name: sample.original_name.clone(),
            bank: sample.bank.clone(),
            hash: Some(hash),
        });
    }

    // Drop samples no track uses any more.
    if let Ok(files) = std::fs::read_dir(&samples_dir) {
        for entry in files.filter_map(Result::ok) {
            let path = entry.path();
            let is_used = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| used_files.iter().any(|used| used == name));
            if path.is_file() && !is_used {
                let _ = std::fs::remove_file(&path);
            }
        }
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
    write_atomic(&dir.join(PROJECT_FILE), &project.to_ron())
}

/// Reads `project.ron` from a project folder.
pub fn load_project(dir: &Path) -> Result<Project, ProjectError> {
    let path = dir.join(PROJECT_FILE);
    let text = std::fs::read_to_string(&path).map_err(|err| ProjectError::Io {
        path: path.display().to_string(),
        message: err.to_string(),
    })?;
    Project::from_ron(&text).map(Project::migrated)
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
    Project::from_ron(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    steps: 5 + index as u32,
                    hits: 2 + index as u32,
                    rotation: index as u32 % 3,
                    offset: index as u32,
                    sample: Some(format!("Sample {index}")),
                    level: 0.5 + index as f32 * 0.05,
                    pitch: index as f32 - 3.0,
                    muted: index % 2 == 0,
                    soloed: index == 3,
                })
                .collect(),
            rolls: vec![
                Roll {
                    name: "Lead".to_string(),
                    colour: 1,
                    voice: "saw".to_string(),
                    steps: 16,
                    note_length: 3,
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
                },
                Roll {
                    name: "Bass".to_string(),
                    colour: 2,
                    voice: "triangle".to_string(),
                    steps: 12,
                    note_length: 1,
                    notes: vec![RollNote {
                        start: 2,
                        length: 4,
                        degree: -5,
                        velocity: 90,
                    }],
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
}
