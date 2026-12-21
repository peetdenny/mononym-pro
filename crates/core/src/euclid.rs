//! Euclidean rhythm tracks: a k-of-n pattern that triggers a sample, with an
//! offset, rotation, pitch and mute. Pure data and math - no audio, no UI.

use serde::{Deserialize, Serialize};

use crate::rhythm::euclidean;

pub const MAX_EUCLID_STEPS: u32 = 32;
pub const MAX_EUCLID_OFFSET: u32 = 31;
pub const MAX_EUCLID_TRACKS: usize = 8;

/// One Euclidean rhythm track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EuclidTrack {
    pub name: String,
    /// n
    pub steps: u32,
    /// k
    pub pulses: u32,
    pub rotation: u32,
    /// Ticks the track waits after the master clock's tick 0.
    pub offset: u32,
    pub sample: Option<String>,
    pub velocity: f32,
    /// Playback-rate shift in semitones, independent of the tuning system.
    pub pitch: f32,
    pub muted: bool,
    pub soloed: bool,
}

impl Default for EuclidTrack {
    fn default() -> Self {
        Self {
            name: "Euclid".to_string(),
            steps: 8,
            pulses: 3,
            rotation: 0,
            offset: 0,
            sample: None,
            velocity: 0.8,
            pitch: 0.0,
            muted: false,
            soloed: false,
        }
    }
}

impl EuclidTrack {
    /// Clamps every field into range (validation is clamping, not rejection).
    pub fn clamped(mut self) -> Self {
        self.steps = self.steps.clamp(1, MAX_EUCLID_STEPS);
        self.pulses = self.pulses.min(self.steps);
        self.rotation = self.rotation.min(self.steps - 1);
        self.offset = self.offset.min(MAX_EUCLID_OFFSET);
        self.velocity = self.velocity.clamp(0.0, 1.0);
        self.pitch = self.pitch.clamp(-24.0, 24.0);
        self
    }

    /// The pattern with rotation applied.
    pub fn pattern(&self) -> Vec<bool> {
        euclidean(self.steps, self.pulses, self.rotation as i32)
    }

    /// The track's own step at a global tick, if it has started.
    pub fn step_at(&self, global_tick: u64) -> Option<u64> {
        let tick = global_tick.checked_sub(self.offset as u64)?;
        Some(tick % self.steps.max(1) as u64)
    }

    /// Whether the track is sounding a hit at a global tick.
    pub fn is_hit(&self, global_tick: u64) -> bool {
        if self.muted {
            return false;
        }
        match self.step_at(global_tick) {
            Some(step) => self
                .pattern()
                .get(step as usize)
                .copied()
                .unwrap_or(false),
            None => false,
        }
    }

    pub fn playback_rate(&self) -> f64 {
        2f64.powf(self.pitch as f64 / 12.0)
    }
}

/// Least common multiple of the tracks' pattern lengths, or `None` if it
/// exceeds `cap`.
pub fn cycle_length(tracks: &[EuclidTrack], cap: u64) -> Option<u64> {
    tracks.iter().map(|track| track.steps.max(1) as u64).try_fold(1, |lcm, steps| {
        let next = lcm / gcd(lcm, steps) * steps;
        (next <= cap).then_some(next)
    })
}

/// The next tick at or after `from` on which every track is on its step 0
/// (accounting for offsets), or `None` if no alignment is found within `cap`.
pub fn next_alignment(tracks: &[EuclidTrack], from: u64, cap: u64) -> Option<u64> {
    if tracks.is_empty() {
        return Some(from);
    }
    let period = cycle_length(tracks, cap)?;
    // Alignments repeat every `period` ticks, so one full period of scanning
    // from `from` finds the next one if it exists.
    let stop = from.saturating_add(period);
    let mut candidate = from;
    while candidate <= stop {
        let aligned = tracks.iter().all(|track| {
            candidate >= track.offset as u64
                && (candidate - track.offset as u64) % track.steps.max(1) as u64 == 0
        });
        if aligned {
            return Some(candidate);
        }
        candidate += 1;
    }
    None
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(steps: u32, pulses: u32, offset: u32) -> EuclidTrack {
        EuclidTrack {
            steps,
            pulses,
            offset,
            ..EuclidTrack::default()
        }
    }

    #[test]
    fn fields_are_clamped() {
        let track = EuclidTrack {
            steps: 99,
            pulses: 200,
            rotation: 200,
            offset: 99,
            velocity: 3.0,
            pitch: -40.0,
            ..EuclidTrack::default()
        }
        .clamped();
        assert_eq!(track.steps, MAX_EUCLID_STEPS);
        assert_eq!(track.pulses, MAX_EUCLID_STEPS);
        assert_eq!(track.rotation, MAX_EUCLID_STEPS - 1);
        assert_eq!(track.offset, MAX_EUCLID_OFFSET);
        assert_eq!(track.velocity, 1.0);
        assert_eq!(track.pitch, -24.0);
    }

    #[test]
    fn offset_delays_the_pattern() {
        let track = track(7, 5, 1);
        assert_eq!(track.step_at(0), None);
        assert_eq!(track.step_at(1), Some(0));
        assert_eq!(track.step_at(8), Some(0));
        assert_eq!(track.step_at(9), Some(1));
    }

    #[test]
    fn muted_tracks_never_hit() {
        let track = EuclidTrack {
            muted: true,
            ..track(8, 8, 0)
        };
        for tick in 0..16 {
            assert!(!track.is_hit(tick));
        }
    }

    #[test]
    fn eight_and_seven_realign_at_fifty_six() {
        let tracks = [track(8, 3, 0), track(7, 5, 0)];
        assert_eq!(cycle_length(&tracks, 128), Some(56));
        assert_eq!(next_alignment(&tracks, 0, 128), Some(0));
        assert_eq!(next_alignment(&tracks, 1, 128), Some(56));
    }

    #[test]
    fn offsets_move_the_alignment() {
        let tracks = [track(8, 3, 1), track(7, 5, 0)];
        // t ≡ 1 (mod 8) and t ≡ 0 (mod 7): the first solution is 49.
        assert_eq!(next_alignment(&tracks, 0, 128), Some(49));
        assert_eq!(next_alignment(&tracks, 50, 128), Some(49 + 56));
    }

    #[test]
    fn caps_the_search() {
        let tracks = [track(31, 5, 0), track(32, 7, 0)];
        assert_eq!(cycle_length(&tracks, 128), None);
        assert_eq!(next_alignment(&tracks, 0, 128), None);
    }
}
