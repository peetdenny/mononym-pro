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
            Some(step) => self.pattern().get(step as usize).copied().unwrap_or(false),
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
    lcm_of(tracks.iter().map(|track| track.steps.max(1) as u64), cap)
}

/// Least common multiple of `lengths`, or `None` if it exceeds `cap`.
pub fn lcm_of(lengths: impl IntoIterator<Item = u64>, cap: u64) -> Option<u64> {
    lengths.into_iter().try_fold(1, |lcm, steps| {
        let steps = steps.max(1);
        let next = lcm / gcd(lcm, steps) * steps;
        (next <= cap).then_some(next)
    })
}

/// Where a track's cycle starts, seen from "now" (step 0 of the search).
///
/// The track is on its step 0 at every `first_zero + k * steps` for
/// `k >= 0`. A track that is already running has `first_zero < steps`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackPhase {
    pub first_zero: u64,
    pub steps: u64,
}

impl TrackPhase {
    /// The track's step `distance` steps from now, or `None` before it starts.
    pub fn step_at(self, distance: i64) -> Option<u64> {
        let steps = self.steps.max(1) as i64;
        let relative = distance - self.first_zero as i64;
        if self.first_zero < self.steps {
            // Running: the pattern extends backwards too.
            Some(relative.rem_euclid(steps) as u64)
        } else if relative >= 0 {
            Some((relative % steps) as u64)
        } else {
            None
        }
    }
}

/// When every track is next on its step 0 at the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alignment {
    /// In this many steps from now (0 = now).
    In(u64),
    /// The offsets mean the tracks can never all be on step 0 together.
    Never,
    /// The cycle is longer than the search cap.
    BeyondCap,
}

/// The next step at or after now on which every track is on its step 0.
/// Muted tracks count. The search is bounded by `cap` steps of cycle.
pub fn next_alignment(phases: &[TrackPhase], cap: u64) -> Alignment {
    if phases.is_empty() {
        return Alignment::In(0);
    }
    let Some(period) = lcm_of(phases.iter().map(|phase| phase.steps), cap) else {
        return Alignment::BeyondCap;
    };
    // Every track has started by the latest first step 0; from there the
    // pattern of coincidences repeats every `period` steps.
    let start = phases
        .iter()
        .map(|phase| phase.first_zero)
        .max()
        .unwrap_or(0);
    (start..start + period)
        .find(|&candidate| {
            phases
                .iter()
                .all(|phase| (candidate - phase.first_zero) % phase.steps.max(1) == 0)
        })
        .map_or(Alignment::Never, Alignment::In)
}

/// The phase of a track that starts from the master clock's step 0 (no
/// edits since), seen from `global_step`. Used while stopped and in tests.
pub fn phase_from_start(track: &EuclidTrack, global_step: u64) -> TrackPhase {
    let steps = track.steps.max(1) as u64;
    let offset = track.offset as u64;
    let first_zero = if global_step <= offset {
        offset - global_step
    } else {
        (steps - (global_step - offset) % steps) % steps
    };
    TrackPhase { first_zero, steps }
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

    fn phases(tracks: &[EuclidTrack], global_step: u64) -> Vec<TrackPhase> {
        tracks
            .iter()
            .map(|track| phase_from_start(track, global_step))
            .collect()
    }

    #[test]
    fn eight_and_seven_realign_at_fifty_six() {
        let tracks = [track(8, 3, 0), track(7, 5, 0)];
        assert_eq!(cycle_length(&tracks, 128), Some(56));
        assert_eq!(next_alignment(&phases(&tracks, 0), 128), Alignment::In(0));
        // From step 1, the next alignment is 55 steps away (step 56).
        assert_eq!(next_alignment(&phases(&tracks, 1), 128), Alignment::In(55));
        for step in 1..56 {
            assert_ne!(
                next_alignment(&phases(&tracks, step), 128),
                Alignment::In(0)
            );
        }
    }

    #[test]
    fn offsets_move_the_alignment() {
        let tracks = [track(8, 3, 1), track(7, 5, 0)];
        // t ≡ 1 (mod 8) and t ≡ 0 (mod 7): the first solution is 49.
        assert_eq!(next_alignment(&phases(&tracks, 0), 128), Alignment::In(49));
        assert_eq!(
            next_alignment(&phases(&tracks, 50), 128),
            Alignment::In(49 + 56 - 50)
        );
    }

    #[test]
    fn caps_the_search() {
        let tracks = [track(31, 5, 0), track(32, 7, 0)];
        assert_eq!(cycle_length(&tracks, 128), None);
        assert_eq!(
            next_alignment(&phases(&tracks, 0), 128),
            Alignment::BeyondCap
        );
    }

    #[test]
    fn incompatible_offsets_never_align() {
        // An odd step for the 4-step track, an even one for the 2-step track.
        let tracks = [track(4, 1, 1), track(2, 1, 0)];
        assert_eq!(next_alignment(&phases(&tracks, 0), 4096), Alignment::Never);
    }

    #[test]
    fn running_phase_extends_backwards() {
        let phase = TrackPhase {
            first_zero: 3,
            steps: 8,
        };
        assert_eq!(phase.step_at(3), Some(0));
        assert_eq!(phase.step_at(0), Some(5));
        assert_eq!(phase.step_at(-1), Some(4));
        let waiting = TrackPhase {
            first_zero: 10,
            steps: 8,
        };
        assert_eq!(waiting.step_at(9), None);
        assert_eq!(waiting.step_at(11), Some(1));
    }
}
