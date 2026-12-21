//! The samples the open project knows about, each with a stable id in the
//! engine's sample table.
//!
//! Tracks refer to a sample by its registry name, which is unique within the
//! project. Browsing to another bank doesn't touch the registry, so tracks
//! keep playing what they were given; a sample is registered when a track
//! first picks it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mononym_engine::{MAX_SAMPLES, SampleData};

use crate::project::ProjectSample;

#[derive(Clone, Debug)]
pub struct RegisteredSample {
    /// Slot in the engine's sample table.
    pub id: u16,
    /// The name tracks use. Unique within the registry.
    pub name: String,
    /// The file name it came from, for relinking.
    pub original_name: String,
    pub bank: Option<String>,
    /// The original file, when known. Used to copy it in on save, and to
    /// reload it from a recovery file before the project has been saved.
    pub source: Option<PathBuf>,
    /// Where it is stored inside the project ("samples/Kick.wav"), once saved.
    pub file: Option<String>,
    pub hash: Option<String>,
    /// The decoded audio, or `None` while the sample is missing.
    pub data: Option<Arc<SampleData>>,
}

#[derive(Default)]
pub struct SampleRegistry {
    entries: Vec<RegisteredSample>,
}

/// What a registration asks of the engine.
pub struct Registered {
    pub name: String,
    /// Set when the engine's table must be updated for this id.
    pub upload: Option<(u16, Arc<SampleData>)>,
}

impl SampleRegistry {
    pub fn entries(&self) -> &[RegisteredSample] {
        &self.entries
    }

    pub fn get(&self, name: &str) -> Option<&RegisteredSample> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// The engine id for a sample that is loaded, `None` if it is missing.
    pub fn playable_id(&self, name: &str) -> Option<u16> {
        self.get(name)
            .filter(|entry| entry.data.is_some())
            .map(|entry| entry.id)
    }

    pub fn is_missing(&self, name: &str) -> bool {
        self.get(name).is_none_or(|entry| entry.data.is_none())
    }

    /// Registers a decoded sample, reusing the entry for the same source
    /// file if there is one. `in_use` names the samples tracks refer to; when
    /// the table is full, entries outside it are dropped to make room.
    /// Returns `None` only when every id is taken by a sample in use.
    pub fn register(
        &mut self,
        data: Arc<SampleData>,
        bank: Option<String>,
        in_use: &[String],
    ) -> Option<(Registered, Vec<u16>)> {
        if let Some(source) = &data.source
            && let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.source.as_deref() == Some(source.as_path()))
        {
            let upload = if entry.data.is_none() {
                entry.data = Some(Arc::clone(&data));
                Some((entry.id, data))
            } else {
                None
            };
            return Some((
                Registered {
                    name: entry.name.clone(),
                    upload,
                },
                Vec::new(),
            ));
        }

        let mut freed = Vec::new();
        if self.entries.len() >= MAX_SAMPLES {
            freed = self.drop_unused(in_use);
        }
        let id = self.free_id()?;
        let name = self.unique_name(&data.name);
        let original_name = data
            .source
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{}.wav", data.name));
        self.entries.push(RegisteredSample {
            id,
            name: name.clone(),
            original_name,
            bank,
            source: data.source.clone(),
            file: None,
            hash: None,
            data: Some(Arc::clone(&data)),
        });
        freed.retain(|freed| *freed != id);
        Some((
            Registered {
                name,
                upload: Some((id, data)),
            },
            freed,
        ))
    }

    /// Rebuilds the registry from a project's sample list. Each sample is
    /// read from the project folder if it has been stored there, otherwise
    /// from its original file. Returns the ids that held something before,
    /// so the caller can clear them in the engine, and the uploads to send.
    pub fn load_project(
        &mut self,
        samples: &[ProjectSample],
        project_dir: Option<&Path>,
    ) -> (Vec<u16>, Vec<(u16, Arc<SampleData>)>) {
        let old: Vec<u16> = self.entries.iter().map(|entry| entry.id).collect();
        self.entries.clear();
        let mut uploads = Vec::new();
        for sample in samples.iter().take(MAX_SAMPLES) {
            if self.get(&sample.name).is_some() {
                continue;
            }
            let stored = project_dir
                .filter(|_| !sample.file.is_empty())
                .map(|dir| dir.join(&sample.file));
            let source = sample.source.as_ref().map(PathBuf::from);
            let data = stored
                .iter()
                .chain(source.iter())
                .find_map(|path| mononym_engine::load_sample(path).ok())
                .map(|mut data| {
                    data.name = sample.name.clone();
                    Arc::new(data)
                });
            let id = self.entries.len() as u16;
            if let Some(data) = &data {
                uploads.push((id, Arc::clone(data)));
            }
            self.entries.push(RegisteredSample {
                id,
                name: sample.name.clone(),
                original_name: sample.original_name.clone(),
                bank: sample.bank.clone(),
                source,
                file: (!sample.file.is_empty()).then(|| sample.file.clone()),
                hash: sample.hash.clone(),
                data,
            });
        }
        let cleared = old
            .into_iter()
            .filter(|id| !uploads.iter().any(|(new, _)| new == id))
            .collect();
        (cleared, uploads)
    }

    /// The project's sample list: every registered sample a track uses.
    /// The original path is kept only for samples not yet stored in the
    /// project, so a recovery file can reload them.
    pub fn to_project(&self, used: &[String]) -> Vec<ProjectSample> {
        self.entries
            .iter()
            .filter(|entry| used.contains(&entry.name))
            .map(|entry| ProjectSample {
                name: entry.name.clone(),
                file: entry.file.clone().unwrap_or_default(),
                original_name: entry.original_name.clone(),
                bank: entry.bank.clone(),
                hash: entry.hash.clone(),
                source: if entry.file.is_none() {
                    entry.source.as_ref().map(|path| path.display().to_string())
                } else {
                    None
                },
            })
            .collect()
    }

    /// Records where a save stored each sample.
    pub fn mark_saved(&mut self, stored: &[ProjectSample]) {
        for sample in stored {
            if let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.name == sample.name)
            {
                entry.file = Some(sample.file.clone());
                entry.hash = sample.hash.clone();
            }
        }
    }

    /// Puts audio back into a missing entry (after "Find samples").
    pub fn relink(&mut self, name: &str, mut data: SampleData) -> Option<(u16, Arc<SampleData>)> {
        let entry = self.entries.iter_mut().find(|entry| entry.name == name)?;
        data.name = entry.name.clone();
        let data = Arc::new(data);
        if entry.source.is_none() {
            entry.source = data.source.clone();
        }
        entry.data = Some(Arc::clone(&data));
        Some((entry.id, data))
    }

    fn free_id(&self) -> Option<u16> {
        (0..MAX_SAMPLES as u16).find(|id| !self.entries.iter().any(|entry| entry.id == *id))
    }

    fn unique_name(&self, base: &str) -> String {
        if self.get(base).is_none() {
            return base.to_string();
        }
        (2..)
            .map(|counter| format!("{base} ({counter})"))
            .find(|name| self.get(name).is_none())
            .unwrap_or_else(|| base.to_string())
    }

    fn drop_unused(&mut self, in_use: &[String]) -> Vec<u16> {
        let freed = self
            .entries
            .iter()
            .filter(|entry| !in_use.contains(&entry.name))
            .map(|entry| entry.id)
            .collect();
        self.entries.retain(|entry| in_use.contains(&entry.name));
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str, source: Option<&str>) -> Arc<SampleData> {
        Arc::new(SampleData {
            name: name.to_string(),
            samples: Arc::new(vec![0.0; 4]),
            sample_rate: 48_000,
            source: source.map(PathBuf::from),
        })
    }

    #[test]
    fn same_name_from_two_banks_gets_two_entries() {
        let mut registry = SampleRegistry::default();
        let (a, _) = registry
            .register(sample("Kick", Some("/a/Kick.wav")), Some("a".into()), &[])
            .unwrap();
        let (b, _) = registry
            .register(sample("Kick", Some("/b/Kick.wav")), Some("b".into()), &[])
            .unwrap();
        assert_eq!(a.name, "Kick");
        assert_eq!(b.name, "Kick (2)");
        assert_ne!(a.upload.unwrap().0, b.upload.unwrap().0);
    }

    #[test]
    fn same_file_registers_once() {
        let mut registry = SampleRegistry::default();
        let (first, _) = registry
            .register(sample("Kick", Some("/a/Kick.wav")), None, &[])
            .unwrap();
        let (again, _) = registry
            .register(sample("Kick", Some("/a/Kick.wav")), None, &[])
            .unwrap();
        assert_eq!(first.name, again.name);
        assert!(again.upload.is_none());
        assert_eq!(registry.entries().len(), 1);
    }

    #[test]
    fn full_table_drops_unused_entries() {
        let mut registry = SampleRegistry::default();
        for index in 0..MAX_SAMPLES {
            let path = format!("/bank/{index}.wav");
            registry
                .register(sample(&index.to_string(), Some(&path)), None, &[])
                .unwrap();
        }
        let in_use = vec!["7".to_string()];
        let (registered, freed) = registry
            .register(sample("new", Some("/bank/new.wav")), None, &in_use)
            .unwrap();
        assert!(registry.get("7").is_some());
        assert_eq!(registry.entries().len(), 2);
        assert!(!freed.contains(&registry.get("7").unwrap().id));
        assert!(!freed.contains(&registered.upload.unwrap().0));
    }

    #[test]
    fn unsaved_samples_keep_their_source_for_recovery() {
        let mut registry = SampleRegistry::default();
        registry
            .register(sample("Kick", Some("/a/Kick.wav")), None, &[])
            .unwrap();
        let used = vec!["Kick".to_string()];
        let listed = registry.to_project(&used);
        assert_eq!(listed[0].source.as_deref(), Some("/a/Kick.wav"));
        assert_eq!(listed[0].file, "");

        registry.mark_saved(&[ProjectSample {
            file: "samples/Kick.wav".into(),
            hash: Some("abc".into()),
            ..listed[0].clone()
        }]);
        let listed = registry.to_project(&used);
        assert_eq!(listed[0].source, None);
        assert_eq!(listed[0].file, "samples/Kick.wav");
    }

    #[test]
    fn missing_project_samples_are_listed() {
        let mut registry = SampleRegistry::default();
        let (cleared, uploads) = registry.load_project(
            &[ProjectSample {
                name: "Snare".into(),
                file: "samples/Snare.wav".into(),
                original_name: "Snare.wav".into(),
                bank: None,
                hash: None,
                source: None,
            }],
            Some(Path::new("/nowhere")),
        );
        assert!(cleared.is_empty());
        assert!(uploads.is_empty());
        assert!(registry.is_missing("Snare"));
        assert_eq!(registry.playable_id("Snare"), None);
    }
}
