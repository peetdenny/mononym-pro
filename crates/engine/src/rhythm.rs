//! Rhythm tracks: Euclidean patterns triggering samples on the master clock.
//! Timing-affecting edits wait in `pending` until the track's next step 0.

use mononym_core::euclid::EuclidTrack;

use crate::command::{MAX_RHYTHM, RhythmUpdate};
use crate::clock::DEFAULT_RHYTHM_TICKS_PER_STEP;

struct RhythmTrack {
    state: EuclidTrack,
    pending: Option<EuclidTrack>,
    /// Set after a pending edit moved the track's phase: stay silent until
    /// the new pattern reaches step 0.
    waiting: bool,
    pattern: Vec<bool>,
}

impl RhythmTrack {
    fn new(state: EuclidTrack) -> Self {
        let pattern = state.pattern();
        Self {
            state,
            pending: None,
            waiting: false,
            pattern,
        }
    }

    fn step_at(&self, global_step: u64) -> Option<u64> {
        self.state.step_at(global_step)
    }
}

pub struct Rhythm {
    tracks: [Option<RhythmTrack>; MAX_RHYTHM],
    ticks_per_step: u16,
    pending_ticks_per_step: Option<u16>,
}

impl Default for Rhythm {
    fn default() -> Self {
        Self::new()
    }
}

impl Rhythm {
    pub fn new() -> Self {
        Self {
            tracks: std::array::from_fn(|_| None),
            ticks_per_step: DEFAULT_RHYTHM_TICKS_PER_STEP,
            pending_ticks_per_step: None,
        }
    }

    pub fn ticks_per_step(&self) -> u16 {
        self.ticks_per_step
    }

    /// Applies a UI edit. Timing parameters become pending until the track's
    /// next step 0; sample, velocity, pitch and mute apply at once.
    pub fn apply(&mut self, update: RhythmUpdate) {
        for (index, slot) in self.tracks.iter_mut().enumerate() {
            match update.tracks[index].clone() {
                Some(track) => {
                    let track = track.clamped();
                    match slot {
                        Some(existing) => {
                            let timing_changed = existing.state.steps != track.steps
                                || existing.state.pulses != track.pulses
                                || existing.state.rotation != track.rotation
                                || existing.state.offset != track.offset;
                            if timing_changed {
                                existing.pending = Some(track);
                            } else {
                                existing.state = track;
                                existing.pattern = existing.state.pattern();
                            }
                        }
                        None => *slot = Some(RhythmTrack::new(track)),
                    }
                }
                None => *slot = None,
            }
        }
        if update.ticks_per_step != self.ticks_per_step {
            self.pending_ticks_per_step = Some(update.ticks_per_step.clamp(1, 96));
        }
    }

    /// Per-track gate (mute/solo) and level targets for the mixer.
    pub fn gains(&self) -> ([f32; MAX_RHYTHM], [f32; MAX_RHYTHM]) {
        let any_solo = self
            .tracks
            .iter()
            .flatten()
            .any(|track| track.state.soloed);
        let mut gates = [0.0; MAX_RHYTHM];
        let mut levels = [0.0; MAX_RHYTHM];
        for (index, slot) in self.tracks.iter().enumerate() {
            if let Some(track) = slot {
                let audible = !track.state.muted && (!any_solo || track.state.soloed);
                gates[index] = if audible { 1.0 } else { 0.0 };
                levels[index] = track.state.velocity.clamp(0.0, 1.0);
            }
        }
        (gates, levels)
    }

    /// Restarts every track from its offset, applying pending edits.
    pub fn reset(&mut self) {
        for track in self.tracks.iter_mut().flatten() {
            if let Some(pending) = track.pending.take() {
                track.state = pending;
                track.pattern = track.state.pattern();
            }
            track.waiting = false;
        }
        if let Some(ticks) = self.pending_ticks_per_step.take() {
            self.ticks_per_step = ticks;
        }
    }

    /// Advances the master clock by one tick, calling `play` for every hit.
    pub fn on_tick(&mut self, tick: u64, play: &mut impl FnMut(usize, &EuclidTrack)) {
        // A step-length change takes effect on the next boundary of the new length.
        if let Some(pending) = self.pending_ticks_per_step
            && tick % pending as u64 == 0
        {
            self.ticks_per_step = pending;
            self.pending_ticks_per_step = None;
        }
        if tick % self.ticks_per_step as u64 != 0 {
            return;
        }
        let global_step = tick / self.ticks_per_step as u64;
        let any_solo = self
            .tracks
            .iter()
            .flatten()
            .any(|track| track.state.soloed);

        for (index, track) in self.tracks.iter_mut().enumerate().filter_map(|(i, t)| t.as_mut().map(|t| (i, t))) {
            let mut step = track.step_at(global_step);

            if track.pending.is_some() && step == Some(0) {
                let pending = track.pending.take().unwrap();
                track.state = pending;
                track.pattern = track.state.pattern();
                step = track.step_at(global_step);
                track.waiting = step != Some(0);
            }
            if track.waiting {
                if step == Some(0) {
                    track.waiting = false;
                } else {
                    continue;
                }
            }

            let hit = step
                .and_then(|step| track.pattern.get(step as usize).copied())
                .unwrap_or(false);
            let audible = !track.state.muted && (!any_solo || track.state.soloed);
            if hit && audible {
                play(index, &track.state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn update(tracks: Vec<EuclidTrack>, ticks_per_step: u16) -> RhythmUpdate {
        let mut slots = [const { None }; MAX_RHYTHM];
        for (slot, track) in slots.iter_mut().zip(tracks) {
            *slot = Some(track);
        }
        RhythmUpdate {
            tracks: slots,
            ticks_per_step,
        }
    }

    fn track(steps: u32, pulses: u32) -> EuclidTrack {
        EuclidTrack {
            steps,
            pulses,
            ..EuclidTrack::default()
        }
    }

    /// Advances to `tick` and returns the (name, step) of every hit.
    fn run(rhythm: &mut Rhythm, from: u64, to: u64) -> Vec<(String, u64)> {
        let hits = RefCell::new(Vec::new());
        for tick in from..to {
            rhythm.on_tick(tick, &mut |_, track| {
                hits.borrow_mut().push((track.name.clone(), 0));
            });
        }
        hits.into_inner()
    }

    #[test]
    fn plays_each_hit_once_per_step() {
        let mut rhythm = Rhythm::new();
        rhythm.apply(update(vec![track(4, 2)], 24));
        // E(2,4) = x.x.
        let hits = run(&mut rhythm, 0, 4 * 24);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn pending_edit_waits_for_step_zero() {
        let mut rhythm = Rhythm::new();
        rhythm.apply(update(vec![track(4, 1)], 24));
        run(&mut rhythm, 0, 24); // step 0 done
        // Change to 2 pulses: must not apply until the next step 0.
        rhythm.apply(update(vec![track(4, 2)], 24));
        let hits = run(&mut rhythm, 24, 4 * 24); // steps 1..3 of the old cycle
        assert_eq!(hits.len(), 0, "old 1-of-4 pattern has no hits after step 0");
        // Step 0 of the next cycle applies the edit and plays.
        let hits = run(&mut rhythm, 4 * 24, 4 * 24 + 1);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn mute_applies_immediately() {
        let mut rhythm = Rhythm::new();
        rhythm.apply(update(vec![track(4, 4)], 24));
        let hits = run(&mut rhythm, 0, 1);
        assert_eq!(hits.len(), 1);
        let mut muted = track(4, 4);
        muted.muted = true;
        rhythm.apply(update(vec![muted], 24));
        let hits = run(&mut rhythm, 1, 4);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn solo_silences_other_tracks() {
        let mut rhythm = Rhythm::new();
        let mut soloed = track(4, 4);
        soloed.soloed = true;
        rhythm.apply(update(vec![track(4, 4), soloed], 24));
        let mut played = Vec::new();
        for step in 0..4 {
            rhythm.on_tick(step * 24, &mut |_, t| played.push(t.soloed));
        }
        assert_eq!(played, vec![true, true, true, true]);
    }

    #[test]
    fn reset_applies_pending_edits() {
        let mut rhythm = Rhythm::new();
        rhythm.apply(update(vec![track(8, 1)], 24));
        run(&mut rhythm, 0, 24);
        rhythm.apply(update(vec![track(8, 8)], 24));
        rhythm.reset();
        let hits = run(&mut rhythm, 24, 24 + 8 * 24);
        assert_eq!(hits.len(), 8);
    }
}
