//! Notes played by hand on a MIDI keyboard. Key events come straight from
//! the MIDI threads through their own queue, so the UI can't delay them, and
//! this keeps track of which keys are sounding and on which roll.

use std::sync::{Arc, Mutex};

use mononym_core::scale::Scale;
use mononym_core::tuning::TuningSystem;
use rtrb::{Consumer, Producer, RingBuffer};

/// Keys a MIDI keyboard can send.
pub const KEYS: usize = 128;
const QUEUE: usize = 1024;

/// Something that happened on the keyboard. Keys are MIDI note numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Down {
        key: u8,
        velocity: u8,
    },
    Up {
        key: u8,
    },
    Sustain(bool),
    /// Lets go of everything, such as when the keyboard is unplugged.
    AllOff,
}

/// Sends key events to the audio thread. Clones share one queue; the lock is
/// only ever taken by the threads sending, never by the audio thread.
#[derive(Clone)]
pub struct KeySender(Arc<Mutex<Producer<KeyEvent>>>);

impl KeySender {
    pub fn send(&self, event: KeyEvent) {
        let mut queue = match self.0.lock() {
            Ok(queue) => queue,
            Err(poisoned) => poisoned.into_inner(),
        };
        // Only full if the audio has stopped, and then nothing is heard.
        let _ = queue.push(event);
    }
}

pub fn key_queue() -> (KeySender, Consumer<KeyEvent>) {
    let (producer, consumer) = RingBuffer::new(QUEUE);
    (KeySender(Arc::new(Mutex::new(producer))), consumer)
}

/// The scale degree each key plays; `None` for a key that plays nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyMap(pub [Option<i16>; KEYS]);

impl KeyMap {
    pub fn silent() -> Self {
        Self([None; KEYS])
    }

    /// Each key plays the note of `tuning` nearest its usual piano pitch.
    pub fn nearest(tuning: &TuningSystem) -> Self {
        use mononym_core::tuning::Cents;
        Self(std::array::from_fn(|key| {
            let pitch = Cents::from_midi_note(key as f64);
            i16::try_from(tuning.nearest_degree(pitch)).ok()
        }))
    }

    /// The scale on the white keys, from C, in a tuning of `len` notes. The
    /// black keys are silent.
    pub fn scale(scale: &Scale, len: usize) -> Self {
        const WHITE: [usize; 7] = [0, 2, 4, 5, 7, 9, 11];
        Self(std::array::from_fn(|key| {
            let place = WHITE.iter().position(|white| *white == key % 12)?;
            // Middle C, key 60, is the root.
            let octave = (key / 12) as i32 - 5;
            i16::try_from(octave * len as i32 + i32::from(scale.degrees()[place])).ok()
        }))
    }

    /// Each key plays the next note of the tuning, with middle C as the root.
    pub fn every_step() -> Self {
        Self(std::array::from_fn(|key| Some(key as i16 - 60)))
    }
}

/// What the engine should do about a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveNote {
    On {
        track: u8,
        key: u8,
        degree: i16,
        velocity: u8,
    },
    Off {
        track: u8,
        key: u8,
    },
}

/// Which keys are down, and which roll each sounding one plays on. A note
/// ends on the roll it began on, whatever is selected by then.
pub struct LiveKeys {
    track: Option<u8>,
    map: KeyMap,
    down: [bool; KEYS],
    sounding: [Option<u8>; KEYS],
    sustain: bool,
}

impl Default for LiveKeys {
    fn default() -> Self {
        Self {
            track: None,
            map: KeyMap::silent(),
            down: [false; KEYS],
            sounding: [None; KEYS],
            sustain: false,
        }
    }
}

impl LiveKeys {
    /// Which roll new notes play on, and which note each key plays.
    pub fn set_target(&mut self, track: Option<u8>, map: KeyMap) {
        self.track = track;
        self.map = map;
    }

    /// Forgets what is sounding, once the engine has silenced it. Keys still
    /// held stay silent until they're pressed again.
    pub fn clear_sounding(&mut self) {
        self.sounding = [None; KEYS];
    }

    /// Ends every note sounding on one roll, sustained or not.
    pub fn end_track(&mut self, track: u8, notes: &mut impl FnMut(LiveNote)) {
        for key in 0..KEYS {
            if self.sounding[key] == Some(track) {
                self.end(key, notes);
            }
        }
    }

    fn end(&mut self, key: usize, notes: &mut impl FnMut(LiveNote)) {
        if let Some(track) = self.sounding[key].take() {
            notes(LiveNote::Off {
                track,
                key: key as u8,
            });
        }
    }

    pub fn handle(&mut self, event: KeyEvent, notes: &mut impl FnMut(LiveNote)) {
        match event {
            KeyEvent::Down { key, velocity } => {
                let index = usize::from(key);
                if index >= KEYS {
                    return;
                }
                self.down[index] = true;
                // Pressed again while sustained: start over.
                self.end(index, notes);
                if let (Some(track), Some(degree)) = (self.track, self.map.0[index]) {
                    self.sounding[index] = Some(track);
                    notes(LiveNote::On {
                        track,
                        key,
                        degree,
                        velocity,
                    });
                }
            }
            KeyEvent::Up { key } => {
                let index = usize::from(key);
                if index >= KEYS {
                    return;
                }
                self.down[index] = false;
                if !self.sustain {
                    self.end(index, notes);
                }
            }
            KeyEvent::Sustain(on) => {
                self.sustain = on;
                if !on {
                    for key in 0..KEYS {
                        if !self.down[key] {
                            self.end(key, notes);
                        }
                    }
                }
            }
            KeyEvent::AllOff => {
                self.sustain = false;
                self.down = [false; KEYS];
                for key in 0..KEYS {
                    self.end(key, notes);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(track: u8) -> LiveKeys {
        let mut keys = LiveKeys::default();
        keys.set_target(Some(track), KeyMap::every_step());
        keys
    }

    fn run(keys: &mut LiveKeys, events: &[KeyEvent]) -> Vec<LiveNote> {
        let mut notes = Vec::new();
        for event in events {
            keys.handle(*event, &mut |note| notes.push(note));
        }
        notes
    }

    const DOWN: KeyEvent = KeyEvent::Down {
        key: 62,
        velocity: 90,
    };
    const UP: KeyEvent = KeyEvent::Up { key: 62 };
    const OFF: LiveNote = LiveNote::Off { track: 0, key: 62 };

    #[test]
    fn a_key_plays_its_degree_and_stops() {
        let on = LiveNote::On {
            track: 0,
            key: 62,
            degree: 2,
            velocity: 90,
        };
        assert_eq!(run(&mut keys(0), &[DOWN, UP]), [on, OFF]);
    }

    #[test]
    fn a_held_note_ends_on_the_roll_it_began_on() {
        let mut keys = keys(0);
        run(&mut keys, &[DOWN]);
        keys.set_target(Some(1), KeyMap::silent());
        assert_eq!(run(&mut keys, &[UP]), [OFF]);
    }

    #[test]
    fn sustain_holds_released_keys_but_not_ones_still_down() {
        let mut keys = keys(0);
        run(&mut keys, &[KeyEvent::Sustain(true), DOWN]);
        assert_eq!(run(&mut keys, &[UP]), []);
        let other = KeyEvent::Down {
            key: 70,
            velocity: 1,
        };
        run(&mut keys, &[other]);
        assert_eq!(run(&mut keys, &[KeyEvent::Sustain(false)]), [OFF]);
    }

    #[test]
    fn all_off_ends_everything_and_lets_go_of_sustain() {
        let mut keys = keys(0);
        run(&mut keys, &[KeyEvent::Sustain(true), DOWN, UP]);
        assert_eq!(run(&mut keys, &[KeyEvent::AllOff]), [OFF]);
        run(&mut keys, &[DOWN]);
        assert_eq!(run(&mut keys, &[UP]), [OFF]);
    }

    #[test]
    fn silent_keys_and_no_roll_play_nothing() {
        let mut keys = LiveKeys::default();
        assert_eq!(run(&mut keys, &[DOWN, UP]), []);
        keys.set_target(Some(0), KeyMap::silent());
        assert_eq!(run(&mut keys, &[DOWN, UP]), []);
    }

    fn edo(divisions: u32) -> TuningSystem {
        TuningSystem::EqualTemperament {
            divisions,
            reference_hz: mononym_core::tuning::Cents::C4.hz(),
        }
    }

    #[test]
    fn like_a_piano_octaves_line_up_in_every_edo() {
        for divisions in [12, 19, 24, 31] {
            let map = KeyMap::nearest(&edo(divisions)).0;
            for key in 0..KEYS - 12 {
                let (low, high) = (map[key].unwrap(), map[key + 12].unwrap());
                assert_eq!(high - low, divisions as i16, "{divisions}-EDO key {key}");
            }
            assert_eq!(map[60], Some(0));
        }
    }

    #[test]
    fn a_scale_fills_the_white_keys_and_black_keys_are_silent() {
        let scale = Scale::nearest_major(&edo(19)).unwrap();
        let map = KeyMap::scale(&scale, 19).0;
        let octave = |from: usize| map[from..from + 12].to_vec();
        let expected = [0, -1, 3, -1, 6, 8, -1, 11, -1, 14, -1, 17];
        let played = |shift: i16| {
            expected
                .map(|degree| (degree >= 0).then_some(degree + shift))
                .to_vec()
        };
        assert_eq!(octave(60), played(0));
        assert_eq!(octave(72), played(19));
        assert_eq!(octave(48), played(-19));
    }

    #[test]
    fn like_a_piano_plays_the_nearest_notes() {
        assert_eq!(KeyMap::nearest(&edo(12)), KeyMap::every_step());
        // C to B in 19-EDO.
        let map = KeyMap::nearest(&edo(19)).0;
        let octave: Vec<i16> = map[60..72].iter().flatten().copied().collect();
        assert_eq!(octave, [0, 2, 3, 5, 6, 8, 9, 11, 13, 14, 16, 17]);
    }
}
