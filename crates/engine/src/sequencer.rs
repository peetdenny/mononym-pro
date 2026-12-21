//! Sample-accurate multi-track step sequencer for the piano rolls. It counts
//! 16th-note steps from the master clock's PPQ ticks; the audio callback is
//! the clock.
//!
//! Each track is a list of notes with a start step and a length. A note
//! becomes due when its start step is reached and is released when its length
//! runs out, so notes can sustain past later steps and overlap each other.
//! Activity is delivered through a callback, so chords of any size work
//! without allocating.

use crate::clock::ROLL_TICKS_PER_STEP;
use crate::command::{MAX_STEPS, MAX_TRACKS, TrackNotes};

const MAX_SOUNDING: usize = MAX_TRACKS * MAX_STEPS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sounding {
    track: u8,
    degree: i16,
    ends_at: u64,
}

/// One piece of note activity, delivered by [`Sequencer::process_tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepActivity {
    /// A roll step boundary was crossed on a track.
    Step { track: usize, step: usize },
    /// A note starts.
    Onset {
        track: usize,
        degree: i16,
        velocity: u8,
    },
    /// A held note ends (its length ran out, or it was retriggered).
    Release { track: usize, degree: i16 },
}

pub struct Sequencer {
    tracks: [TrackNotes; MAX_TRACKS],
    step: [usize; MAX_TRACKS],
    /// Samples in one 16th-note roll step.
    samples_per_step: f64,
    bpm: f64,
    sample_rate: f64,
    playing: bool,
    sample: u64,
    sounding: [Option<Sounding>; MAX_SOUNDING],
}

impl Sequencer {
    pub fn new(sample_rate: f64) -> Self {
        let mut sequencer = Self {
            tracks: [TrackNotes::empty(16); MAX_TRACKS],
            step: [0; MAX_TRACKS],
            samples_per_step: 0.0,
            bpm: 120.0,
            sample_rate: sample_rate.max(1.0),
            playing: false,
            sample: 0,
            sounding: [None; MAX_SOUNDING],
        };
        sequencer.update_step_duration();
        sequencer
    }

    fn update_step_duration(&mut self) {
        // Rolls stay on 16ths: a quarter of a beat.
        self.samples_per_step = self.sample_rate * 60.0 / (self.bpm * 4.0);
    }

    pub fn set_track(&mut self, track: usize, notes: TrackNotes) {
        if track < MAX_TRACKS {
            self.tracks[track] = notes;
            if self.step[track] >= notes.steps as usize {
                self.step[track] = 0;
            }
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.bpm = bpm.clamp(20.0, 400.0);
        self.update_step_duration();
    }

    pub fn set_playing(&mut self, playing: bool) {
        if playing && !self.playing {
            self.step = [0; MAX_TRACKS];
            self.sounding = [None; MAX_SOUNDING];
            self.sample = 0;
        }
        self.playing = playing;
    }

    /// Starts every roll again from step 0, releasing anything still
    /// sounding (used by Reset, which restarts the rolls with the Rhythm
    /// tracks).
    pub fn restart(&mut self, activity: &mut impl FnMut(StepActivity)) {
        for sounding in &mut self.sounding {
            if let Some(active) = sounding.take() {
                activity(StepActivity::Release {
                    track: active.track as usize,
                    degree: active.degree,
                });
            }
        }
        self.step = [0; MAX_TRACKS];
    }

    fn release_finished(&mut self, activity: &mut impl FnMut(StepActivity)) {
        for sounding in &mut self.sounding {
            let Some(active) = sounding else { continue };
            if active.ends_at <= self.sample {
                activity(StepActivity::Release {
                    track: active.track as usize,
                    degree: active.degree,
                });
                *sounding = None;
            }
        }
    }

    fn start_due_notes(&mut self, activity: &mut impl FnMut(StepActivity)) {
        for track in 0..MAX_TRACKS {
            for note in self.tracks[track].iter() {
                if note.start as usize != self.step[track] {
                    continue;
                }
                // One sounding note per track and degree: retrigger it.
                if let Some(existing) = self.sounding.iter_mut().find(|slot| {
                    slot.is_some_and(|active| {
                        active.track == track as u8 && active.degree == note.degree
                    })
                }) {
                    activity(StepActivity::Release {
                        track,
                        degree: note.degree,
                    });
                    *existing = None;
                }
                if let Some(slot) = self.sounding.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some(Sounding {
                        track: track as u8,
                        degree: note.degree,
                        ends_at: self
                            .sample
                            .saturating_add((note.length as f64 * self.samples_per_step) as u64),
                    });
                    activity(StepActivity::Onset {
                        track,
                        degree: note.degree,
                        velocity: note.velocity,
                    });
                }
            }
        }
    }

    /// Advances one audio sample. `tick` is the master clock tick if one
    /// elapsed on this sample; roll step boundaries fall every
    /// [`ROLL_TICKS_PER_STEP`] ticks.
    pub fn process_tick(&mut self, tick: Option<u64>, activity: &mut impl FnMut(StepActivity)) {
        if !self.playing {
            return;
        }

        self.release_finished(activity);

        if let Some(tick) = tick
            && tick % ROLL_TICKS_PER_STEP == 0
        {
            for (track, step) in self.step.iter().enumerate() {
                activity(StepActivity::Step { track, step: *step });
            }
            self.start_due_notes(activity);
            for (step, track) in self.step.iter_mut().zip(self.tracks.iter()) {
                *step = (*step + 1) % track.steps.max(1) as usize;
            }
        }
        self.sample = self.sample.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::PPQ;
    use crate::command::NoteEvent;

    fn single(note: NoteEvent) -> TrackNotes {
        TrackNotes::from_notes(4, &[note])
    }

    /// Runs the sequencer sample by sample, emitting master ticks at
    /// 48 kHz / 120 BPM / PPQ.
    struct Harness {
        sequencer: Sequencer,
        samples_to_tick: usize,
        tick: u64,
        starts: Vec<(i16, u8)>,
        ends: Vec<i16>,
    }

    impl Harness {
        fn new() -> Self {
            let mut sequencer = Sequencer::new(48_000.0);
            sequencer.set_playing(true);
            Self {
                sequencer,
                samples_to_tick: 0,
                tick: 0,
                starts: Vec::new(),
                ends: Vec::new(),
            }
        }

        fn run(&mut self, samples: usize) {
            // 48 kHz at 120 BPM: 250 samples per PPQ tick.
            let samples_per_tick = (48_000 * 60) / (120 * PPQ) as usize;
            for _ in 0..samples {
                let tick = if self.samples_to_tick == 0 {
                    let tick = self.tick;
                    self.tick += 1;
                    self.samples_to_tick = samples_per_tick;
                    Some(tick)
                } else {
                    None
                };
                self.samples_to_tick -= 1;
                let starts = &mut self.starts;
                let ends = &mut self.ends;
                self.sequencer
                    .process_tick(tick, &mut |activity| match activity {
                        StepActivity::Onset {
                            degree, velocity, ..
                        } => starts.push((degree, velocity)),
                        StepActivity::Release { degree, .. } => ends.push(degree),
                        StepActivity::Step { .. } => {}
                    });
            }
        }
    }

    #[test]
    fn restart_releases_and_returns_to_step_zero() {
        let mut harness = Harness::new();
        let notes = [NoteEvent::new(0, 4, 3, 100), NoteEvent::new(2, 1, 9, 100)];
        harness
            .sequencer
            .set_track(0, TrackNotes::from_notes(8, &notes));
        harness.run(6000 * 2 + 10); // into step 2
        let mut released = Vec::new();
        harness.sequencer.restart(&mut |activity| {
            if let StepActivity::Release { degree, .. } = activity {
                released.push(degree);
            }
        });
        assert_eq!(released, vec![3, 9]);
        // The next boundary plays step 0 again.
        let mut started = Vec::new();
        harness.sequencer.process_tick(Some(0), &mut |activity| {
            if let StepActivity::Onset { degree, .. } = activity {
                started.push(degree);
            }
        });
        assert_eq!(started, vec![3]);
    }

    #[test]
    fn short_note_starts_and_releases() {
        let mut harness = Harness::new();
        harness
            .sequencer
            .set_track(0, single(NoteEvent::new(0, 1, 5, 100)));
        // 120 BPM, 16th-note roll step => 6000 samples per step.
        harness.run(7000);
        assert_eq!(harness.starts, vec![(5, 100)]);
        assert_eq!(harness.ends, vec![5]);
    }

    #[test]
    fn long_note_sustains_past_later_steps() {
        let mut harness = Harness::new();
        harness
            .sequencer
            .set_track(0, single(NoteEvent::new(0, 4, 7, 90)));
        harness.run(6000);
        assert_eq!(harness.starts, vec![(7, 90)]);
        assert_eq!(harness.ends, Vec::<i16>::new());
        // Released at the start of step 4, 24000 samples in.
        harness.run(18_001);
        assert_eq!(harness.ends, vec![7]);
    }

    #[test]
    fn chords_on_one_step_are_polyphonic() {
        let mut harness = Harness::new();
        let notes = [
            NoteEvent::new(0, 2, 0, 100),
            NoteEvent::new(0, 2, 4, 100),
            NoteEvent::new(0, 2, 7, 100),
        ];
        harness
            .sequencer
            .set_track(0, TrackNotes::from_notes(4, &notes));
        harness.run(100);
        assert_eq!(harness.starts.len(), 3);
    }

    #[test]
    fn tracks_are_independent() {
        let mut harness = Harness::new();
        harness
            .sequencer
            .set_track(0, single(NoteEvent::new(0, 1, 0, 100)));
        harness
            .sequencer
            .set_track(1, single(NoteEvent::new(2, 1, 12, 100)));
        harness.run(13_000);
        assert_eq!(harness.starts, vec![(0, 100), (12, 100)]);
    }

    #[test]
    fn overlapping_notes_on_one_track_release_independently() {
        let mut harness = Harness::new();
        let notes = [NoteEvent::new(0, 4, 0, 100), NoteEvent::new(2, 1, 7, 100)];
        harness
            .sequencer
            .set_track(0, TrackNotes::from_notes(8, &notes));
        harness.run(30_000);
        assert_eq!(harness.starts, vec![(0, 100), (7, 100)]);
        // The short note ends at step 3; the long one at step 4.
        assert_eq!(harness.ends, vec![7, 0]);
    }
}
