//! What a Rhythm track will play over the next few steps, worked out from
//! where the engine says it is now and the edit the UI has sent. Mirrors the
//! engine's landing rules (see `mononym_engine::rhythm`), so the lanes and
//! the alignment readout show what will actually be heard.

use mononym_core::euclid::TrackPhase;
use mononym_core::rhythm::euclidean;
use mononym_engine::{Phase, SlotView};

/// The parts of a track that decide when it hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cycle {
    pub steps: u32,
    pub pulses: u32,
    pub rotation: u32,
    pub offset: u32,
    /// Plays the hits placed by hand instead of the Euclidean pattern.
    pub by_hand: bool,
    /// The hits placed by hand (bit i = step i). Kept while the clip is
    /// Euclidean, and past the end of a shortened clip, so nothing placed is
    /// lost. `None` until the clip is first switched to by hand.
    pub placed: Option<u32>,
}

impl Cycle {
    pub fn of_view(view: &SlotView) -> Self {
        Self {
            steps: view.steps as u32,
            pulses: view.pulses as u32,
            rotation: view.rotation as u32,
            offset: view.offset as u32,
            by_hand: view.hand.is_some(),
            placed: view.hand,
        }
    }

    pub fn pattern(&self) -> Vec<bool> {
        match self.hand() {
            Some(placed) => (0..self.steps.max(1))
                .map(|step| placed & (1 << step) != 0)
                .collect(),
            None => euclidean(self.steps.max(1), self.pulses, self.rotation as i32),
        }
    }

    /// The hits the engine plays instead of a Euclidean pattern, if any.
    pub fn hand(&self) -> Option<u32> {
        self.by_hand.then(|| self.placed.unwrap_or(0))
    }

    /// How many hits it plays each time round.
    pub fn hits(&self) -> usize {
        self.pattern().into_iter().filter(|hit| *hit).count()
    }

    /// Switches between Euclidean and by hand. The first switch to by hand
    /// starts from the Euclidean pattern; after that each remembers its own.
    pub fn set_by_hand(&mut self, by_hand: bool) {
        if by_hand && self.placed.is_none() {
            let bits = self
                .pattern()
                .into_iter()
                .enumerate()
                .filter(|(_, hit)| *hit)
                .fold(0, |bits, (step, _)| bits | 1 << step);
            self.placed = Some(bits);
        }
        self.by_hand = by_hand;
    }

    /// Adds or removes one hit placed by hand.
    pub fn place(&mut self, step: u32, hit: bool) {
        let bit = 1 << step.min(31);
        let placed = self.placed.unwrap_or(0);
        self.placed = Some(if hit { placed | bit } else { placed & !bit });
    }

    /// A copy that remembers only what this clip plays, so switching the
    /// copy to by hand starts from its Euclidean pattern.
    pub fn copied(mut self) -> Self {
        if !self.by_hand {
            self.placed = None;
        }
        self
    }

    /// Whether the two sound the same, whatever else they remember.
    pub fn sounds_like(&self, other: &Self) -> bool {
        self.steps == other.steps
            && self.offset == other.offset
            && self.pattern() == other.pattern()
    }

    /// Whether the parts that wait for step 0 differ (the engine's
    /// `cycle_fields_differ`).
    fn rest_differs(&self, other: &Self) -> bool {
        self.offset != other.offset
            || self.by_hand != other.by_hand
            || (!self.by_hand && (self.pulses != other.pulses || self.rotation != other.rotation))
    }
}

/// One column of a lane: the track's step and whether it hits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub step: u32,
    pub hit: bool,
}

/// The track from `history` steps ago to `future` steps ahead (index
/// `history` is now). `None` where the track isn't playing a step.
///
/// The past is drawn with what plays now, which is right unless an edit
/// landed in the last few steps.
pub fn timeline(
    phase: Phase,
    current: Cycle,
    target: Cycle,
    history: usize,
    future: usize,
) -> Vec<Option<Cell>> {
    let mut cells = Vec::with_capacity(history + future + 1);
    let pattern = current.pattern();
    let steps = current.steps.max(1) as i64;
    for back in (1..=history as i64).rev() {
        cells.push(match phase {
            Phase::At(step) => {
                let step = (step as i64 - back).rem_euclid(steps) as u32;
                Some(Cell {
                    step,
                    hit: pattern[step as usize],
                })
            }
            Phase::Waiting(_) => None,
        });
    }
    let mut sim = Sim::new(phase, current, target);
    cells.push(sim.cell());
    for _ in 0..future {
        sim.advance();
        cells.push(sim.cell());
    }
    cells
}

/// When the track is next on step 0 once every queued edit has landed, as
/// a phase for [`mononym_core::euclid::next_alignment`].
pub fn settled_phase(phase: Phase, current: Cycle, target: Cycle) -> TrackPhase {
    let mut sim = Sim::new(phase, current, target);
    // An edit lands within one cycle (at most 32 steps) plus an offset delay
    // (at most 31), and the first step 0 after that is the one we want.
    for distance in 0..=128u64 {
        if distance > 0 {
            sim.advance();
        }
        if sim.phase == Phase::At(0)
            && sim.current.steps == target.steps
            && !sim.current.rest_differs(&target)
        {
            return TrackPhase {
                first_zero: distance,
                steps: target.steps.max(1) as u64,
            };
        }
    }
    TrackPhase {
        first_zero: 0,
        steps: target.steps.max(1) as u64,
    }
}

struct Sim {
    phase: Phase,
    current: Cycle,
    target: Cycle,
    pattern: Vec<bool>,
}

impl Sim {
    fn new(phase: Phase, current: Cycle, target: Cycle) -> Self {
        // Clicked steps don't wait, so the engine has them already.
        let current = if current.by_hand && target.by_hand {
            Cycle {
                placed: target.placed,
                ..current
            }
        } else {
            current
        };
        Self {
            phase,
            current,
            target,
            pattern: current.pattern(),
        }
    }

    fn cell(&self) -> Option<Cell> {
        match self.phase {
            Phase::At(step) => Some(Cell {
                step,
                hit: self.pattern.get(step as usize).copied().unwrap_or(false),
            }),
            Phase::Waiting(_) => None,
        }
    }

    fn set_current(&mut self, cycle: Cycle) {
        self.current = cycle;
        self.pattern = cycle.pattern();
    }

    /// One step boundary, by the engine's rules.
    fn advance(&mut self) {
        match self.phase {
            Phase::Waiting(0) => {
                self.set_current(self.target);
                self.phase = Phase::At(0);
            }
            Phase::Waiting(remaining) => self.phase = Phase::Waiting(remaining - 1),
            Phase::At(step) => {
                let mut next = step + 1;
                if self.target.steps != self.current.steps {
                    let mut cycle = self.current;
                    cycle.steps = self.target.steps.max(1);
                    cycle.pulses = cycle.pulses.min(cycle.steps);
                    cycle.rotation = cycle.rotation.min(cycle.steps - 1);
                    self.set_current(cycle);
                }
                if next >= self.current.steps {
                    next = 0;
                }
                if next == 0 && self.current.rest_differs(&self.target) {
                    let steps = self.current.steps as i64;
                    let delay =
                        (self.target.offset as i64 - self.current.offset as i64).rem_euclid(steps);
                    self.set_current(self.target);
                    if delay > 0 {
                        self.phase = Phase::Waiting(delay as u32 - 1);
                        return;
                    }
                }
                self.phase = Phase::At(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cycle(steps: u32, pulses: u32) -> Cycle {
        Cycle {
            steps,
            pulses,
            rotation: 0,
            offset: 0,
            by_hand: false,
            placed: None,
        }
    }

    fn by_hand(steps: u32, placed: u32) -> Cycle {
        Cycle {
            by_hand: true,
            placed: Some(placed),
            ..cycle(steps, 3)
        }
    }

    #[test]
    fn switching_to_by_hand_keeps_the_pattern_and_back_keeps_both() {
        let euclid = Cycle {
            rotation: 1,
            ..cycle(8, 3)
        };
        let mut clip = euclid;
        clip.set_by_hand(true);
        assert!(clip.sounds_like(&euclid));
        clip.place(0, true);
        clip.place(2, false);
        // E(3,8) r1 = ..x..x.x, with step 0 added and step 2 removed.
        assert_eq!(clip.hand(), Some(0b1010_0001));
        assert_eq!(clip.hits(), 3);
        clip.set_by_hand(false);
        assert!(clip.sounds_like(&euclid));
        assert_eq!(clip.copied().placed, None, "a copy starts afresh");
        clip.set_by_hand(true);
        assert_eq!(clip.hand(), Some(0b1010_0001));
        assert_eq!(clip.copied(), clip);
    }

    #[test]
    fn clicked_steps_show_at_once_and_a_switch_waits_for_step_0() {
        let hits = |current, target| -> Vec<bool> {
            timeline(Phase::At(1), current, target, 0, 4)
                .iter()
                .map(|cell| cell.unwrap().hit)
                .collect()
        };
        // On step 1 of 4: steps 1, 2, 3, 0, 1.
        assert_eq!(
            hits(by_hand(4, 0b0001), by_hand(4, 0b0101)),
            vec![false, true, false, true, false]
        );
        assert_eq!(
            hits(cycle(4, 4), by_hand(4, 0b0010)),
            vec![true, true, true, false, true]
        );
        let phase = settled_phase(Phase::At(1), by_hand(4, 1), by_hand(4, 5));
        assert_eq!(phase.first_zero, 3);
    }

    fn steps(cells: &[Option<Cell>]) -> Vec<Option<u32>> {
        cells
            .iter()
            .map(|cell| cell.map(|cell| cell.step))
            .collect()
    }

    #[test]
    fn steady_track_repeats() {
        let cells = timeline(Phase::At(6), cycle(8, 3), cycle(8, 3), 2, 4);
        assert_eq!(
            steps(&cells),
            vec![
                Some(4),
                Some(5),
                Some(6),
                Some(7),
                Some(0),
                Some(1),
                Some(2)
            ]
        );
        // E(3,8) = x..x..x.
        assert!(cells[4].unwrap().hit);
    }

    #[test]
    fn steps_change_continues_from_the_same_place() {
        // On step 4 of 8, Steps becomes 12: the next step is 5 of 12.
        let cells = timeline(Phase::At(4), cycle(8, 3), cycle(12, 3), 0, 2);
        assert_eq!(steps(&cells), vec![Some(4), Some(5), Some(6)]);
    }

    #[test]
    fn shrinking_past_the_position_starts_a_new_cycle() {
        // On step 6 of 8, Steps becomes 4: step 7 doesn't exist, so step 0.
        let cells = timeline(Phase::At(6), cycle(8, 3), cycle(4, 3), 0, 2);
        assert_eq!(steps(&cells), vec![Some(6), Some(0), Some(1)]);
    }

    #[test]
    fn hits_change_waits_for_step_0() {
        let target = cycle(4, 4);
        let cells = timeline(Phase::At(2), cycle(4, 0), target, 0, 3);
        let hits: Vec<bool> = cells.iter().map(|cell| cell.unwrap().hit).collect();
        assert_eq!(hits, vec![false, false, true, true]);
    }

    #[test]
    fn offset_change_delays_step_0() {
        let target = Cycle {
            offset: 2,
            ..cycle(4, 4)
        };
        let cells = timeline(Phase::At(3), cycle(4, 4), target, 0, 4);
        assert_eq!(steps(&cells), vec![Some(3), None, None, Some(0), Some(1)]);
        let phase = settled_phase(Phase::At(3), cycle(4, 4), target);
        assert_eq!(phase.first_zero, 3);
    }

    #[test]
    fn waiting_track_is_silent_until_step_0() {
        let cells = timeline(Phase::Waiting(1), cycle(4, 4), cycle(4, 4), 2, 3);
        assert_eq!(
            steps(&cells),
            vec![None, None, None, None, Some(0), Some(1)]
        );
        assert_eq!(
            settled_phase(Phase::Waiting(1), cycle(4, 4), cycle(4, 4)).first_zero,
            2
        );
    }
}
