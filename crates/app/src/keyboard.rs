//! MIDI keyboards: any that are plugged in play the selected roll.
//!
//! Key presses go from the system's MIDI threads straight to the audio
//! thread (see `mononym_engine::live`), so a busy or minimised window can't
//! delay them. This module finds the keyboards, reads their messages and
//! decides which note each key plays.

use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui;
use midir::{MidiInput, MidiInputConnection};
use mononym_engine::{KeyEvent, KeyMap, KeySender};
use serde::{Deserialize, Serialize};

use crate::tuning_choice::Tuning;
use crate::{launchpad, project};

const SETTINGS_FILE: &str = "keyboard.ron";
/// How often to look for a keyboard being plugged in or out.
const SCAN_EVERY: Duration = Duration::from_secs(2);

/// How the keys map onto a tuning that doesn't have 12 notes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyLayout {
    #[default]
    Piano,
    Scale,
    EveryStep,
}

impl KeyLayout {
    pub const ALL: [Self; 3] = [Self::Piano, Self::Scale, Self::EveryStep];

    pub fn label(self) -> &'static str {
        match self {
            Self::Piano => "Like a piano",
            Self::Scale => "Scale",
            Self::EveryStep => "Every step",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Piano => "Each key plays the nearest note in the tuning, so octaves line up",
            Self::Scale => {
                "The white keys play the 7 notes of your scale, and the black keys are silent"
            }
            Self::EveryStep => "Each key plays the next note in the tuning, up from middle C",
        }
    }

    pub fn map(self, tuning: &Tuning) -> KeyMap {
        match (self, &tuning.scale) {
            (Self::Scale, Some(scale)) => KeyMap::scale(scale, tuning.system.len()),
            // A tuning with fewer than 7 notes has no scale.
            (Self::Piano | Self::Scale, _) => KeyMap::nearest(&tuning.system),
            (Self::EveryStep, _) => KeyMap::every_step(),
        }
    }
}

/// What the app remembers between runs. It belongs to the app, not a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyboardSettings {
    pub keys: KeyLayout,
}

impl KeyboardSettings {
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

/// Reads one MIDI message, from any channel. `None` for ones Mononym
/// doesn't use, such as pitch bend and the volume knob.
fn read_message(bytes: &[u8]) -> Option<KeyEvent> {
    let &[status, first, value] = bytes else {
        return None;
    };
    if first > 127 || value > 127 {
        return None;
    }
    match (status & 0xF0, first) {
        (0x80, key) => Some(KeyEvent::Up { key }),
        // Many keyboards send a press at velocity 0 to mean a release.
        (0x90, key) if value == 0 => Some(KeyEvent::Up { key }),
        (0x90, key) => Some(KeyEvent::Down {
            key,
            velocity: value,
        }),
        (0xB0, 64) => Some(KeyEvent::Sustain(value >= 64)),
        // All sound off, and all notes off.
        (0xB0, 120 | 123) => Some(KeyEvent::AllOff),
        _ => None,
    }
}

/// Whether a MIDI port may be a keyboard: anything but a Launchpad, our own
/// ports, and the ones the system makes for joining apps together.
fn is_keyboard(name: &str) -> bool {
    !launchpad::is_launchpad(name)
        && !["Mononym", "IAC Driver", "Midi Through"]
            .iter()
            .any(|other| name.starts_with(other))
}

struct Link {
    /// Kept for as long as keys should arrive.
    _input: MidiInputConnection<()>,
    id: String,
}

/// The MIDI keyboards, whether or not any are plugged in.
#[derive(Default)]
pub struct Keyboard {
    /// Used only to list ports; `None` where the system has no MIDI.
    find: Option<MidiInput>,
    links: Vec<Link>,
    last_scan: Option<Instant>,
}

impl Keyboard {
    pub fn is_connected(&self) -> bool {
        !self.links.is_empty()
    }

    /// Notices keyboards being plugged in or out. Call it every frame; it
    /// only looks every couple of seconds.
    pub fn scan(&mut self, ctx: &egui::Context, keys: &KeySender) {
        let due = self
            .last_scan
            .map_or(Duration::ZERO, |at| SCAN_EVERY.saturating_sub(at.elapsed()));
        if !due.is_zero() {
            ctx.request_repaint_after(due);
            return;
        }
        self.last_scan = Some(Instant::now());
        ctx.request_repaint_after(SCAN_EVERY);
        if self.find.is_none() {
            self.find = MidiInput::new("Mononym").ok();
        }
        let Some(find) = &self.find else {
            return;
        };
        let ports = find.ports();
        let before = self.links.len();
        self.links
            .retain(|link| ports.iter().any(|port| port.id() == link.id));
        if self.links.len() < before {
            // Its keys can't be let go of any more.
            keys.send(KeyEvent::AllOff);
        }
        for port in &ports {
            let id = port.id();
            let known = self.links.iter().any(|link| link.id == id);
            if known || !find.port_name(port).is_ok_and(|name| is_keyboard(&name)) {
                continue;
            }
            // A port that won't open is tried again at the next scan.
            if let Some(link) = open(port, id, keys.clone()) {
                self.links.push(link);
            }
        }
    }
}

fn open(port: &midir::MidiInputPort, id: String, keys: KeySender) -> Option<Link> {
    let input = MidiInput::new("Mononym")
        .ok()?
        .connect(
            port,
            "Mononym keys",
            move |_, bytes, ()| {
                if let Some(event) = read_message(bytes) {
                    keys.send(event);
                }
            },
            (),
        )
        .ok()?;
    Some(Link { _input: input, id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_keys_and_sustain_on_any_channel() {
        let down = |key, velocity| Some(KeyEvent::Down { key, velocity });
        assert_eq!(read_message(&[0x90, 60, 100]), down(60, 100));
        assert_eq!(read_message(&[0x95, 0, 1]), down(0, 1));
        assert_eq!(
            read_message(&[0x80, 60, 64]),
            Some(KeyEvent::Up { key: 60 })
        );
        assert_eq!(read_message(&[0x90, 60, 0]), Some(KeyEvent::Up { key: 60 }));
        assert_eq!(
            read_message(&[0xB0, 64, 127]),
            Some(KeyEvent::Sustain(true))
        );
        assert_eq!(read_message(&[0xB3, 64, 0]), Some(KeyEvent::Sustain(false)));
        assert_eq!(read_message(&[0xB0, 123, 0]), Some(KeyEvent::AllOff));
    }

    #[test]
    fn ignores_everything_else() {
        // The knob, modulation, pitch bend, clock, and broken messages.
        let others: [&[u8]; 7] = [
            &[0xB0, 7, 90],
            &[0xB0, 1, 127],
            &[0xE0, 0, 64],
            &[0xF8],
            &[],
            &[0x90, 60],
            &[0x90, 200, 100],
        ];
        for bytes in others {
            assert_eq!(read_message(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn a_launchpad_is_not_a_keyboard() {
        assert!(is_keyboard("Keystation Mini 32 MK3"));
        for name in [
            "LPMiniMK3 MIDI",
            "LPMiniMK3 DAW",
            "Launchpad Mini MK3 LPMiniMK3 MI",
            "Mononym:Mononym out",
            "IAC Driver Bus 1",
            "Midi Through:Midi Through Port-0",
        ] {
            assert!(!is_keyboard(name), "{name}");
        }
    }

    #[test]
    fn settings_round_trip_and_survive_a_bad_file() {
        let dir = std::env::temp_dir().join(format!("mononym-keyboard-{}", std::process::id()));
        assert_eq!(KeyboardSettings::load(&dir), KeyboardSettings::default());
        let settings = KeyboardSettings {
            keys: KeyLayout::EveryStep,
        };
        settings.save(&dir).unwrap();
        assert_eq!(KeyboardSettings::load(&dir), settings);
        std::fs::write(dir.join(SETTINGS_FILE), "nonsense").unwrap();
        assert_eq!(KeyboardSettings::load(&dir), KeyboardSettings::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
