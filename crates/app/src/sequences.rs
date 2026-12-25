//! Chord sequences to choose from: the ready-made ones, then the person's
//! own. Their own list belongs to the app, not a project, so it's there in
//! every project. A clip keeps its own copy of the chords, so changing the
//! list never changes a project.

use std::path::Path;

use mononym_core::chord::{Chord, MAX_CHORDS, PRESETS, sequence_names};
use serde::{Deserialize, Serialize};

use crate::project::{self, clean_name};

const SEQUENCES_FILE: &str = "sequences.ron";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sequence {
    pub name: String,
    pub chords: Vec<Chord>,
}

impl Sequence {
    /// The sequence as it can safely be used, or `None` if it has no chords.
    fn cleaned(mut self) -> Option<Self> {
        self.chords.truncate(MAX_CHORDS);
        for chord in &mut self.chords {
            *chord = chord.clamped();
        }
        self.name = clean_name(&self.name)
            .or_else(|| clean_name(&sequence_names(&self.chords)))
            .unwrap_or_default();
        (!self.chords.is_empty()).then_some(self)
    }
}

/// The person's own sequences, as saved in the app's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSequences {
    pub sequences: Vec<Sequence>,
}

impl SavedSequences {
    /// Reads the list. A file that can't be read is moved aside, so saving
    /// again never wipes it, and the message says so.
    pub fn load(config_dir: &Path) -> (Self, Option<String>) {
        let path = config_dir.join(SEQUENCES_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (Self::default(), None);
        };
        match ron::from_str::<Self>(&text) {
            Ok(saved) => {
                let sequences = saved
                    .sequences
                    .into_iter()
                    .filter_map(Sequence::cleaned)
                    .collect();
                (Self { sequences }, None)
            }
            Err(_) => {
                let aside = config_dir.join("sequences-damaged.ron");
                let _ = std::fs::rename(&path, &aside);
                let message = format!(
                    "Couldn’t read your saved chord sequences, so the list starts empty. The old file is kept at {}.",
                    aside.display()
                );
                (Self::default(), Some(message))
            }
        }
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), project::ProjectError> {
        let text =
            ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).unwrap_or_default();
        project::write_atomic(&config_dir.join(SEQUENCES_FILE), &text)
    }

    /// Adds a sequence and returns its place in the list. Without a name it
    /// goes by its chords.
    pub fn add(&mut self, name: Option<&str>, chords: &[Chord]) -> Option<usize> {
        let sequence = Sequence {
            name: name.unwrap_or_default().to_string(),
            chords: chords.to_vec(),
        }
        .cleaned()?;
        self.sequences.push(sequence);
        Some(self.sequences.len() - 1)
    }

    /// Everything there is to choose from, ready-made ones first.
    pub fn choices(&self) -> Vec<Sequence> {
        PRESETS
            .iter()
            .map(|preset| Sequence {
                name: preset.name.to_string(),
                chords: preset.chords.to_vec(),
            })
            .chain(self.sequences.iter().cloned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mononym-sequences-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saved_sequences_come_back_after_the_ready_made_ones() {
        let dir = folder("round-trip");
        let mut saved = SavedSequences::default();
        saved.add(Some("Our spooky one"), &PRESETS[4].chords[..2]);
        saved.add(None, &PRESETS[4].chords[..3]);
        saved.save(&dir).unwrap();
        let (loaded, message) = SavedSequences::load(&dir);
        assert_eq!((&loaded, message), (&saved, None));
        assert_eq!(loaded.sequences[1].name, "Am G F");
        let choices = loaded.choices();
        assert_eq!(choices.len(), PRESETS.len() + 2);
        assert_eq!(choices[PRESETS.len()].name, "Our spooky one");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_list_is_kept_aside() {
        let dir = folder("damaged");
        std::fs::write(dir.join(SEQUENCES_FILE), "(sequences: [oops").unwrap();
        let (loaded, message) = SavedSequences::load(&dir);
        assert_eq!(loaded, SavedSequences::default());
        assert!(message.is_some());
        loaded.save(&dir).unwrap();
        let kept = std::fs::read_to_string(dir.join("sequences-damaged.ron")).unwrap();
        assert_eq!(kept, "(sequences: [oops");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_empty_sequence_is_never_listed() {
        assert_eq!(SavedSequences::default().add(Some("Nothing"), &[]), None);
    }
}
