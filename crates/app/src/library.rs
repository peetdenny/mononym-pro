//! The sample library: folders of samples that belong to the person, not to a
//! project. They are saved in the app's settings, so every project sees the
//! same library. A project still keeps its own copy of each sample a track
//! uses (see `project.rs`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::project;

const LIBRARY_FILE: &str = "library.ron";
/// How deep a scan goes below each library folder.
const MAX_DEPTH: usize = 8;
/// A scan stops listing files after this many, so pointing the library at a
/// whole disk can't stall the app for long.
pub const MAX_FILES: usize = 20_000;
/// Search shows at most this many results.
pub const MAX_RESULTS: usize = 200;

/// What is saved: the folders, and whether the panel was open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibrarySettings {
    pub folders: Vec<PathBuf>,
    pub open: bool,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            // Open on first run, so the browser is found.
            open: true,
        }
    }
}

impl LibrarySettings {
    pub fn load(config_dir: &Path) -> Self {
        std::fs::read_to_string(config_dir.join(LIBRARY_FILE))
            .ok()
            .and_then(|text| ron::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), project::ProjectError> {
        let _ = std::fs::create_dir_all(config_dir);
        let text =
            ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).unwrap_or_default();
        project::write_atomic(&config_dir.join(LIBRARY_FILE), &text)
    }

    /// Adds a folder, unless it or a folder containing it is already there.
    /// Folders inside the new one are replaced by it. Returns whether the
    /// library changed.
    pub fn add(&mut self, folder: PathBuf) -> bool {
        if self
            .folders
            .iter()
            .any(|existing| folder.starts_with(existing))
        {
            return false;
        }
        self.folders
            .retain(|existing| !existing.starts_with(&folder));
        self.folders.push(folder);
        true
    }
}

/// A scanned folder: its subfolders and sample files, sorted by name.
/// Folders with no samples anywhere inside are left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    pub name: String,
    pub folders: Vec<Folder>,
    pub files: Vec<PathBuf>,
}

impl Folder {
    /// Every file in this folder and below.
    pub fn all_files(&self) -> impl Iterator<Item = &PathBuf> {
        let mut stack = vec![self];
        let mut files: Vec<&PathBuf> = Vec::new();
        while let Some(folder) = stack.pop() {
            files.extend(folder.files.iter());
            stack.extend(folder.folders.iter());
        }
        files.into_iter()
    }

    /// The folder at `path`, this one or any below it.
    pub fn find(&self, path: &Path) -> Option<&Folder> {
        if self.path == path {
            return Some(self);
        }
        if !path.starts_with(&self.path) {
            return None;
        }
        self.folders.iter().find_map(|folder| folder.find(path))
    }

    pub fn file_count(&self) -> usize {
        self.files.len() + self.folders.iter().map(Folder::file_count).sum::<usize>()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Scans a library folder. `None` if it can't be read (moved, unplugged).
pub fn scan(root: &Path) -> Option<Folder> {
    std::fs::read_dir(root).ok()?;
    let mut budget = MAX_FILES;
    Some(scan_folder(root, 0, &mut budget).unwrap_or_else(|| Folder {
        path: root.to_path_buf(),
        name: file_name(root),
        ..Folder::default()
    }))
}

fn scan_folder(dir: &Path, depth: usize, budget: &mut usize) -> Option<Folder> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        if hidden {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => dirs.push(path),
            Ok(kind) if kind.is_file() && mononym_engine::is_sample_file(&path) => files.push(path),
            _ => {}
        }
    }
    files.sort_by_key(|path| file_name(path).to_lowercase());
    dirs.sort_by_key(|path| file_name(path).to_lowercase());
    files.truncate(*budget);
    *budget -= files.len();

    let mut folders = Vec::new();
    if depth < MAX_DEPTH {
        for sub in dirs {
            if *budget == 0 {
                break;
            }
            if let Some(folder) = scan_folder(&sub, depth + 1, budget) {
                folders.push(folder);
            }
        }
    }
    if files.is_empty() && folders.is_empty() {
        return None;
    }
    Some(Folder {
        path: dir.to_path_buf(),
        name: file_name(dir),
        folders,
        files,
    })
}

/// Files whose names contain every word of `query`, ignoring case, in
/// library order. An empty query finds nothing.
pub fn search<'a>(folders: impl IntoIterator<Item = &'a Folder>, query: &str) -> Vec<PathBuf> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for folder in folders {
        let mut files: Vec<&PathBuf> = folder.all_files().collect();
        files.sort();
        for path in files {
            let name = file_name(path).to_lowercase();
            if words.iter().all(|word| name.contains(word.as_str())) {
                found.push(path.clone());
                if found.len() == MAX_RESULTS {
                    return found;
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mononym-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn scans_samples_into_a_sorted_tree() {
        let root = temp_dir("scan");
        touch(&root.join("Kicks/kick 2.wav"));
        touch(&root.join("Kicks/Kick 1.WAV"));
        touch(&root.join("Kicks/notes.txt"));
        touch(&root.join("Snares/Deep/snare.flac"));
        touch(&root.join("Empty/readme.md"));
        touch(&root.join(".hidden/secret.wav"));
        touch(&root.join("loop.aiff"));

        let tree = scan(&root).unwrap();
        assert_eq!(tree.files, vec![root.join("loop.aiff")]);
        let names: Vec<&str> = tree.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Kicks", "Snares"],
            "empty and hidden folders are left out"
        );
        assert_eq!(
            tree.folders[0].files,
            vec![root.join("Kicks/Kick 1.WAV"), root.join("Kicks/kick 2.wav")]
        );
        assert_eq!(tree.folders[1].folders[0].name, "Deep");
        assert_eq!(tree.file_count(), 4);
        assert_eq!(tree.find(&root.join("Snares/Deep")).unwrap().name, "Deep");
        assert!(tree.find(&root.join("Elsewhere")).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_folder_scans_as_none() {
        assert!(scan(Path::new("/no/such/mononym/folder")).is_none());
    }

    #[test]
    fn search_matches_every_word_ignoring_case() {
        let root = temp_dir("search");
        touch(&root.join("Drums/Kick Vinyl 01.wav"));
        touch(&root.join("Drums/Snare Vinyl 01.wav"));
        touch(&root.join("Keys/Rhodes C3.wav"));
        let tree = scan(&root).unwrap();
        assert_eq!(
            search([&tree], "vinyl KICK"),
            vec![root.join("Drums/Kick Vinyl 01.wav")]
        );
        assert_eq!(search([&tree], "vinyl").len(), 2);
        assert!(search([&tree], "   ").is_empty());
        assert!(search([&tree], "bass").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn adding_a_folder_skips_duplicates_and_absorbs_subfolders() {
        let mut settings = LibrarySettings::default();
        assert!(settings.add(PathBuf::from("/samples/drums")));
        assert!(!settings.add(PathBuf::from("/samples/drums")));
        assert!(!settings.add(PathBuf::from("/samples/drums/kicks")));
        assert!(settings.add(PathBuf::from("/samples")));
        assert_eq!(settings.folders, vec![PathBuf::from("/samples")]);
    }

    #[test]
    fn settings_round_trip_and_default_when_absent() {
        let dir = temp_dir("settings");
        assert_eq!(LibrarySettings::load(&dir), LibrarySettings::default());
        let settings = LibrarySettings {
            folders: vec![PathBuf::from("/a"), PathBuf::from("/b c")],
            open: false,
        };
        settings.save(&dir).unwrap();
        assert_eq!(LibrarySettings::load(&dir), settings);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
