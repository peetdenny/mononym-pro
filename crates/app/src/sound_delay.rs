//! How late recordings in time are, for each microphone and sound output
//! that has been checked. It belongs to the app, not a project.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::project;

const SETTINGS_FILE: &str = "recording_delay.ron";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Delay {
    microphone: String,
    output: String,
    secs: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundDelays {
    delays: Vec<Delay>,
}

impl SoundDelays {
    pub fn load(config_dir: &Path) -> Self {
        std::fs::read_to_string(config_dir.join(SETTINGS_FILE))
            .ok()
            .and_then(|text| ron::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), project::ProjectError> {
        let _ = std::fs::create_dir_all(config_dir);
        let text =
            ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).unwrap_or_default();
        project::write_atomic(&config_dir.join(SETTINGS_FILE), &text)
    }

    /// `None` if this pair hasn't been checked.
    pub fn get(&self, microphone: &str, output: &str) -> Option<f32> {
        self.delays
            .iter()
            .find(|delay| delay.microphone == microphone && delay.output == output)
            .map(|delay| delay.secs)
    }

    pub fn set(&mut self, microphone: &str, output: &str, secs: f32) {
        self.delays
            .retain(|delay| delay.microphone != microphone || delay.output != output);
        self.delays.push(Delay {
            microphone: microphone.to_string(),
            output: output.to_string(),
            secs,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_microphone_and_output_keeps_its_own_delay() {
        let dir = std::env::temp_dir().join(format!("mononym-delay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut delays = SoundDelays::load(&dir);
        assert_eq!(delays.get("Mac", "Speakers"), None);
        delays.set("Mac", "Speakers", 0.030);
        delays.set("Mac", "Headphones", 0.010);
        delays.set("Mac", "Speakers", 0.035);
        delays.save(&dir).unwrap();
        let loaded = SoundDelays::load(&dir);
        assert_eq!(loaded.get("Mac", "Speakers"), Some(0.035));
        assert_eq!(loaded.get("Mac", "Headphones"), Some(0.010));
        assert_eq!(loaded.get("USB", "Speakers"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
