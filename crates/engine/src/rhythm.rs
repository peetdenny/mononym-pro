//! Rhythm tracks: Euclidean patterns, or hits placed by hand, triggering
//! samples on the master clock.
//!
//! Each lane holds up to [`MAX_CLIPS`] clips (patterns) and plays at most
//! one. Launching a clip, or stopping a lane, lands on the next bar
//! ([`BAR_TICKS`]): the clip starts at its step 0 there, then waits its
//! offset as usual. While stopped, launches apply at once.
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
//! - **A step clicked in a by-hand clip** is heard the next time that step
//!   comes round. Switching between Euclidean and by hand waits for step 0,
//!   like Hits.
//! - **Sample, level, pitch, mute and solo** apply at once.
//! - **Step length** lands on the next bar, so bars stay on step boundaries.
//! - Editing a clip that isn't playing changes nothing that's heard.
//! - While stopped, every edit applies at once.
//!
//! Everything here is heap-free: patterns come from a table built when the
//! engine starts, and the state the UI draws is published through atomics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

use mononym_core::rhythm::euclidean;

use crate::clock::{BAR_TICKS, DEFAULT_RHYTHM_TICKS_PER_STEP};
use crate::command::{Clip, LaneParams, MAX_CLIPS, MAX_RHYTHM, RhythmTrackParams, RhythmUpdate};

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

    /// The steps a track hits: its hits placed by hand, or its Euclidean
    /// pattern.
    fn hits(&self, params: &RhythmTrackParams) -> u32 {
        match params.hand {
            Some(hand) => {
                let steps = (params.steps as usize).clamp(1, MAX_STEPS);
                hand & (u32::MAX >> (MAX_STEPS - steps))
            }
            None => self.mask(params.steps, params.pulses, params.rotation),
        }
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

/// What a lane does on the next bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queued {
    /// Start this clip slot from its step 0.
    Clip(u8),
    /// Go silent.
    Stop,
}

#[derive(Clone, Copy)]
struct Track {
    /// What is playing now (the lane's sound, and the playing clip's
    /// pattern as it stands this cycle).
    current: RhythmTrackParams,
    /// The latest edit from the UI; differs from `current` while an edit is
    /// waiting to land.
    target: RhythmTrackParams,
    mask: u32,
    phase: Phase,
    /// The clip slot playing, if any. A lane with none is silent.
    playing: Option<u8>,
    queued: Option<Queued>,
}

impl Track {
    fn new(lane: LaneParams, table: &PatternTable) -> Self {
        let params = RhythmTrackParams::new(lane, Clip::default());
        Self {
            current: params,
            target: params,
            mask: table.hits(&params),
            phase: Phase::Waiting(0),
            playing: None,
            queued: None,
        }
    }

    fn is_hit(&self) -> bool {
        if self.playing.is_none() {
            return false;
        }
        match self.phase {
            Phase::At(step) => self.mask & (1 << step) != 0,
            Phase::Waiting(_) => false,
        }
    }

    fn pending(&self) -> bool {
        self.current.steps != self.target.steps || self.current.cycle_fields_differ(&self.target)
    }

    /// Starts `clip` (from `slot`) at its step 0 on the next boundary.
    fn start(&mut self, slot: u8, clip: Clip, table: &PatternTable) {
        let params = RhythmTrackParams::new(self.current.lane(), clip);
        self.current = params;
        self.target = params;
        self.mask = table.hits(&params);
        self.phase = Phase::Waiting(params.offset as u32);
        self.playing = Some(slot);
    }

    /// Applies what was queued for the bar.
    fn take_queued(&mut self, clips: &[Option<Clip>; MAX_CLIPS], table: &PatternTable) {
        match self.queued.take() {
            Some(Queued::Clip(slot)) => match clips[slot as usize] {
                Some(clip) => self.start(slot, clip, table),
                None => self.playing = None,
            },
            Some(Queued::Stop) => self.playing = None,
            None => {}
        }
    }
}

/// The Rhythm state the UI draws, written by the audio thread. Each slot is
/// two atomic words: the track's state, and its hits placed by hand. Both
/// carry the same revision number, and a reader takes them only when the
/// numbers match, so a track is never seen half-updated.
pub struct RhythmShared {
    slots: [[AtomicU64; 2]; MAX_RHYTHM],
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
    /// Hits placed by hand (see [`Clip::hand`]); `None` for a Euclidean clip.
    pub hand: Option<u32>,
    pub phase: Phase,
    /// An edit is waiting to land.
    pub pending: bool,
    /// The clip slot playing; `None` when the lane is silent.
    pub playing: Option<u8>,
    /// What happens on the next bar.
    pub queued: Option<Queued>,
}

/// Where the revision number sits in both of a slot's words.
const REVISION_SHIFT: u32 = 56;

impl SlotView {
    fn encode(track: &Track, revision: u8) -> [u64; 2] {
        let revision = (revision as u64) << REVISION_SHIFT;
        let hand = track.current.hand.map_or(0, |hand| 1 << 32 | hand as u64);
        [Self::encode_state(track) | revision, hand | revision]
    }

    fn encode_state(track: &Track) -> u64 {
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
            | (track.playing.map_or(0xF, |slot| slot as u64 & 0x7)) << 48
            | (match track.queued {
                None => 0xF,
                Some(Queued::Stop) => 0xE,
                Some(Queued::Clip(slot)) => slot as u64 & 0x7,
            }) << 52
    }

    fn decode([word, hand]: [u64; 2]) -> Option<Self> {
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
            hand: (hand >> 32 & 1 == 1).then_some(hand as u32),
            phase: if word >> 29 & 1 == 1 {
                Phase::Waiting(value)
            } else {
                Phase::At(value)
            },
            pending: word >> 30 & 1 == 1,
            playing: match (word >> 48) & 0xF {
                0xF => None,
                slot => Some(slot as u8),
            },
            queued: match (word >> 52) & 0xF {
                0xF => None,
                0xE => Some(Queued::Stop),
                slot => Some(Queued::Clip(slot as u8)),
            },
        })
    }
}

impl Default for RhythmShared {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| [AtomicU64::new(0), AtomicU64::new(0)]),
            global_step: AtomicU64::new(0),
            ticks_per_step: AtomicU16::new(DEFAULT_RHYTHM_TICKS_PER_STEP),
            playing: AtomicBool::new(false),
        }
    }
}

impl RhythmShared {
    /// The playing state of the track in `slot`, if there is one.
    pub fn slot(&self, slot: usize) -> Option<SlotView> {
        let [state, hand] = self.slots.get(slot)?;
        let mut words = [0; 2];
        // The audio thread writes both words within nanoseconds, so a
        // mismatch clears at once unless that thread was paused in between.
        // Give up after a while rather than ever hang the UI: the next frame
        // draws it right.
        for _ in 0..1000 {
            words = [state.load(Ordering::Acquire), hand.load(Ordering::Acquire)];
            if words[0] >> REVISION_SHIFT == words[1] >> REVISION_SHIFT {
                break;
            }
            std::thread::yield_now();
        }
        SlotView::decode(words)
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
    /// Every lane's clips, playing or not.
    clips: [[Option<Clip>; MAX_CLIPS]; MAX_RHYTHM],
    table: PatternTable,
    ticks_per_step: u16,
    pending_ticks_per_step: Option<u16>,
    /// Master ticks until the next step boundary (0 = this tick is one).
    ticks_to_boundary: u16,
    /// Steps since start; `None` before the first boundary.
    global_step: Option<u64>,
    /// Master ticks since the last bar (0 = the next tick is a bar).
    bar_tick: u32,
    playing: bool,
    reset_requested: bool,
    /// Counts publishes, wrapping (see [`RhythmShared`]).
    revision: u8,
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
            clips: [[None; MAX_CLIPS]; MAX_RHYTHM],
            table: PatternTable::new(),
            ticks_per_step: DEFAULT_RHYTHM_TICKS_PER_STEP,
            pending_ticks_per_step: None,
            ticks_to_boundary: 0,
            global_step: None,
            bar_tick: 0,
            playing: false,
            reset_requested: false,
            revision: 0,
            shared,
        }
    }

    pub fn shared(&self) -> Arc<RhythmShared> {
        Arc::clone(&self.shared)
    }

    pub fn ticks_per_step(&self) -> u16 {
        self.ticks_per_step
    }

    /// Applies the lanes' sound and mix (at once) and the step length (on
    /// the next bar while playing).
    pub fn apply(&mut self, update: RhythmUpdate) {
        for (index, (slot, lane)) in self.tracks.iter_mut().zip(update.lanes).enumerate() {
            let Some(lane) = lane.map(LaneParams::clamped) else {
                *slot = None;
                self.clips[index] = [None; MAX_CLIPS];
                continue;
            };
            match slot {
                Some(track) => {
                    // Instant fields land now, on what plays and on what's queued.
                    for side in [&mut track.current, &mut track.target] {
                        *side = RhythmTrackParams::new(lane, side.clip());
                    }
                }
                None => *slot = Some(Track::new(lane, &self.table)),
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
        } else {
            self.pending_ticks_per_step = None;
        }
        self.publish();
    }

    /// Stores a clip, or empties a slot (see [`crate::Command::SetClip`]).
    pub fn set_clip(&mut self, lane: usize, slot: usize, clip: Option<Clip>) {
        if lane >= MAX_RHYTHM || slot >= MAX_CLIPS {
            return;
        }
        let clip = clip.map(Clip::clamped);
        self.clips[lane][slot] = clip;
        let Some(track) = &mut self.tracks[lane] else {
            return;
        };
        if track.queued == Some(Queued::Clip(slot as u8)) && clip.is_none() {
            track.queued = None;
        }
        if track.playing != Some(slot as u8) {
            return;
        }
        let Some(clip) = clip else {
            if self.playing {
                track.queued.get_or_insert(Queued::Stop);
            } else {
                track.playing = None;
            }
            self.publish();
            return;
        };
        // Editing the playing clip: the live-edit rules.
        let params = RhythmTrackParams::new(track.current.lane(), clip);
        track.target = params;
        let not_started = matches!(track.phase, Phase::Waiting(_));
        if !self.playing || not_started {
            let offset_change = params.offset as i64 - track.current.offset as i64;
            track.current = params;
            track.mask = self.table.hits(&params);
            if let Phase::Waiting(remaining) = track.phase {
                track.phase = Phase::Waiting((remaining as i64 + offset_change).max(0) as u32);
            }
        } else if track.current.hand.is_some() && params.hand.is_some() {
            // Clicked steps don't wait for step 0: each is heard the next
            // time it comes round.
            track.current.hand = params.hand;
            track.mask = self.table.hits(&track.current);
        }
        self.publish();
    }

    /// Launches a clip: on the next bar while playing, at once when stopped.
    pub fn launch(&mut self, lane: usize, slot: usize) {
        if lane >= MAX_RHYTHM || slot >= MAX_CLIPS {
            return;
        }
        let Some(clip) = self.clips[lane][slot] else {
            return;
        };
        let Some(track) = &mut self.tracks[lane] else {
            return;
        };
        if self.playing {
            track.queued = Some(Queued::Clip(slot as u8));
        } else {
            track.queued = None;
            track.start(slot as u8, clip, &self.table);
        }
        self.publish();
    }

    /// Silences a lane: from the next bar while playing, at once when stopped.
    pub fn stop_lane(&mut self, lane: usize) {
        let Some(Some(track)) = self.tracks.get_mut(lane) else {
            return;
        };
        if self.playing && track.playing.is_some() {
            track.queued = Some(Queued::Stop);
        } else {
            track.queued = None;
            track.playing = None;
        }
        self.publish();
    }

    pub fn stop_all(&mut self) {
        for lane in 0..MAX_RHYTHM {
            self.stop_lane(lane);
        }
    }

    /// Launches a scene: lane i plays clip `picks[i]`, or stops for `None`
    /// (or an empty slot), all on the same bar (at once when stopped).
    pub fn launch_scene(&mut self, picks: [Option<u8>; MAX_RHYTHM]) {
        for (lane, pick) in picks.into_iter().enumerate() {
            if self.tracks[lane].is_none() {
                continue;
            }
            match pick.filter(|slot| {
                self.clips[lane]
                    .get(*slot as usize)
                    .is_some_and(Option::is_some)
            }) {
                Some(slot) => self.launch(lane, slot as usize),
                None => self.stop_lane(lane),
            }
        }
    }

    /// Per-slot gate (mute/solo) and level targets for the mixer.
    /// True when any lane is soloed.
    pub fn any_solo(&self) -> bool {
        self.tracks
            .iter()
            .flatten()
            .any(|track| track.current.soloed)
    }

    /// Each lane's gate (mute and solo) and level. `other_solo` is true when
    /// something outside the Rhythm tracks (a roll) is soloed: solo is one
    /// group across rolls and Rhythm tracks.
    pub fn gains(&self, other_solo: bool) -> ([f32; MAX_RHYTHM], [f32; MAX_RHYTHM]) {
        let any_solo = self.any_solo() || other_solo;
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
        for (track, clips) in self.tracks.iter_mut().zip(&self.clips) {
            let Some(track) = track else { continue };
            track.take_queued(clips, &self.table);
            track.current = track.target;
            track.mask = self.table.hits(&track.current);
            track.phase = Phase::Waiting(track.current.offset as u32);
        }
        if let Some(ticks) = self.pending_ticks_per_step.take() {
            self.ticks_per_step = ticks;
        }
        self.ticks_to_boundary = 0;
        self.bar_tick = 0;
        self.global_step = None;
        self.reset_requested = false;
        self.publish();
    }

    /// Advances the master clock by one tick, calling `play(slot, params)`
    /// for every hit on a step boundary.
    pub fn on_tick(&mut self, play: &mut impl FnMut(usize, &RhythmTrackParams)) {
        if !self.playing {
            return;
        }
        let bar = self.bar_tick == 0;
        self.bar_tick = (self.bar_tick + 1) % BAR_TICKS;
        if self.ticks_to_boundary > 0 {
            self.ticks_to_boundary -= 1;
            return;
        }
        if bar {
            // A step-length change lands on the bar, so every track keeps its
            // place and later bars stay on step boundaries.
            if let Some(ticks) = self.pending_ticks_per_step.take() {
                self.ticks_per_step = ticks;
            }
            for (track, clips) in self.tracks.iter_mut().zip(&self.clips) {
                if let Some(track) = track {
                    track.take_queued(clips, &self.table);
                }
            }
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
            if track.playing.is_none() {
                continue;
            }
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
                track.mask = table.hits(&track.current);
                track.phase = Phase::At(0);
            }
            Phase::Waiting(remaining) => track.phase = Phase::Waiting(remaining - 1),
            Phase::At(step) => {
                let mut next = step + 1;
                if track.target.steps != track.current.steps {
                    track.current.steps = track.target.steps;
                    track.current.pulses = track.current.pulses.min(track.current.steps);
                    track.current.rotation = track.current.rotation.min(track.current.steps - 1);
                    track.mask = table.hits(&track.current);
                }
                if next >= track.current.steps as u32 {
                    next = 0;
                }
                if next == 0 && track.current.cycle_fields_differ(&track.target) {
                    let steps = track.current.steps as i64;
                    let delay = (track.target.offset as i64 - track.current.offset as i64)
                        .rem_euclid(steps);
                    track.current = track.target;
                    track.mask = table.hits(&track.current);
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

    fn publish(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        for (slot, track) in self.shared.slots.iter().zip(&self.tracks) {
            let empty = (self.revision as u64) << REVISION_SHIFT;
            let words = track
                .as_ref()
                .map_or([empty; 2], |track| SlotView::encode(track, self.revision));
            for (word, value) in slot.iter().zip(words) {
                word.store(value, Ordering::Release);
            }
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

    /// Sends each track as a lane with its pattern in clip slot 0, launching
    /// it if the lane isn't playing or waiting for anything yet. Lanes left
    /// out are deleted.
    fn send(rhythm: &mut Rhythm, tracks: &[(usize, RhythmTrackParams)], ticks_per_step: u16) {
        let mut lanes = [None; MAX_RHYTHM];
        for (slot, params) in tracks {
            lanes[*slot] = Some(params.lane());
        }
        rhythm.apply(RhythmUpdate {
            lanes,
            ticks_per_step,
        });
        for (slot, params) in tracks {
            rhythm.set_clip(*slot, 0, Some(params.clip()));
            let view = rhythm.shared().slot(*slot).unwrap();
            if view.playing.is_none() && view.queued.is_none() {
                rhythm.launch(*slot, 0);
            }
        }
    }

    fn playing(tracks: &[(usize, RhythmTrackParams)]) -> Rhythm {
        let mut rhythm = Rhythm::default();
        send(&mut rhythm, tracks, 24);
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
        send(&mut rhythm, &[(0, track(8, 8))], 24);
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
        send(&mut rhythm, &[(0, track(8, 7))], 24);
        let mut muted = track(8, 7);
        muted.muted = true;
        send(&mut rhythm, &[(0, muted)], 24);
        assert!(run(&mut rhythm, 7).is_empty(), "the mute lands at once");
        assert_eq!(rhythm.gains(false).0[0], 0.0);
    }

    #[test]
    fn undoing_an_edit_cancels_it() {
        let mut rhythm = playing(&[(0, track(8, 1))]);
        run(&mut rhythm, 1);
        send(&mut rhythm, &[(0, track(8, 8))], 24);
        send(&mut rhythm, &[(0, track(8, 1))], 24);
        assert!(!rhythm.shared().slot(0).unwrap().pending);
        assert_eq!(steps_hit(&run(&mut rhythm, 15), 0), vec![7]);
    }

    #[test]
    fn steps_change_lands_next_step_and_keeps_place() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 5); // now on step 4
        assert_eq!(phase(&rhythm, 0), Phase::At(4));
        send(&mut rhythm, &[(0, track(12, 8))], 24);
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
        send(&mut rhythm, &[(0, track(4, 4))], 24);
        let hits = run(&mut rhythm, 1);
        assert_eq!(phase(&rhythm, 0), Phase::At(0));
        assert_eq!(hits.len(), 1, "no silent gap");
    }

    #[test]
    fn steps_change_never_goes_silent() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 4);
        send(&mut rhythm, &[(0, track(7, 7))], 24);
        assert_eq!(run(&mut rhythm, 12).len(), 12);
    }

    #[test]
    fn offset_change_moves_step_zero() {
        let mut rhythm = playing(&[(0, track(4, 1))]);
        run(&mut rhythm, 2);
        let mut later = track(4, 1);
        later.offset = 1;
        send(&mut rhythm, &[(0, later)], 24);
        // Steps 2,3 finish the cycle; step 0 then lands one step later: at 5, 9.
        let hits = steps_hit(&run(&mut rhythm, 9), 0);
        assert_eq!(hits, vec![3, 7]);
    }

    #[test]
    fn deleting_a_track_leaves_the_others_alone() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(5, 5)), (2, track(6, 6))]);
        run(&mut rhythm, 2);
        send(&mut rhythm, &[(0, track(4, 4)), (2, track(6, 6))], 24);
        let hits = run(&mut rhythm, 1);
        assert_eq!(hits, vec![(0, 0), (0, 2)]);
        assert_eq!(
            rhythm.gains(false).0,
            [1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    /// 16th steps in a bar.
    const BAR: u64 = (BAR_TICKS / 24) as u64;

    fn clip(steps: u8, pulses: u8) -> Clip {
        Clip {
            steps,
            pulses,
            rotation: 0,
            offset: 0,
            hand: None,
        }
    }

    #[test]
    fn a_new_track_joins_on_the_next_bar() {
        let mut rhythm = playing(&[(0, track(4, 1))]);
        run(&mut rhythm, 5); // global steps 0..4
        send(&mut rhythm, &[(0, track(4, 1)), (1, track(3, 1))], 24);
        let hits = run(&mut rhythm, 2 * BAR - 5); // global steps 5..31
        let lane = steps_hit(&hits, 1);
        // Run steps count from 5, so the bar at global step 16 is run step 11.
        assert_eq!(lane.first(), Some(&(BAR - 5)), "silent until the bar");
        assert_eq!(lane[1] - lane[0], 3, "then from its own step 0");
    }

    #[test]
    fn step_length_change_lands_on_the_bar() {
        let mut rhythm = playing(&[(0, track(8, 8))]);
        run(&mut rhythm, 5);
        send(&mut rhythm, &[(0, track(8, 8))], 16);
        let mut last_hit = 0;
        let mut gaps = Vec::new();
        for tick in 1..=(BAR_TICKS as u64 * 2) {
            rhythm.on_tick(&mut |_, _| {
                gaps.push(tick - last_hit);
                last_hit = tick;
            });
        }
        // Steps 5..15 stay 24 ticks long; from the bar they're 16.
        let before = (BAR - 5) as usize;
        assert!(gaps[1..before].iter().all(|gap| *gap == 24), "{gaps:?}");
        assert!(gaps[before + 1..].iter().all(|gap| *gap == 16), "{gaps:?}");
        assert_eq!(rhythm.ticks_per_step(), 16);
    }

    #[test]
    fn a_launch_lands_on_the_next_bar_from_any_step_length() {
        for ticks in [48, 24, 12, 16] {
            for into_bar in [1, 7, 100, BAR_TICKS - 1] {
                let mut rhythm = Rhythm::default();
                send(&mut rhythm, &[(0, track(8, 8))], ticks);
                rhythm.set_clip(0, 1, Some(clip(5, 5)));
                rhythm.set_playing(true);
                for _ in 0..into_bar {
                    rhythm.on_tick(&mut |_, _| {});
                }
                rhythm.launch(0, 1);
                assert_eq!(
                    rhythm.shared().slot(0).unwrap().queued,
                    Some(Queued::Clip(1))
                );
                let mut ticks_seen = 0;
                loop {
                    rhythm.on_tick(&mut |_, _| {});
                    ticks_seen += 1;
                    if rhythm.shared().slot(0).unwrap().playing == Some(1) {
                        break;
                    }
                }
                assert_eq!(
                    ticks_seen,
                    BAR_TICKS - into_bar + 1,
                    "{ticks} ticks a step, {into_bar} in"
                );
                assert_eq!(phase(&rhythm, 0), Phase::At(0));
            }
        }
    }

    #[test]
    fn launches_on_several_lanes_start_together() {
        let mut rhythm = playing(&[(0, track(8, 1)), (1, track(7, 1)), (2, track(5, 1))]);
        run(&mut rhythm, 3);
        for lane in 0..3 {
            rhythm.launch(lane, 0);
        }
        let hits = run(&mut rhythm, BAR);
        // Each lane's step 0 lands on the bar, the same run step.
        for lane in 0..3 {
            assert!(steps_hit(&hits, lane).contains(&(BAR - 3)), "lane {lane}");
        }
        let view = rhythm.shared().slot(1).unwrap();
        assert_eq!((view.playing, view.queued), (Some(0), None));
    }

    #[test]
    fn relaunching_before_the_bar_replaces_the_queued_clip() {
        let mut rhythm = playing(&[(0, track(8, 1))]);
        rhythm.set_clip(0, 1, Some(clip(4, 1)));
        rhythm.set_clip(0, 2, Some(clip(6, 1)));
        run(&mut rhythm, 2);
        rhythm.launch(0, 1);
        rhythm.launch(0, 2);
        run(&mut rhythm, BAR - 1);
        let view = rhythm.shared().slot(0).unwrap();
        assert_eq!((view.playing, view.steps), (Some(2), 6));
    }

    #[test]
    fn relaunching_the_playing_clip_restarts_it_on_the_bar() {
        let mut rhythm = playing(&[(0, track(3, 1))]);
        run(&mut rhythm, 2); // global steps 0, 1
        rhythm.launch(0, 0);
        let hits = steps_hit(&run(&mut rhythm, BAR + 2), 0);
        // Global 3, 6, 9, 12, 15, then the restart at 16 and 19 (run step = global - 2).
        assert_eq!(hits, vec![1, 4, 7, 10, 13, 14, 17]);
    }

    #[test]
    fn stop_lane_and_stop_all_go_silent_on_the_bar() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(4, 4))]);
        run(&mut rhythm, 1);
        rhythm.stop_lane(0);
        let hits = run(&mut rhythm, BAR);
        assert_eq!(
            steps_hit(&hits, 0).len() as u64,
            BAR - 1,
            "plays to the bar"
        );
        assert_eq!(steps_hit(&hits, 1).len() as u64, BAR);
        assert_eq!(rhythm.shared().slot(0).unwrap().playing, None);
        run(&mut rhythm, 1);
        rhythm.stop_all();
        let hits = run(&mut rhythm, 2 * BAR);
        assert_eq!(steps_hit(&hits, 1).len() as u64, BAR - 2);
        assert_eq!(rhythm.shared().slot(1).unwrap().playing, None);
        assert_eq!(rhythm.gains(false).0[1], 1.0, "the lane's mix is untouched");
    }

    #[test]
    fn editing_an_idle_clip_changes_nothing_heard() {
        let mut rhythm = playing(&[(0, track(8, 3))]);
        let before = run(&mut rhythm, BAR);
        rhythm.set_clip(0, 3, Some(clip(5, 5)));
        let after = run(&mut rhythm, BAR);
        assert_eq!(steps_hit(&before, 0), steps_hit(&after, 0));
        assert!(!rhythm.shared().slot(0).unwrap().pending);
    }

    #[test]
    fn emptying_the_playing_slot_stops_the_lane_on_the_bar() {
        let mut rhythm = playing(&[(0, track(4, 4))]);
        run(&mut rhythm, 1);
        rhythm.set_clip(0, 0, None);
        assert_eq!(rhythm.shared().slot(0).unwrap().queued, Some(Queued::Stop));
        let hits = run(&mut rhythm, 2 * BAR);
        assert_eq!(steps_hit(&hits, 0).len() as u64, BAR - 1);
    }

    #[test]
    fn mute_lands_at_once_while_a_launch_waits() {
        let mut rhythm = playing(&[(0, track(4, 4))]);
        rhythm.set_clip(0, 1, Some(Clip::default()));
        run(&mut rhythm, 1);
        rhythm.launch(0, 1);
        let mut muted = track(4, 4);
        muted.muted = true;
        rhythm.apply(RhythmUpdate {
            lanes: std::array::from_fn(|lane| (lane == 0).then(|| muted.lane())),
            ticks_per_step: 24,
        });
        assert!(run(&mut rhythm, 4).is_empty());
        assert_eq!(
            rhythm.shared().slot(0).unwrap().queued,
            Some(Queued::Clip(1))
        );
    }

    #[test]
    fn reset_applies_queued_launches() {
        let mut rhythm = playing(&[(0, track(8, 1))]);
        rhythm.set_clip(0, 1, Some(clip(5, 1)));
        run(&mut rhythm, 3);
        rhythm.launch(0, 1);
        rhythm.request_reset();
        while !rhythm.take_reset_at_boundary() {
            rhythm.on_tick(&mut |_, _| {});
        }
        rhythm.restart();
        let view = rhythm.shared().slot(0).unwrap();
        assert_eq!((view.playing, view.queued, view.steps), (Some(1), None, 5));
    }

    #[test]
    fn launches_while_stopped_apply_at_once_and_start_together() {
        let mut rhythm = Rhythm::default();
        send(&mut rhythm, &[(0, track(8, 1)), (1, track(4, 1))], 24);
        rhythm.set_clip(1, 1, Some(clip(3, 1)));
        rhythm.launch(1, 1);
        let view = rhythm.shared().slot(1).unwrap();
        assert_eq!((view.playing, view.queued, view.steps), (Some(1), None, 3));
        rhythm.stop_lane(0);
        assert_eq!(rhythm.shared().slot(0).unwrap().playing, None);
        rhythm.launch(0, 0);
        rhythm.set_playing(true);
        let hits = run(&mut rhythm, 1);
        assert_eq!(hits, vec![(0, 0), (0, 1)]);
    }

    #[test]
    fn a_scene_switches_every_lane_on_one_bar_and_empty_cells_stop() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(4, 4)), (2, track(4, 4))]);
        rhythm.set_clip(0, 2, Some(clip(3, 3)));
        rhythm.set_clip(1, 2, Some(clip(5, 5)));
        run(&mut rhythm, 3);
        // Lane 2's pick is a slot it has no clip in, which stops it too.
        rhythm.launch_scene([Some(2), Some(2), Some(2), None, None, None, None, None]);
        let queued: Vec<_> = (0..3)
            .map(|lane| rhythm.shared().slot(lane).unwrap().queued)
            .collect();
        assert_eq!(
            queued,
            vec![
                Some(Queued::Clip(2)),
                Some(Queued::Clip(2)),
                Some(Queued::Stop)
            ]
        );
        let hits = run(&mut rhythm, 2 * BAR);
        // Up to the bar all three play every step; from it, lane 2 is silent.
        assert_eq!(steps_hit(&hits, 2).len() as u64, BAR - 3);
        assert_eq!(steps_hit(&hits, 0).len() as u64, 2 * BAR);
        let views: Vec<_> = (0..3)
            .map(|lane| rhythm.shared().slot(lane).unwrap())
            .collect();
        assert_eq!(
            views.iter().map(|view| view.playing).collect::<Vec<_>>(),
            vec![Some(2), Some(2), None]
        );
        assert_eq!((views[0].steps, views[1].steps), (3, 5));
    }

    #[test]
    fn a_scene_can_mix_clips_from_different_slots() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(4, 4)), (2, track(4, 4))]);
        rhythm.set_clip(1, 3, Some(clip(3, 3)));
        rhythm.set_clip(2, 2, Some(clip(5, 5)));
        run(&mut rhythm, 1);
        rhythm.launch_scene([Some(0), Some(3), Some(2), None, None, None, None, None]);
        run(&mut rhythm, BAR);
        let playing: Vec<_> = (0..3)
            .map(|lane| rhythm.shared().slot(lane).unwrap().playing)
            .collect();
        assert_eq!(playing, vec![Some(0), Some(3), Some(2)]);
        // Lane 0 picked the clip it was already playing: it restarts on the bar.
        assert_eq!(phase(&rhythm, 0), Phase::At(0));
        rhythm.launch_scene([None; MAX_RHYTHM]);
        run(&mut rhythm, BAR);
        assert!((0..3).all(|lane| rhythm.shared().slot(lane).unwrap().playing.is_none()));
    }

    #[test]
    fn a_scene_while_stopped_starts_together_on_play() {
        let mut rhythm = Rhythm::default();
        send(&mut rhythm, &[(0, track(8, 1)), (1, track(8, 1))], 24);
        rhythm.set_clip(0, 4, Some(clip(3, 1)));
        rhythm.set_clip(1, 4, Some(clip(5, 1)));
        rhythm.launch_scene([Some(4), Some(4), None, None, None, None, None, None]);
        rhythm.set_playing(true);
        let hits = run(&mut rhythm, 15);
        assert_eq!(steps_hit(&hits, 0), vec![0, 3, 6, 9, 12]);
        assert_eq!(steps_hit(&hits, 1), vec![0, 5, 10]);
    }

    #[test]
    fn deleting_a_lane_deletes_its_clips() {
        let mut rhythm = playing(&[(0, track(4, 4)), (1, track(4, 4))]);
        send(&mut rhythm, &[(0, track(4, 4))], 24);
        rhythm.apply(RhythmUpdate {
            lanes: std::array::from_fn(|lane| (lane < 2).then(LaneParams::default)),
            ticks_per_step: 24,
        });
        rhythm.launch(1, 0);
        let view = rhythm.shared().slot(1).unwrap();
        assert_eq!(
            (view.playing, view.queued),
            (None, None),
            "slot 0 was emptied"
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
        send(&mut rhythm, &[(0, track(8, 3))], 24);
        send(&mut rhythm, &[(0, track(5, 2))], 16);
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
                hand: Some(0x8000_0001),
                ..RhythmTrackParams::default()
            },
            target: RhythmTrackParams::default(),
            mask: 0,
            phase: Phase::Waiting(40),
            playing: Some(7),
            queued: Some(Queued::Stop),
        };
        let view = SlotView::decode(SlotView::encode(&track, 255)).unwrap();
        assert_eq!(
            (view.steps, view.pulses, view.rotation, view.offset),
            (32, 31, 30, 31)
        );
        assert_eq!(view.hand, Some(0x8000_0001));
        assert_eq!(view.phase, Phase::Waiting(40));
        assert!(view.pending);
        assert_eq!((view.playing, view.queued), (Some(7), Some(Queued::Stop)));
        let idle = Track {
            playing: None,
            queued: Some(Queued::Clip(5)),
            ..track
        };
        let view = SlotView::decode(SlotView::encode(&idle, 3)).unwrap();
        assert_eq!((view.playing, view.queued), (None, Some(Queued::Clip(5))));
        assert_eq!(SlotView::decode([0; 2]), None);
    }

    /// A clip placed by hand, from text such as "x..x".
    fn by_hand(text: &str) -> Clip {
        Clip {
            hand: Some(bits(text)),
            ..clip(text.len() as u8, 3)
        }
    }

    fn bits(text: &str) -> u32 {
        text.chars()
            .enumerate()
            .filter(|(_, c)| *c == 'x')
            .fold(0, |bits, (step, _)| bits | 1 << step)
    }

    fn playing_clip(clip: Clip) -> Rhythm {
        playing(&[(
            0,
            RhythmTrackParams::new(
                LaneParams {
                    sample: Some(0),
                    ..LaneParams::default()
                },
                clip,
            ),
        )])
    }

    #[test]
    fn a_by_hand_clip_plays_its_steps() {
        let mut rhythm = playing_clip(by_hand("x.x....x"));
        assert_eq!(
            steps_hit(&run(&mut rhythm, 16), 0),
            vec![0, 2, 7, 8, 10, 15]
        );
        let mut all = playing_clip(Clip {
            hand: Some(u32::MAX),
            ..clip(32, 0)
        });
        assert_eq!(run(&mut all, 64).len(), 64, "all 32 steps");
    }

    #[test]
    fn a_clicked_step_is_heard_the_next_time_it_comes_round() {
        let mut rhythm = playing_clip(by_hand("x......."));
        run(&mut rhythm, 4); // now on step 3
        rhythm.set_clip(0, 0, Some(by_hand("xx...x..")));
        assert!(!rhythm.shared().slot(0).unwrap().pending);
        assert_eq!(
            rhythm.shared().slot(0).unwrap().hand,
            Some(bits("xx...x.."))
        );
        // Step 5 this cycle (run step 1), then 0, 1 and 5 of the next.
        assert_eq!(steps_hit(&run(&mut rhythm, 12), 0), vec![1, 4, 5, 9]);
    }

    #[test]
    fn switching_to_the_same_pattern_by_hand_changes_nothing_heard() {
        // E(5,8) rotated and offset, as Euclidean and then by hand.
        let euclid = Clip {
            rotation: 2,
            offset: 3,
            ..clip(8, 5)
        };
        let table = PatternTable::new();
        let hand = Clip {
            hand: Some(table.mask(8, 5, 2)),
            ..euclid
        };
        for switch_at in 1..20 {
            let mut plain = playing_clip(euclid);
            let mut switched = playing_clip(euclid);
            run(&mut plain, switch_at);
            run(&mut switched, switch_at);
            switched.set_clip(0, 0, Some(hand));
            assert_eq!(run(&mut plain, 40), run(&mut switched, 40));
            // And back again.
            switched.set_clip(0, 0, Some(euclid));
            assert_eq!(run(&mut plain, 40), run(&mut switched, 40));
        }
    }

    #[test]
    fn switching_waits_for_step_zero_and_brings_clicks_with_it() {
        let mut rhythm = playing_clip(clip(8, 8));
        run(&mut rhythm, 4); // now on step 3
        rhythm.set_clip(0, 0, Some(by_hand("x.......")));
        rhythm.set_clip(0, 0, Some(by_hand("x..x....")));
        let view = rhythm.shared().slot(0).unwrap();
        assert!(view.pending);
        assert_eq!(view.hand, None, "still Euclidean until step 0");
        // Steps 4 to 7 as before, then 0 and 3.
        assert_eq!(steps_hit(&run(&mut rhythm, 12), 0), vec![0, 1, 2, 3, 4, 7]);
    }

    #[test]
    fn a_shortened_by_hand_clip_gets_its_hits_back() {
        let long = by_hand("x..x..x.");
        let mut rhythm = playing_clip(long);
        run(&mut rhythm, 1); // on step 0
        rhythm.set_clip(0, 0, Some(Clip { steps: 4, ..long }));
        // Steps 1 to 3, then 0 to 3 again.
        assert_eq!(steps_hit(&run(&mut rhythm, 7), 0), vec![2, 3, 6]);
        rhythm.set_clip(0, 0, Some(long));
        // From step 3 of 4 on to 4 of 8: 6, then 0.
        assert_eq!(steps_hit(&run(&mut rhythm, 5), 0), vec![2, 4]);
    }

    #[test]
    fn readers_never_see_half_an_update() {
        let mut rhythm = playing_clip(by_hand("x"));
        let shared = rhythm.shared();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let view = shared.slot(0).unwrap();
                    // Each write has the same number in both words.
                    assert_eq!(view.hand, Some(view.steps as u32));
                }
            })
        };
        rhythm.set_playing(false);
        for round in 0..200_000u32 {
            let steps = 1 + round % 32;
            rhythm.set_clip(
                0,
                0,
                Some(Clip {
                    hand: Some(steps),
                    ..clip(steps as u8, 0)
                }),
            );
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
    }
}
