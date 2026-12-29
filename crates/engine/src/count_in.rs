//! The count-in before a recording from the microphone: clicks that end
//! exactly where the recording should start.
//!
//! While the music plays, it counts to a bar line. While it's stopped, it
//! counts one bar on a clock of its own, and the music stays stopped.
//!
//! For a recording in time it carries on counting for as many bars as the
//! recording lasts, so the beat can be seen, and heard if it's wanted.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::clock::{BAR_TICKS, Clock, PPQ};

const BAR: u64 = BAR_TICKS as u64;
const BEAT: u64 = PPQ as u64;
/// Fewer beats than this is too short a warning, so it counts another bar.
const MIN_BEATS: u64 = 2;

/// Where a count-in has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountInState {
    /// The audio thread hasn't started it yet.
    Waiting,
    /// This many beats to go, counting the one sounding now.
    Counting { beats_left: u32 },
    /// Finished. The recording starts at this moment, in nanoseconds on the
    /// audio system's clock, as heard. In time, this many beats of it are
    /// left, counting the one sounding now.
    Done { heard_at: u64, beats_left: u32 },
    /// The music was started, stopped or reset part-way, or its tempo
    /// changed during a recording in time.
    Cancelled,
}

const COUNTING: u64 = 1;
const DONE: u64 = 2;
const CANCELLED: u64 = 3;

/// What the UI sees. Each count-in has an id, so the end of the last one is
/// never taken for the end of this one.
#[derive(Debug, Default)]
pub struct CountInShared {
    /// Id, beats left and state, packed so they always agree.
    state: AtomicU64,
    heard_at: AtomicU64,
}

impl CountInShared {
    fn publish(&self, id: u32, beats_left: u64, state: u64) {
        self.state.store(
            u64::from(id) << 32 | beats_left << 8 | state,
            Ordering::Release,
        );
    }

    pub fn get(&self, id: u32) -> CountInState {
        let packed = self.state.load(Ordering::Acquire);
        if (packed >> 32) as u32 != id {
            return CountInState::Waiting;
        }
        match packed & 0xff {
            COUNTING => CountInState::Counting {
                beats_left: (packed >> 8 & 0xff_ffff) as u32,
            },
            DONE => CountInState::Done {
                heard_at: self.heard_at.load(Ordering::Relaxed),
                beats_left: (packed >> 8 & 0xff_ffff) as u32,
            },
            CANCELLED => CountInState::Cancelled,
            _ => CountInState::Waiting,
        }
    }
}

/// The audio-thread end.
pub(crate) struct CountIn {
    clock: Clock,
    id: u32,
    /// Ticks until the recording starts, while counting.
    left: Option<u64>,
    /// How long a recording in time lasts, in ticks, or zero.
    length: u64,
    /// Ticks of it left, once it has started.
    recording: Option<u64>,
    /// Click all through a recording in time.
    keep_clicking: bool,
    shared: std::sync::Arc<CountInShared>,
}

impl CountIn {
    pub fn new(sample_rate: f64, shared: std::sync::Arc<CountInShared>) -> Self {
        Self {
            clock: Clock::new(sample_rate),
            id: 0,
            left: None,
            length: 0,
            recording: None,
            keep_clicking: false,
            shared,
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        // The length in bars would no longer be what was asked for.
        if self.length > 0 {
            self.cancel();
        }
        self.clock.set_tempo(bpm);
    }

    /// Starts counting. `playing` is the master clock's next tick, if it's
    /// running. A recording in time lasts `bars`; otherwise that's zero.
    pub fn start(&mut self, id: u32, playing: Option<u64>, bars: u8, keep_clicking: bool) {
        self.id = id;
        self.length = u64::from(bars) * BAR;
        self.recording = None;
        self.keep_clicking = keep_clicking;
        self.clock.set_playing(playing.is_none());
        let left = match playing {
            None => BAR,
            Some(tick) => {
                let left = BAR - tick % BAR;
                if left < MIN_BEATS * BEAT {
                    left + BAR
                } else {
                    left
                }
            }
        };
        self.left = Some(left);
        self.shared.publish(id, left.div_ceil(BEAT), COUNTING);
    }

    pub fn cancel(&mut self) {
        let counting = self.left.take().is_some();
        if self.recording.take().is_some() || counting {
            self.shared.publish(self.id, 0, CANCELLED);
        }
    }

    /// Whether the metronome should keep quiet, so the microphone doesn't
    /// record it.
    pub fn hushes_the_metronome(&self) -> bool {
        self.recording.is_some() && !self.keep_clicking
    }

    /// Advances one frame, which is heard at `heard_at`. `master` is the
    /// master clock's tick, if one fell here. Returns whether to click, and
    /// whether that click is the first beat of a bar.
    pub fn frame(&mut self, master: Option<u64>, heard_at: impl Fn() -> u64) -> Option<bool> {
        if self.left.is_none() && self.recording.is_none() {
            return None;
        }
        self.clock.next_tick().or(master)?;
        if self.left == Some(0) {
            self.left = None;
            self.shared.heard_at.store(heard_at(), Ordering::Relaxed);
            self.shared.publish(self.id, self.length / BEAT, DONE);
            self.recording = (self.length > 0).then_some(self.length);
        }
        if let Some(left) = self.recording {
            self.recording = (left > 0).then(|| left - 1);
            if left % BEAT != 0 {
                return None;
            }
            self.shared.publish(self.id, left / BEAT, DONE);
            return (left > 0 && self.keep_clicking).then_some(left % BAR == 0);
        }
        let left = self.left?;
        self.left = Some(left - 1);
        if left % BEAT != 0 {
            return None;
        }
        self.shared.publish(self.id, left / BEAT, COUNTING);
        Some(left % BAR == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn count_in() -> (CountIn, Arc<CountInShared>) {
        let shared = Arc::new(CountInShared::default());
        (CountIn::new(48_000.0, Arc::clone(&shared)), shared)
    }

    /// Runs until it's done; returns the frames that clicked, whether each
    /// was a bar, and the frame it finished on.
    fn run(count: &mut CountIn, id: u32, mut clock: Option<Clock>) -> (Vec<(u64, bool)>, u64) {
        let mut clicks = Vec::new();
        for frame in 0..400_000u64 {
            let master = clock.as_mut().and_then(Clock::next_tick);
            if let Some(bar) = count.frame(master, || frame) {
                clicks.push((frame, bar));
            }
            if let CountInState::Done { heard_at, .. } = count.shared.get(id) {
                assert_eq!(heard_at, frame);
                return (clicks, frame);
            }
        }
        panic!("never finished");
    }

    #[test]
    fn counts_one_bar_while_stopped() {
        for bpm in [60.0, 120.0, 173.0] {
            let (mut count, shared) = count_in();
            count.set_tempo(bpm);
            assert_eq!(shared.get(7), CountInState::Waiting);
            count.start(7, None, 0, false);
            assert_eq!(shared.get(7), CountInState::Counting { beats_left: 4 });
            let (clicks, end) = run(&mut count, 7, None);
            let bars: Vec<bool> = clicks.iter().map(|click| click.1).collect();
            assert_eq!(bars, [true, false, false, false]);
            // The recording starts one beat after the last click.
            let beat = 48_000.0 * 60.0 / bpm;
            for (index, (frame, _)) in clicks.iter().enumerate() {
                let wanted = clicks[0].0 as f64 + index as f64 * beat;
                assert!((*frame as f64 - wanted).abs() <= 2.0);
            }
            assert!(((end - clicks[0].0) as f64 - 4.0 * beat).abs() <= 2.0);
        }
    }

    #[test]
    fn counts_to_a_bar_line_while_playing() {
        // Pressed at each of these ticks: how many clicks are heard.
        for (pressed, clicks) in [(2, 3), (96, 3), (190, 2), (192, 2), (200, 5), (380, 4)] {
            let mut clock = Clock::new(48_000.0);
            clock.set_playing(true);
            let mut master = 0;
            while master + 1 < pressed {
                if let Some(tick) = clock.next_tick() {
                    master = tick;
                }
            }
            let (mut count, _) = count_in();
            count.start(1, Some(clock.tick_count()), 0, false);
            let start = clock.tick_count();
            let mut done_at = None;
            let mut heard = 0;
            let mut tick = start;
            for _ in 0..400_000 {
                let next = clock.next_tick();
                if let Some(next) = next {
                    tick = next;
                }
                heard += usize::from(count.frame(next, || 0).is_some());
                if matches!(count.shared.get(1), CountInState::Done { .. }) {
                    done_at = Some(tick);
                    break;
                }
            }
            assert_eq!(done_at.unwrap() % BAR, 0, "pressed at {pressed}");
            assert_eq!(heard, clicks, "pressed at {pressed}");
        }
    }

    #[test]
    fn a_cancelled_count_never_finishes() {
        let (mut count, shared) = count_in();
        count.start(1, None, 0, false);
        count.frame(None, || 0);
        count.cancel();
        assert_eq!(shared.get(1), CountInState::Cancelled);
        for _ in 0..200_000 {
            assert_eq!(count.frame(None, || 0), None);
        }
        assert_eq!(shared.get(1), CountInState::Cancelled);
        // The next one isn't confused by it.
        assert_eq!(shared.get(2), CountInState::Waiting);
        count.start(2, None, 0, false);
        run(&mut count, 2, None);
    }

    #[test]
    fn a_recording_in_time_counts_every_beat_of_it() {
        for keep in [false, true] {
            let (mut count, shared) = count_in();
            count.start(1, None, 2, keep);
            let (clicks, start) = run(&mut count, 1, None);
            // The first beat of the recording clicks only if it should.
            assert_eq!(clicks.len(), 4 + usize::from(keep));
            assert_eq!(count.hushes_the_metronome(), !keep);
            let mut seen = Vec::new();
            let mut heard = usize::from(keep);
            for frame in start + 1..start + 250_000 {
                heard += usize::from(count.frame(None, || frame).is_some());
                let CountInState::Done {
                    heard_at,
                    beats_left,
                } = shared.get(1)
                else {
                    panic!("{:?}", shared.get(1));
                };
                assert_eq!(heard_at, start, "the start stays put");
                if seen.last() != Some(&beats_left) {
                    seen.push(beats_left);
                }
            }
            assert_eq!(seen, [8, 7, 6, 5, 4, 3, 2, 1, 0]);
            assert_eq!(heard, if keep { 8 } else { 0 });
            assert!(!count.hushes_the_metronome(), "it's over");
        }
    }

    #[test]
    fn a_tempo_change_cancels_only_a_recording_in_time() {
        for bars in [0, 1] {
            let (mut count, shared) = count_in();
            count.start(1, None, bars, false);
            count.set_tempo(90.0);
            assert_eq!(shared.get(1) == CountInState::Cancelled, bars > 0);
        }
        // Part-way through the recording as well.
        let (mut count, shared) = count_in();
        count.start(1, None, 1, false);
        run(&mut count, 1, None);
        count.cancel();
        assert_eq!(shared.get(1), CountInState::Cancelled);
    }
}
