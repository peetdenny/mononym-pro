//! The metronome: a click on each beat, higher on the first beat of a bar.
//! It's made here rather than played from a sample, so it needs no loading
//! and never allocates.

use crate::clock::{BAR_TICKS, PPQ};

pub(crate) const CLICK_SECS: f32 = 0.040;
pub(crate) const BEAT_HZ: f32 = 1000.0;
pub(crate) const BAR_HZ: f32 = 1600.0;

pub struct Metronome {
    sample_rate: f32,
    on: bool,
    level: f32,
    /// The click being heard: samples so far, pitch and level. One that has
    /// started always finishes, so nothing cuts it.
    age: u32,
    length: u32,
    hz: f32,
    gain: f32,
}

impl Metronome {
    pub fn new(sample_rate: f32) -> Self {
        let length = (CLICK_SECS * sample_rate) as u32;
        Self {
            sample_rate: sample_rate.max(1.0),
            on: false,
            level: 0.0,
            age: length,
            length,
            hz: BEAT_HZ,
            gain: 0.0,
        }
    }

    /// Takes effect from the next click.
    pub fn set(&mut self, on: bool, level: f32) {
        self.on = on;
        self.level = level.clamp(0.0, 1.0);
    }

    /// Starts a click if this tick of the master clock is a beat.
    pub fn on_tick(&mut self, tick: u64) {
        if !self.on || tick % u64::from(PPQ) != 0 {
            return;
        }
        self.click(tick % u64::from(BAR_TICKS) == 0);
    }

    /// Clicks now, whether or not the metronome is on.
    pub fn click(&mut self, bar: bool) {
        self.hz = if bar { BAR_HZ } else { BEAT_HZ };
        self.gain = self.level;
        self.age = 0;
    }

    pub fn next_sample(&mut self) -> f32 {
        if self.age >= self.length {
            return 0.0;
        }
        let time = self.age as f32 / self.sample_rate;
        // Starts at zero, because a sine does, and fades to zero.
        let left = 1.0 - self.age as f32 / self.length as f32;
        self.age += 1;
        (std::f32::consts::TAU * self.hz * time).sin() * left * left * left * self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a tick starts a click, and how often it crosses zero.
    fn click(metronome: &mut Metronome, tick: u64) -> Option<usize> {
        metronome.on_tick(tick);
        let sound: Vec<f32> = (0..4800).map(|_| metronome.next_sample()).collect();
        let crossings = sound.windows(2).filter(|w| w[0] * w[1] < 0.0).count();
        sound.iter().any(|value| *value != 0.0).then_some(crossings)
    }

    #[test]
    fn clicks_on_beats_and_higher_on_the_bar() {
        let mut metronome = Metronome::new(48_000.0);
        metronome.set(true, 0.5);
        let bar = click(&mut metronome, 0).unwrap();
        for beat in 1..4 {
            let beat = click(&mut metronome, beat * 96).unwrap();
            assert!(beat < bar, "{beat} against {bar}");
        }
        assert_eq!(click(&mut metronome, 384), Some(bar));
        for tick in [1, 24, 48, 95, 97, 383] {
            assert_eq!(click(&mut metronome, tick), None, "tick {tick}");
        }
    }

    #[test]
    fn is_silent_when_off_but_finishes_its_click() {
        let mut metronome = Metronome::new(48_000.0);
        assert_eq!(click(&mut metronome, 0), None);
        metronome.set(true, 0.5);
        metronome.on_tick(0);
        metronome.next_sample();
        metronome.set(false, 0.5);
        let rest: Vec<f32> = (0..4800).map(|_| metronome.next_sample()).collect();
        assert!(rest.iter().any(|value| value.abs() > 0.1));
        // No jump anywhere big enough to be heard as a cut.
        let jump = rest
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(jump < 0.11, "{jump}");
        assert_eq!(click(&mut metronome, 96), None);
    }
}
