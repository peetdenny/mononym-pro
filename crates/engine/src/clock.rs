//! The master clock: PPQ ticks at project tempo, counted in the audio
//! callback. Everything (piano rolls and Rhythm tracks) derives from it.

/// Ticks per quarter note.
pub const PPQ: u32 = 96;
/// Piano rolls stay on 16th notes.
pub const ROLL_TICKS_PER_STEP: u64 = (PPQ / 4) as u64;
/// Rhythm step lengths in ticks.
pub const RHYTHM_STEP_LENGTHS: [(&str, u16); 4] = [
    ("8th", 48),
    ("16th", 24),
    ("32nd", 12),
    ("16th triplet", 16),
];
pub const DEFAULT_RHYTHM_TICKS_PER_STEP: u16 = 24;
/// One 4/4 bar. Clip launches and step-length changes land on bars, and
/// every Rhythm step length divides it, so a bar is always a step boundary.
pub const BAR_TICKS: u32 = 4 * PPQ;

pub struct Clock {
    sample_rate: f64,
    bpm: f64,
    ticks_per_sample: f64,
    phase: f64,
    /// Index of the next tick to be emitted.
    tick: u64,
    playing: bool,
}

impl Clock {
    pub fn new(sample_rate: f64) -> Self {
        let mut clock = Self {
            sample_rate: sample_rate.max(1.0),
            bpm: 120.0,
            ticks_per_sample: 0.0,
            phase: 0.0,
            tick: 0,
            playing: false,
        };
        clock.update_rate();
        clock
    }

    fn update_rate(&mut self) {
        self.ticks_per_sample = PPQ as f64 * self.bpm / (60.0 * self.sample_rate);
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.bpm = bpm.clamp(20.0, 400.0);
        self.update_rate();
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
        if playing {
            self.reset();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Restarts the tick count at zero without stopping playback.
    pub fn reset(&mut self) {
        self.tick = 0;
        self.phase = 0.0;
    }

    /// Makes the tick just returned by [`Clock::next_tick`] count as tick 0,
    /// so a reset lands exactly on a step boundary without losing time.
    pub fn restart_from_current_tick(&mut self) {
        self.tick = 1;
    }

    pub fn ticks_per_second(&self) -> f64 {
        self.ticks_per_sample * self.sample_rate
    }

    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// Advances one audio sample. Returns the tick index if a tick elapsed.
    pub fn next_tick(&mut self) -> Option<u64> {
        if !self.playing {
            return None;
        }
        self.phase += self.ticks_per_sample;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
            let tick = self.tick;
            self.tick += 1;
            Some(tick)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_quarter_note_is_ppq_ticks() {
        let mut clock = Clock::new(48_000.0);
        clock.set_tempo(120.0);
        clock.set_playing(true);
        // Half a second is a quarter note at 120 BPM.
        let mut ticks = 0;
        for _ in 0..24_000 {
            if clock.next_tick().is_some() {
                ticks += 1;
            }
        }
        assert_eq!(ticks, PPQ);
    }

    #[test]
    fn tick_indices_start_at_zero() {
        let mut clock = Clock::new(48_000.0);
        clock.set_playing(true);
        let first = (0..1000).find_map(|_| clock.next_tick());
        assert_eq!(first, Some(0));
    }

    #[test]
    fn restart_from_current_tick_keeps_time() {
        let mut clock = Clock::new(48_000.0);
        clock.set_playing(true);
        let mut samples_between = 0;
        let mut seen = 0;
        let mut since_last = 0;
        for _ in 0..10_000 {
            since_last += 1;
            if let Some(tick) = clock.next_tick() {
                seen += 1;
                if seen == 5 {
                    clock.restart_from_current_tick();
                } else if seen == 6 {
                    assert_eq!(tick, 1, "the tick after a restart is 1");
                    samples_between = since_last;
                    break;
                }
                since_last = 0;
            }
        }
        assert_eq!(samples_between, 250, "no time is lost at 120 BPM / 48 kHz");
    }

    #[test]
    fn no_drift_over_five_minutes() {
        // 140 BPM at 44.1 kHz for 5 minutes: exactly 96 * 140 * 5 ticks.
        let mut clock = Clock::new(44_100.0);
        clock.set_tempo(140.0);
        clock.set_playing(true);
        let mut ticks = 0u64;
        for _ in 0..(44_100 * 300) {
            if clock.next_tick().is_some() {
                ticks += 1;
            }
        }
        assert!((ticks as i64 - 96 * 140 * 5).abs() <= 1, "{ticks} ticks");
    }

    #[test]
    fn reset_restarts_the_count() {
        let mut clock = Clock::new(48_000.0);
        clock.set_playing(true);
        for _ in 0..10_000 {
            clock.next_tick();
        }
        clock.reset();
        let first = (0..1000).find_map(|_| clock.next_tick());
        assert_eq!(first, Some(0));
    }
}
