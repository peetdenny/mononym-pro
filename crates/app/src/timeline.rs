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
}

impl Cycle {
    pub fn of_view(view: &SlotView) -> Self {
        Self {
            steps: view.steps as u32,
            pulses: view.pulses as u32,
            rotation: view.rotation as u32,
            offset: view.offset as u32,
        }
    }

    pub fn pattern(&self) -> Vec<bool> {
        euclidean(self.steps.max(1), self.pulses, self.rotation as i32)
    }

    fn rest_differs(&self, other: &Self) -> bool {
        self.pulses != other.pulses
            || self.rotation != other.rotation
            || self.offset != other.offset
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
        if sim.phase == Phase::At(0) && sim.current == target {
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
        }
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
