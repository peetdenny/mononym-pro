//! Rhythm tracks: Euclidean patterns triggering samples on the master clock.
//!
//! Each track keeps its own position in its cycle and moves forward one step
//! on every Rhythm step boundary (polymeter). Edits land like this:
//!
//! - **Steps** lands on the next step. The track carries on from where it
//!   was (step 4 of 8 goes on to step 5 of the new length); if the new cycle
//!   is shorter than that, the track starts a new cycle at step 0.
//! - **Hits, rotation and offset** wait for the track's next step 0. A
//!   changed offset then delays (or brings forward) that step 0 by the
//!   difference, as if the track had started with the new offset.
//! - **Sample, level, pitch, mute and solo** apply at once.
//! - While stopped, every edit applies at once.
//!
//! Everything here is heap-free: patterns come from a table built when the
//! engine starts, and the state the UI draws is published through atomics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

use mononym_core::rhythm::euclidean;

use crate::clock::DEFAULT_RHYTHM_TICKS_PER_STEP;
use crate::command::{MAX_RHYTHM, RhythmTrackParams, RhythmUpdate};

const MAX_STEPS: usize = 32;

/// Every Euclidean pattern up to 32 steps, unrotated, as bit masks
/// (bit i = step i is a hit).
struct PatternTable {
    masks: Box<[[u32; MAX_STEPS + 1]; MAX_STEPS + 1]>,
}

impl PatternTable {
    fn new() -> Self {
        let mut masks = Box::new([[0u32; MAX_STEPS + 1]; MAX_STEPS + 1]);
        for steps in 1..=MAX_STEPS {
            for pulses in 0..=steps {
                let pattern = euclidean(steps as u32, pulses as u32, 0);
                masks[steps][pulses] = pattern
                    .iter()
                    .enumerate()
                    .filter(|(_, hit)| **hit)
                    .fold(0, |mask, (step, _)| mask | 1 << step);
            }
        }
        Self { masks }
    }

    /// The pattern with rotation applied: `pattern[i] = base[(i + r) mod n]`.
    fn mask(&self, steps: u8, pulses: u8, rotation: u8) -> u32 {
        let steps = (steps as usize).clamp(1, MAX_STEPS);
        let pulses = (pulses as usize).min(steps);
        let rotation = rotation as usize % steps;
        let base = self.masks[steps][pulses] as u64;
        let full = (1u64 << steps) - 1;
        (((base >> rotation) | (base << (steps - rotation))) & full) as u32
    }
}

/// Where a track is in its cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Not started: on the step boundary when this reaches 0, the track
    /// plays its step 0.
    Waiting(u32),
    /// Playing; this is the step sounding now.
    At(u32),
}

#[derive(Clone, Copy)]
struct Track {
    /// What is playing now.
    current: RhythmTrackParams,
    /// The latest edit from the UI; differs from `current` while an edit is
    /// waiting to land.
    target: RhythmTrackParams,
    mask: u32,
    phase: Phase,
}

impl Track {
    fn is_hit(&self) -> bool {
        match self.phase {
            Phase::At(step) => self.mask & (1 << step) != 0,
            Phase::Waiting(_) => false,
        }
    }

    fn pending(&self) -> bool {
        self.current.steps != self.target.steps || self.current.cycle_fields_differ(&self.target)
    }
}

/// The Rhythm state the UI draws, written by the audio thread. Each slot is
/// one atomic word, so a track is never seen half-updated.
pub struct RhythmShared {
    slots: [AtomicU64; MAX_RHYTHM],
    global_step: AtomicU64,
    ticks_per_step: AtomicU16,
    playing: AtomicBool,
}

/// One slot of [`RhythmShared`], decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotView {
    pub steps: u8,
    pub pulses: u8,
    pub rotation: u8,
    pub offset: u8,
    pub phase: Phase,
    /// An edit is waiting to land.
    pub pending: bool,
}

impl SlotView {
    fn encode(track: &Track) -> u64 {
        let (waiting, value) = match track.phase {
            Phase::Waiting(remaining) => (1u64, remaining.min(0xFFFF) as u64),
            Phase::At(step) => (0u64, step as u64),
        };
        1 | (track.current.steps as u64) << 1
            | (track.current.pulses as u64) << 8
            | (track.current.rotation as u64) << 15
            | (track.current.offset as u64) << 22
            | waiting << 29
            | (track.pending() as u64) << 30
            | value << 32
    }

    fn decode(word: u64) -> Option<Self> {
        if word & 1 == 0 {
            return None;
        }
        let field = |shift: u32| ((word >> shift) & 0x7F) as u8;
        let value = ((word >> 32) & 0xFFFF) as u32;
        Some(Self {
            steps: field(1),
            pulses: field(8),
            rotation: field(15),
            offset: field(22),
            phase: if word >> 29 & 1 == 1 {
                Phase::Waiting(value)
            } else {
                Phase::At(value)
            },
            pending: word >> 30 & 1 == 1,
        })
    }
}

impl Default for RhythmShared {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| AtomicU64::new(0)),
            global_step: AtomicU64::new(0),
            ticks_per_step: AtomicU16::new(DEFAULT_RHYTHM_TICKS_PER_STEP),
            playing: AtomicBool::new(false),
        }
    }
}

impl RhythmShared {
    /// The playing state of the track in `slot`, if there is one.
    pub fn slot(&self, slot: usize) -> Option<SlotView> {
        SlotView::decode(self.slots.get(slot)?.load(Ordering::Relaxed))
    }

    /// Rhythm steps since playback started (or the last Reset). 0 when
    /// stopped.
    pub fn global_step(&self) -> u64 {
        self.global_step.load(Ordering::Relaxed)
    }

    pub fn ticks_per_step(&self) -> u16 {
        self.ticks_per_step.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
}

pub struct Rhythm {
    tracks: [Option<Track>; MAX_RHYTHM],
    table: PatternTable,
    ticks_per_step: u16,
    pending_ticks_per_step: Option<u16>,
    /// Master ticks until the next step boundary (0 = this tick is one).
    ticks_to_boundary: u16,
    /// Steps since start; `None` before the first boundary.
    global_step: Option<u64>,
    playing: bool,
    reset_requested: bool,
    shared: Arc<RhythmShared>,
}

impl Default for Rhythm {
    fn default() -> Self {
        Self::new(Arc::new(RhythmShared::default()))
    }
}

impl Rhythm {
    /// Builds the pattern table, so call it outside the audio callback.
    pub fn new(shared: Arc<RhythmShared>) -> Self {
        Self {
            tracks: [None; MAX_RHYTHM],
            table: PatternTable::new(),
            ticks_per_step: DEFAULT_RHYTHM_TICKS_PER_STEP,
            pending_ticks_per_step: None,
            ticks_to_boundary: 0,
            global_step: None,
            playing: false,
            reset_requested: false,
            shared,
        }
    }

    pub fn shared(&self) -> Arc<RhythmShared> {
        Arc::clone(&self.shared)
    }

    pub fn ticks_per_step(&self) -> u16 {
        self.ticks_per_step
    }

    /// Applies a UI edit (see the module docs for when each field lands).
    pub fn apply(&mut self, update: RhythmUpdate) {
        let next_step = self.global_step.map_or(0, |step| step + 1);
        for (slot, params) in self.tracks.iter_mut().zip(update.tracks) {
            let Some(params) = params.map(RhythmTrackParams::clamped) else {
                *slot = None;
                continue;
            };
            match slot {
                Some(track) => {
                    // Instant fields land now, on what plays and on what's queued.
                    for side in [&mut track.current, &mut track.target] {
                        side.sample = params.sample;
                        side.level = params.level;
                        side.rate = params.rate;
                        side.muted = params.muted;
                        side.soloed = params.soloed;
                    }
                    track.target = params;
                    let not_started = matches!(track.phase, Phase::Waiting(_));
                    if !self.playing || not_started {
                        let offset_change = params.offset as i64 - track.current.offset as i64;
                        track.current = params;
                        track.mask = self
                            .table
                            .mask(params.steps, params.pulses, params.rotation);
                        if let Phase::Waiting(remaining) = track.phase {
                            track.phase =
                                Phase::Waiting((remaining as i64 + offset_change).max(0) as u32);
                        }
                    }
                }
                None => {
                    // A new track joins in step with the master clock, as if it
                    // had been there from the start.
                    let mask = self
                        .table
                        .mask(params.steps, params.pulses, params.rotation);
                    let offset = params.offset as u64;
                    let phase = if !self.playing {
                        Phase::Waiting(params.offset as u32)
                    } else if next_step < offset {
                        Phase::Waiting((offset - next_step) as u32)
                    } else {
                        // Advancing from here reaches the right step next boundary.
                        let steps = params.steps as u64;
                        Phase::At(((next_step - offset + steps - 1) % steps) as u32)
                    };
                    *slot = Some(Track {
                        current: params,
                        target: params,
                        mask,
                        phase,
                    });
                }
            }
        }
        let ticks = update.ticks_per_step.clamp(1, 96);
        if ticks != self.ticks_per_step {
            if self.playing {
                self.pending_ticks_per_step = Some(ticks);
            } else {
                self.ticks_per_step = ticks;
                self.pending_ticks_per_step = None;
            }
        }
        self.publish();
    }

    /// Per-slot gate (mute/solo) and level targets for the mixer.
    pub fn gains(&self) -> ([f32; MAX_RHYTHM], [f32; MAX_RHYTHM]) {
        let any_solo = self
            .tracks
            .iter()
            .flatten()
            .any(|track| track.current.soloed);
        let mut gates = [0.0; MAX_RHYTHM];
        let mut levels = [0.0; MAX_RHYTHM];
        for (index, slot) in self.tracks.iter().enumerate() {
            if let Some(track) = slot {
                let audible = !track.current.muted && (!any_solo || track.current.soloed);
                gates[index] = if audible { 1.0 } else { 0.0 };
                levels[index] = track.current.level;
            }
        }
        (gates, levels)
    }

    /// Starts or stops. Either way every track goes back to the start of its
    /// pattern with all edits applied.
    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
        self.restart();
        self.shared.playing.store(playing, Ordering::Relaxed);
        self.publish();
    }

    /// Asks for a Reset. While playing it happens on the next step boundary
    /// (see [`Rhythm::take_reset_at_boundary`]); while stopped, at once.
    pub fn request_reset(&mut self) {
        if self.playing {
            self.reset_requested = true;
        } else {
            self.restart();
            self.publish();
        }
    }

    /// True (once) when a requested Reset should happen on this tick: the
    /// caller then restarts the clock and the rolls, and calls
    /// [`Rhythm::restart`] before [`Rhythm::on_tick`].
    pub fn take_reset_at_boundary(&mut self) -> bool {
        if self.reset_requested && self.ticks_to_boundary == 0 {
            self.reset_requested = false;
            true
        } else {
            false
        }
    }

    /// Every track back to the start of its pattern, all edits applied.
    pub fn restart(&mut self) {
        for track in self.tracks.iter_mut().flatten() {
            track.current = track.target;
            track.mask = self.table.mask(
                track.current.steps,
                track.current.pulses,
                track.current.rotation,
            );
            track.phase = Phase::Waiting(track.current.offset as u32);
        }
        if let Some(ticks) = self.pending_ticks_per_step.take() {
            self.ticks_per_step = ticks;
        }
        self.ticks_to_boundary = 0;
        self.global_step = None;
        self.reset_requested = false;
    }

    /// Advances the master clock by one tick, calling `play(slot, params)`
    /// for every hit on a step boundary.
    pub fn on_tick(&mut self, play: &mut impl FnMut(usize, &RhythmTrackParams)) {
        if !self.playing {
            return;
        }
        if self.ticks_to_boundary > 0 {
            self.ticks_to_boundary -= 1;
            return;
        }
        // A step-length change lands here, so every track keeps its place.
        if let Some(ticks) = self.pending_ticks_per_step.take() {
            self.ticks_per_step = ticks;
        }
        self.ticks_to_boundary = self.ticks_per_step - 1;
        self.global_step = Some(self.global_step.map_or(0, |step| step + 1));

        let any_solo = self
            .tracks
            .iter()
            .flatten()
            .any(|track| track.current.soloed);
        for (slot, entry) in self.tracks.iter_mut().enumerate() {
            let Some(track) = entry else { continue };
            Self::advance(&self.table, track);
            let audible = !track.current.muted && (!any_solo || track.current.soloed);
            if audible && track.is_hit() {
                play(slot, &track.current);
            }
        }
        self.publish();
    }

    fn advance(table: &PatternTable, track: &mut Track) {
        match track.phase {
            Phase::Waiting(0) => {
                // Starting fresh: everything queued applies.
                track.current = track.target;
                track.mask = table.mask(
                    track.current.steps,
                    track.current.pulses,
                    track.current.rotation,
                );
                track.phase = Phase::At(0);
            }
            Phase::Waiting(remaining) => track.phase = Phase::Waiting(remaining - 1),
            Phase::At(step) => {
                let mut next = step + 1;
                if track.target.steps != track.current.steps {
                    track.current.steps = track.target.steps;
                    track.current.pulses = track.current.pulses.min(track.current.steps);
                    track.current.rotation = track.current.rotation.min(track.current.steps - 1);
                    track.mask = table.mask(
                        track.current.steps,
                        track.current.pulses,
                        track.current.rotation,
                    );
                }
                if next >= track.current.steps as u32 {
                    next = 0;
                }
                if next == 0 && track.current.cycle_fields_differ(&track.target) {
                    let steps = track.current.steps as i64;
                    let delay = (track.target.offset as i64 - track.current.offset as i64)
                        .rem_euclid(steps);
                    track.current = track.target;
                    track.mask = table.mask(
                        track.current.steps,
                        track.current.pulses,
                        track.current.rotation,
                    );
                    if delay > 0 {
                        // Silent now; step 0 lands `delay` steps later.
                        track.phase = Phase::Waiting(delay as u32 - 1);
                        return;
                    }
                }
                track.phase = Phase::At(next);
            }
        }
    }

    fn publish(&self) {
        for (slot, track) in self.shared.slots.iter().zip(&self.tracks) {
            slot.store(
                track.as_ref().map_or(0, SlotView::encode),
                Ordering::Relaxed,
            );
        }
        self.shared
            .global_step
            .store(self.global_step.unwrap_or(0), Ordering::Relaxed);
        self.shared
            .ticks_per_step
            .store(self.ticks_per_step, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(steps: u8, pulses: u8) -> RhythmTrackParams {
        RhythmTrackParams {
            steps,
            pulses,
            sample: Some(0),
            ..RhythmTrackParams::default()
        }
    }

    fn update(tracks: &[(usize, RhythmTrackParams)], ticks_per_step: u16) -> RhythmUpdate {
        let mut slots = [None; MAX_RHYTHM];
        for (slot, params) in tracks {
            slots[*slot] = Some(*params);
        }
        RhythmUpdate {
            tracks: slots,
            ticks_per_step,
        }
    }

    fn playing(tracks: &[(usize, RhythmTrackParams)]) -> Rhythm {
        let mut rhythm = Rhythm::default();
        rhythm.apply(update(tracks, 24));
        rhythm.set_playing(true);
        rhythm
    }

    /// Runs `steps` Rhythm steps of 24 ticks; returns (step index, slot) of
    /// every hit, numbering steps from the first one run.
    fn run(rhythm: &mut Rhythm, steps: u64) -> Vec<(u64, usize)> {
        let mut hits = Vec::new();
        for step in 0..steps {
            for _ in 0..rhythm.ticks_per_step().max(1) {
                rhythm.on_tick(&mut |slot, _| hits.push((step, slot)));
            }
        }
        hits
    }

    fn steps_hit(hits: &[(u64, usize)], slot: usize) -> Vec<u64> {
        hits.iter()
            .filter(|hit| hit.1 == slot)
            .map(|hit| hit.0)
            .collect()
    }

    fn phase(rhythm: &Rhythm, slot: usize) -> Phase {
        rhythm.shared().slot(slot).unwrap().phase
    }

    #[test]
    fn masks_match_euclid_with_rotation() {
        let table = PatternTable::new();
        for steps in 1..=32u8 {
            for pulses in 0..=steps {
                for rotation in 0..steps {
                    let expected = euclidean(steps as u32, pulses as u32, rotation as i32);
                    let mask = table.mask(steps, pulses, rotation);
                    for (step, hit) in expected.iter().enumerate() {
                        assert_eq!(
                            mask & (1 << step) != 0,
                            *hit,
                            "E({pulses},{steps}) r{rotation}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn plays_each_hit_once_per_step() {
        // E(3,8) = x..x..x.
        let mut rhythm = playing(&[(0, track(8, 3))]);
        assert_eq!(
            steps_hit(&run(&mut rhythm, 16), 0),
            vec![0, 3, 6, 8, 11, 14]
        );
    }

    #[test]
    fn eight_and_seven_meet_on_step_zero_every_56_steps() {
        let mut rhythm = playing(&[(0, track(8, 1)), (1, track(7, 1))]);
        let hits = run(&mut rhythm, 113);
        let a = steps_hit(&hits, 0);
        let b = steps_hit(&hits, 1);
        let together: Vec<u64> = a.iter().filter(|step| b.contains(step)).copied().collect();
        assert_eq!(together, vec![0, 56, 112]);
    }

    #[test]
    fn offset_delays_the_first_hit_by_whole_steps() {
        let mut delayed = track(7, 5);
        delayed.offset = 1;
        let mut rhythm = playing(&[(0, track(7, 5)), (1, delayed)]);
        let hits = run(&mut rhythm, 14);
        let plain = steps_hit(&hits, 0);
        let shifted: Vec<u64> = steps_hit(&hits, 1);
        assert_eq!(
            shifted,
            plain
                .iter()
                .map(|step| step + 1)
                .filter(|step| *step < 14)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn hits_edit_waits_for_step_zero() {
        let mut rhythm = playing(&[(0, track(8, 3))]);
        run(&mut rhythm, 4); // steps 0..3
        rhythm.apply(update(&[(0, track(8, 8))], 24));
        assert!(rhythm.shared().slot(0).unwrap().pending);
        let hits = steps_hit(&run(&mut rhythm, 12), 0); // steps 4..15
        // Old pattern for steps 4..7 (hit on 6), then all 8 from step 8.
        assert_eq!(hits, vec![2, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert!(!rhythm.shared().slot(0).unwrap().pending);
    }

    #[test]
    fn instant_fields_apply_while_an_edit_is_pending() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 1);
        rhythm.apply(update(&[(0, track(8, 7))], 24));
        let mut muted = track(8, 7);
        muted.muted = true;
        rhythm.apply(update(&[(0, muted)], 24));
        assert!(run(&mut rhythm, 7).is_empty(), "the mute lands at once");
        assert_eq!(rhythm.gains().0[0], 0.0);
    }

    #[test]
    fn undoing_an_edit_cancels_it() {
        let mut rhythm = playing(&[(0, track(8, 1))]);
        run(&mut rhythm, 1);
        rhythm.apply(update(&[(0, track(8, 8))], 24));
        rhythm.apply(update(&[(0, track(8, 1))], 24));
        assert!(!rhythm.shared().slot(0).unwrap().pending);
        assert_eq!(steps_hit(&run(&mut rhythm, 15), 0), vec![7]);
    }

    #[test]
    fn steps_change_lands_next_step_and_keeps_place() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 5); // now on step 4
        assert_eq!(phase(&rhythm, 0), Phase::At(4));
        rhythm.apply(update(&[(0, track(12, 8))], 24));
        run(&mut rhythm, 1);
        assert_eq!(
            phase(&rhythm, 0),
            Phase::At(5),
            "step 4 of 8 goes on to step 5 of 12"
        );
        assert_eq!(rhythm.shared().slot(0).unwrap().steps, 12);
    }

    #[test]
    fn steps_shrinking_past_the_position_starts_a_new_cycle() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 7); // now on step 6
        rhythm.apply(update(&[(0, track(4, 4))], 24));
        let hits = run(&mut rhythm, 1);
        assert_eq!(phase(&rhythm, 0), Phase::At(0));
        assert_eq!(hits.len(), 1, "no silent gap");
    }

    #[test]
    fn steps_change_never_goes_silent() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 4);
        rhythm.apply(update(&[(0, track(7, 7))], 24));
        assert_eq!(run(&mut rhythm, 12).len(), 12);
    }

    #[test]
    fn offset_change_moves_step_zero() {
        let mut rhythm = playing(&[(0, track(4, 1))]);
        run(&mut rhythm, 2);
        let mut later = track(4, 1);
        later.offset = 1;
        rhythm.apply(update(&[(0, later)], 24));
        // Steps 2,3 finish the cycle; step 0 then lands one step later: at 5, 9.
        let hits = steps_hit(&run(&mut rhythm, 9), 0);
        assert_eq!(hits, vec![3, 7]);
    }

    #[test]
    fn deleting_a_track_leaves_the_others_alone() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(5, 5)), (2, track(6, 6))]);
        run(&mut rhythm, 2);
        rhythm.apply(update(&[(0, track(4, 4)), (2, track(6, 6))], 24));
        let hits = run(&mut rhythm, 1);
        assert_eq!(hits, vec![(0, 0), (0, 2)]);
        assert_eq!(rhythm.gains().0, [1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_new_track_joins_in_step_with_the_clock() {
        let mut rhythm = playing(&[(0, track(4, 1))]);
        run(&mut rhythm, 5); // global steps 0..4
        rhythm.apply(update(&[(0, track(4, 1)), (1, track(4, 1))], 24));
        let hits = run(&mut rhythm, 8); // global steps 5..12
        assert_eq!(steps_hit(&hits, 0), steps_hit(&hits, 1));
    }

    #[test]
    fn step_length_change_keeps_each_track_in_place() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 5);
        rhythm.apply(update(&[(0, track(8, 8))], 48));
        let mut ticks_between = Vec::new();
        let mut last_hit = 0;
        let mut steps = Vec::new();
        for tick in 1..=(48 * 3) {
            rhythm.on_tick(&mut |_, _| {
                ticks_between.push(tick - last_hit);
                last_hit = tick;
            });
            if let Phase::At(step) = phase(&rhythm, 0) {
                if steps.last() != Some(&step) {
                    steps.push(step);
                }
            }
        }
        assert_eq!(steps, vec![5, 6, 7], "no jump");
        assert_eq!(rhythm.shared().global_step(), 7);
        assert_eq!(
            ticks_between[1..],
            [48, 48],
            "the new length applies after the next step"
        );
    }

    #[test]
    fn reset_waits_for_the_next_boundary() {
        let mut rhythm = playing(&[(0, track(8, 1))]);
        run(&mut rhythm, 3);
        for _ in 0..5 {
            rhythm.on_tick(&mut |_, _| {});
        }
        rhythm.request_reset();
        let mut ticks = 0;
        while !rhythm.take_reset_at_boundary() {
            rhythm.on_tick(&mut |_, _| {});
            ticks += 1;
        }
        assert_eq!(ticks, 19, "the rest of the current step");
        rhythm.restart();
        let mut hits = 0;
        rhythm.on_tick(&mut |_, _| hits += 1);
        assert_eq!(hits, 1, "step 0 plays on the reset boundary");
        assert_eq!(rhythm.shared().global_step(), 0);
    }

    #[test]
    fn stopped_edits_apply_at_once() {
        let mut rhythm = Rhythm::default();
        rhythm.apply(update(&[(0, track(8, 3))], 24));
        rhythm.apply(update(&[(0, track(5, 2))], 16));
        let view = rhythm.shared().slot(0).unwrap();
        assert_eq!((view.steps, view.pulses, view.pending), (5, 2, false));
        assert_eq!(rhythm.ticks_per_step(), 16);
    }

    #[test]
    fn slot_view_round_trips() {
        let track = Track {
            current: RhythmTrackParams {
                steps: 32,
                pulses: 31,
                rotation: 30,
                offset: 31,
                ..RhythmTrackParams::default()
            },
            target: RhythmTrackParams::default(),
            mask: 0,
            phase: Phase::Waiting(40),
        };
        let view = SlotView::decode(SlotView::encode(&track)).unwrap();
        assert_eq!(
            (view.steps, view.pulses, view.rotation, view.offset),
            (32, 31, 30, 31)
        );
        assert_eq!(view.phase, Phase::Waiting(40));
        assert!(view.pending);
        assert_eq!(SlotView::decode(0), None);
    }
}
