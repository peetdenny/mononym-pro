//! The metronome's settings and its button. The clicks themselves come from
//! the engine, in time with the master clock.

use std::path::Path;

use eframe::egui;
use egui::{Color32, Stroke};
use serde::{Deserialize, Serialize};

use crate::project;

const SETTINGS_FILE: &str = "metronome.ron";

/// What the app remembers between runs. It belongs to the app, not a project.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetronomeSettings {
    pub on: bool,
    /// From 0 to 1.
    pub level: f32,
}

impl Default for MetronomeSettings {
    fn default() -> Self {
        Self {
            on: false,
            level: 0.5,
        }
    }
}

impl MetronomeSettings {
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
}

/// Which way the pendulum leans on a beat: one side, then the other, and
/// upright while nothing plays.
pub fn lean(beat: Option<u64>) -> f32 {
    match beat {
        None => 0.0,
        Some(beat) if beat % 2 == 0 => -1.0,
        Some(_) => 1.0,
    }
}

/// Draws a metronome, because the app's fonts have no glyph for one.
pub fn paint_icon(painter: &egui::Painter, centre: egui::Pos2, lean: f32, ink: Color32) {
    let at = |x: f32, y: f32| centre + egui::vec2(x, y);
    let stroke = Stroke::new(1.4_f32, ink);
    painter.add(egui::Shape::closed_line(
        vec![at(-2.5, -7.0), at(2.5, -7.0), at(6.0, 7.0), at(-6.0, 7.0)],
        stroke,
    ));
    painter.line_segment([at(-4.8, 3.5), at(4.8, 3.5)], stroke);
    painter.line_segment([at(0.0, 3.5), at(lean * 5.5, -5.0)], stroke);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_default_when_absent() {
        let dir = std::env::temp_dir().join(format!("mononym-metronome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            MetronomeSettings::load(&dir),
            MetronomeSettings::default(),
            "off until it's asked for"
        );
        let settings = MetronomeSettings {
            on: true,
            level: 0.25,
        };
        settings.save(&dir).unwrap();
        assert_eq!(MetronomeSettings::load(&dir), settings);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
