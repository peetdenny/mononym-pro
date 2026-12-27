//! Sample-accurate multi-track step sequencer for the piano rolls. It counts
//! 16th-note steps from the master clock's PPQ ticks; the audio callback is
//! the clock.
//!
//! Each track is a list of notes with a start step and a length. A note
//! becomes due when its start step is reached and is released when its length
//! runs out, so notes can sustain past later steps and overlap each other.
//! Activity is delivered through a callback, so chords of any size work
//! without allocating.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::clock::{BAR_TICKS, ROLL_TICKS_PER_STEP};
use crate::command::{MAX_CLIPS, MAX_STEPS, MAX_TRACKS, TrackNotes};
use crate::note_take::ClipPlace;
use crate::rhythm::Queued;

/// The step a stopped roll reports: none.
pub const NO_ROLL_STEP: usize = usize::MAX;

/// What each roll is playing and what it does on the next bar, published by
/// the audio thread for the UI.
pub struct RollShared {
    slots: [AtomicU32; MAX_TRACKS],
}

/// One roll's entry in [`RollShared`], decoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RollView {
    /// The clip slot playing; `None` when the roll is silent.
    pub playing: Option<u8>,
    pub queued: Option<Queued>,
    /// On a chord lane: an edit to the playing clip is waiting for the next
    /// chord, so the lane still plays the clip as it was.
    pub edit_waiting: bool,
}

impl RollView {
    fn encode(self) -> u32 {
        let playing = self.playing.map_or(0xFF, |slot| slot as u32);
        let queued = match self.queued {
            None => 0xFF,
            Some(Queued::Stop) => 0xFE,
            Some(Queued::Clip(slot)) => slot as u32,
        };
        playing | queued << 8 | u32::from(self.edit_waiting) << 16
    }

    fn decode(value: u32) -> Self {
        let playing = (value & 0xFF) as u8;
        let queued = (value >> 8 & 0xFF) as u8;
        Self {
            playing: (playing != 0xFF).then_some(playing),
            queued: match queued {
                0xFF => None,
                0xFE => Some(Queued::Stop),
                slot => Some(Queued::Clip(slot)),
            },
            edit_waiting: value >> 16 & 1 != 0,
        }
    }
}

impl Default for RollShared {
    fn default() -> Self {
        let none = RollView::default().encode();
        Self {
            slots: std::array::from_fn(|_| AtomicU32::new(none)),
        }
    }
}

impl RollShared {
    pub fn roll(&self, track: usize) -> RollView {
        self.slots
            .get(track)
            .map(|slot| RollView::decode(slot.load(Ordering::Relaxed)))
            .unwrap_or_default()
    }
}

const MAX_SOUNDING: usize = MAX_TRACKS * MAX_STEPS;

/// Copies a clip in place, as a plain memory copy, so the audio thread
/// never builds a large [`TrackNotes`] on its stack.
fn copy_notes(into: &mut TrackNotes, from: &TrackNotes) {
    std::slice::from_mut(into).copy_from_slice(std::slice::from_ref(from));
}

/// The steps where a chord clip's chords start. Its notes are in order.
fn chord_starts(notes: &TrackNotes) -> impl Iterator<Item = usize> + '_ {
    let mut last = None;
    notes.iter().filter_map(move |note| {
        let start = note.start as usize;
        (last.replace(start) != Some(start)).then_some(start)
    })
}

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
    /// The notes each roll is playing now (empty while it's stopped).
    /// Boxed and preallocated: each [`TrackNotes`] is large.
    tracks: Box<[TrackNotes]>,
    /// Each roll's clip bank, preallocated: roll `t`, slot `s` is at
    /// `t * MAX_CLIPS + s`, and holds a clip only where `filled` says so.
    clips: Box<[TrackNotes]>,
    filled: [[bool; MAX_CLIPS]; MAX_TRACKS],
    playing_clip: [Option<u8>; MAX_TRACKS],
    queued: [Option<Queued>; MAX_TRACKS],
    /// Chord lanes: edits to the playing clip wait for the next chord.
    chord_lane: [bool; MAX_TRACKS],
    /// The playing clip has an edit in the bank that isn't playing yet.
    edit_waiting: [bool; MAX_TRACKS],
    shared: Arc<RollShared>,
    /// The step each roll plays next.
    step: [usize; MAX_TRACKS],
    /// The step each roll is on.
    current: [usize; MAX_TRACKS],
    /// Ticks since the last step boundary; `None` before the first.
    into_step: Option<u64>,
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
            tracks: vec![TrackNotes::empty(16); MAX_TRACKS].into_boxed_slice(),
            clips: vec![TrackNotes::empty(16); MAX_TRACKS * MAX_CLIPS].into_boxed_slice(),
            filled: [[false; MAX_CLIPS]; MAX_TRACKS],
            playing_clip: [None; MAX_TRACKS],
            queued: [None; MAX_TRACKS],
            chord_lane: [false; MAX_TRACKS],
            edit_waiting: [false; MAX_TRACKS],
            shared: Arc::new(RollShared::default()),
            step: [0; MAX_TRACKS],
            current: [0; MAX_TRACKS],
            into_step: None,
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

    /// Where a roll's clip is: playing, about to start on the next bar, or
    /// neither. `clock_tick` is the next master tick.
    pub fn place(&self, track: usize, slot: u8, clock_tick: u64) -> ClipPlace {
        if !self.playing || track >= MAX_TRACKS {
            return ClipPlace::Silent;
        }
        match (self.playing_clip[track], self.into_step) {
            (Some(playing), Some(into_step)) if playing == slot => ClipPlace::At {
                ticks: self.current[track] as u64 * ROLL_TICKS_PER_STEP + into_step,
                steps: self.tracks[track].steps,
            },
            // Play was pressed and the first tick hasn't come.
            (Some(playing), None) if playing == slot => ClipPlace::Starting { ticks: 0 },
            _ if self.queued[track] == Some(Queued::Clip(slot)) => ClipPlace::starting(clock_tick),
            _ => ClipPlace::Silent,
        }
    }

    /// Sets the notes a roll plays now, copying them into storage the
    /// sequencer already owns (no allocation).
    pub fn set_track(&mut self, track: usize, notes: &TrackNotes) {
        if track < MAX_TRACKS {
            copy_notes(&mut self.tracks[track], notes);
            if self.step[track] >= notes.steps as usize {
                self.step[track] = 0;
            }
        }
    }

    pub fn shared(&self) -> Arc<RollShared> {
        Arc::clone(&self.shared)
    }

    fn publish(&self, track: usize) {
        if let Some(slot) = self.shared.slots.get(track) {
            let view = RollView {
                playing: self.playing_clip[track],
                queued: self.queued[track],
                edit_waiting: self.edit_waiting[track],
            };
            slot.store(view.encode(), Ordering::Relaxed);
        }
    }

    /// Stores a clip in a roll's slot, or empties it. Editing the playing
    /// clip is heard from the next time its steps come round; any other
    /// clip is silent until launched. Emptying the playing slot stops the
    /// roll on the next bar (at once while stopped).
    pub fn set_clip(&mut self, track: usize, slot: usize, notes: Option<&TrackNotes>) {
        if track >= MAX_TRACKS || slot >= MAX_CLIPS {
            return;
        }
        self.filled[track][slot] = notes.is_some();
        if let Some(notes) = notes {
            copy_notes(&mut self.clips[track * MAX_CLIPS + slot], notes);
        }
        if self.playing_clip[track] == Some(slot as u8) {
            match notes {
                Some(_) if self.chord_lane[track] && self.playing => {
                    self.edit_waiting[track] = true;
                    self.publish(track);
                }
                Some(notes) => self.set_track(track, notes),
                None => self.stop(track),
            }
        }
        if self.queued[track] == Some(Queued::Clip(slot as u8)) && notes.is_none() {
            self.queued[track] = None;
            self.publish(track);
        }
    }

    /// Makes a lane play chords: edits to its playing clip wait for the
    /// next chord instead of landing mid-chord.
    pub fn set_chord_lane(&mut self, track: usize, chords: bool) {
        if let Some(lane) = self.chord_lane.get_mut(track) {
            *lane = chords;
        }
    }

    /// Swaps in a waiting edit if a chord starts on this step. The clip
    /// carries on from the same place in the list of chords, or from the
    /// start if that place is gone.
    fn land_edit(&mut self, track: usize) {
        if !self.edit_waiting[track] {
            return;
        }
        let Some(slot) = self.playing_clip[track] else {
            return;
        };
        let step = self.step[track];
        let Some(place) = chord_starts(&self.tracks[track]).position(|start| start == step) else {
            return;
        };
        let clip = &self.clips[track * MAX_CLIPS + slot as usize];
        copy_notes(&mut self.tracks[track], clip);
        self.step[track] = chord_starts(clip).nth(place).unwrap_or(0);
        self.edit_waiting[track] = false;
        self.publish(track);
    }

    /// Starts a roll's clip from its step 0 on the next bar, or at once
    /// while stopped. An empty slot is ignored.
    pub fn launch(&mut self, track: usize, slot: usize) {
        if track >= MAX_TRACKS || slot >= MAX_CLIPS || !self.filled[track][slot] {
            return;
        }
        self.queued[track] = Some(Queued::Clip(slot as u8));
        if !self.playing {
            self.apply_queued(track, &mut |_| {});
        }
        self.publish(track);
    }

    /// Silences a roll from the next bar, or at once while stopped.
    pub fn stop(&mut self, track: usize) {
        if track >= MAX_TRACKS {
            return;
        }
        self.queued[track] = Some(Queued::Stop);
        if !self.playing {
            self.apply_queued(track, &mut |_| {});
        }
        self.publish(track);
    }

    pub fn stop_all(&mut self) {
        for track in 0..MAX_TRACKS {
            self.stop(track);
        }
    }

    /// Roll i plays clip `picks[i]` from the next bar, or stops for `None`
    /// (or an empty slot).
    pub fn launch_scene(&mut self, picks: [Option<u8>; MAX_TRACKS]) {
        for (track, pick) in picks.into_iter().enumerate() {
            match pick.filter(|slot| {
                self.filled[track]
                    .get(*slot as usize)
                    .is_some_and(|filled| *filled)
            }) {
                Some(slot) => self.launch(track, slot as usize),
                None => self.stop(track),
            }
        }
    }

    /// Applies a roll's queued launch or stop: its sounding notes are
    /// released and the new clip starts at step 0.
    fn apply_queued(&mut self, track: usize, activity: &mut impl FnMut(StepActivity)) {
        let Some(queued) = self.queued[track].take() else {
            return;
        };
        self.release_track(track, activity);
        self.edit_waiting[track] = false;
        let next = match queued {
            Queued::Clip(slot) if self.filled[track][slot as usize] => Some(slot),
            _ => None,
        };
        match next {
            Some(slot) => {
                self.playing_clip[track] = Some(slot);
                let (tracks, clips) = (&mut self.tracks, &self.clips);
                copy_notes(
                    &mut tracks[track],
                    &clips[track * MAX_CLIPS + slot as usize],
                );
            }
            None => {
                self.playing_clip[track] = None;
                self.tracks[track].steps = 16;
                self.tracks[track].count = 0;
            }
        }
        self.step[track] = 0;
        self.publish(track);
    }

    fn apply_all_queued(&mut self, activity: &mut impl FnMut(StepActivity)) {
        for track in 0..MAX_TRACKS {
            self.apply_queued(track, activity);
        }
    }

    /// Lands every waiting edit now, for a restart from step 0.
    fn apply_waiting_edits(&mut self) {
        for track in 0..MAX_TRACKS {
            if std::mem::take(&mut self.edit_waiting[track])
                && let Some(slot) = self.playing_clip[track]
            {
                let clip = &self.clips[track * MAX_CLIPS + slot as usize];
                copy_notes(&mut self.tracks[track], clip);
                self.publish(track);
            }
        }
    }

    fn release_track(&mut self, track: usize, activity: &mut impl FnMut(StepActivity)) {
        for sounding in &mut self.sounding {
            if let Some(active) = sounding
                && active.track as usize == track
            {
                activity(StepActivity::Release {
                    track,
                    degree: active.degree,
                });
                *sounding = None;
            }
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        let before = self.samples_per_step;
        self.bpm = bpm.clamp(20.0, 400.0);
        self.update_step_duration();
        // Held notes keep their length in steps, so a long chord still
        // reaches the next one.
        let stretch = self.samples_per_step / before;
        for sounding in self.sounding.iter_mut().flatten() {
            let left = sounding.ends_at.saturating_sub(self.sample) as f64;
            sounding.ends_at = self.sample.saturating_add((left * stretch) as u64);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn set_playing(&mut self, playing: bool) {
        if playing != self.playing {
            // Queued launches land when the transport starts or stops; the
            // engine releases sounding notes itself on Stop.
            self.sounding = [None; MAX_SOUNDING];
            self.apply_all_queued(&mut |_| {});
            self.apply_waiting_edits();
        }
        if playing && !self.playing {
            self.step = [0; MAX_TRACKS];
            self.into_step = None;
            self.sounding = [None; MAX_SOUNDING];
            self.sample = 0;
        }
        self.playing = playing;
    }

    /// Starts every roll again from step 0, releasing anything still
    /// sounding (used by Reset, which restarts the rolls with the Rhythm
    /// tracks).
    pub fn restart(&mut self, activity: &mut impl FnMut(StepActivity)) {
        self.apply_all_queued(activity);
        self.apply_waiting_edits();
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
            if tick % BAR_TICKS as u64 == 0 {
                self.apply_all_queued(activity);
            }
            for track in 0..MAX_TRACKS {
                self.land_edit(track);
            }
            for (track, step) in self.step.iter().enumerate() {
                let step = if self.playing_clip[track].is_some() {
                    *step
                } else {
                    NO_ROLL_STEP
                };
                activity(StepActivity::Step { track, step });
            }
            self.start_due_notes(activity);
            self.current = self.step;
            self.into_step = Some(0);
            for (step, track) in self.step.iter_mut().zip(self.tracks.iter()) {
                *step = (*step + 1) % track.steps.max(1) as usize;
            }
        } else if tick.is_some()
            && let Some(into_step) = &mut self.into_step
        {
            *into_step += 1;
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
            .set_track(0, &TrackNotes::from_notes(8, &notes));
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
            .set_track(0, &single(NoteEvent::new(0, 1, 5, 100)));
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
            .set_track(0, &single(NoteEvent::new(0, 4, 7, 90)));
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
            .set_track(0, &TrackNotes::from_notes(4, &notes));
        harness.run(100);
        assert_eq!(harness.starts.len(), 3);
    }

    #[test]
    fn tracks_are_independent() {
        let mut harness = Harness::new();
        harness
            .sequencer
            .set_track(0, &single(NoteEvent::new(0, 1, 0, 100)));
        harness
            .sequencer
            .set_track(1, &single(NoteEvent::new(2, 1, 12, 100)));
        harness.run(13_000);
        assert_eq!(harness.starts, vec![(0, 100), (12, 100)]);
    }

    #[test]
    fn overlapping_notes_on_one_track_release_independently() {
        let mut harness = Harness::new();
        let notes = [NoteEvent::new(0, 4, 0, 100), NoteEvent::new(2, 1, 7, 100)];
        harness
            .sequencer
            .set_track(0, &TrackNotes::from_notes(8, &notes));
        harness.run(30_000);
        assert_eq!(harness.starts, vec![(0, 100), (7, 100)]);
        // The short note ends at step 3; the long one at step 4.
        assert_eq!(harness.ends, vec![7, 0]);
    }

    /// The bug Peet's son found: a 16-step roll filled with 12-note chords
    /// played five or so chords, then only the lowest notes.
    #[test]
    fn a_roll_full_of_dense_chords_plays_every_note() {
        let mut harness = Harness::new();
        let notes: Vec<NoteEvent> = (0..16)
            .flat_map(|step| (0..12).map(move |degree| NoteEvent::new(step, 1, degree, 100)))
            .collect();
        harness
            .sequencer
            .set_track(0, &TrackNotes::from_notes(16, &notes));
        for step in 0..16 {
            harness.starts.clear();
            harness.run(6000);
            assert_eq!(harness.starts.len(), 12, "step {step} dropped notes");
        }
    }

    /// 120 BPM at 48 kHz: 6000 samples a step, 96 000 a bar.
    const STEP: usize = 6000;
    const BAR: usize = 16 * STEP;

    fn clip(degree: i16) -> TrackNotes {
        TrackNotes::from_notes(4, &[NoteEvent::new(0, 1, degree, 100)])
    }

    #[test]
    fn a_roll_clip_launched_while_playing_starts_on_the_next_bar() {
        let mut harness = Harness::new();
        harness.sequencer.set_clip(0, 0, Some(&clip(1)));
        harness.sequencer.set_clip(0, 1, Some(&clip(2)));
        harness.sequencer.set_playing(false);
        harness.sequencer.launch(0, 0);
        harness.sequencer.set_playing(true);
        harness.run(5 * STEP + 10);
        harness.sequencer.launch(0, 1);
        assert_eq!(
            harness.sequencer.shared().roll(0),
            RollView {
                playing: Some(0),
                queued: Some(Queued::Clip(1)),
                edit_waiting: false,
            }
        );
        harness.starts.clear();
        // Clip 0 (4 steps) loops on at steps 8 and 12 of the bar.
        harness.run(BAR - 5 * STEP - 20);
        assert_eq!(harness.starts, vec![(1, 100), (1, 100)]);
        harness.starts.clear();
        harness.run(20);
        assert_eq!(harness.starts, vec![(2, 100)], "clip 1 starts on the bar");
        assert_eq!(harness.sequencer.shared().roll(0).playing, Some(1));
    }

    #[test]
    fn stopping_a_roll_releases_its_notes_on_the_bar() {
        let mut harness = Harness::new();
        let long = TrackNotes::from_notes(32, &[NoteEvent::new(0, 32, 4, 100)]);
        harness.sequencer.set_clip(0, 0, Some(&long));
        harness.sequencer.set_playing(false);
        harness.sequencer.launch(0, 0);
        harness.sequencer.set_playing(true);
        harness.run(STEP);
        harness.sequencer.stop(0);
        harness.run(BAR - STEP - 10);
        assert!(harness.ends.is_empty(), "held until the bar");
        harness.run(20);
        assert_eq!(harness.ends, vec![4]);
        harness.starts.clear();
        harness.run(2 * BAR);
        assert!(harness.starts.is_empty(), "silent once stopped");
    }

    #[test]
    fn editing_a_roll_clip_that_isnt_playing_is_silent() {
        let mut harness = Harness::new();
        harness.sequencer.set_clip(0, 0, Some(&clip(1)));
        harness.sequencer.set_playing(false);
        harness.sequencer.launch(0, 0);
        harness.sequencer.set_playing(true);
        harness.sequencer.set_clip(0, 3, Some(&clip(9)));
        harness.run(2 * BAR);
        assert!(harness.starts.iter().all(|(degree, _)| *degree == 1));
        // Editing the playing clip is heard from its next loop.
        harness.starts.clear();
        harness.sequencer.set_clip(0, 0, Some(&clip(5)));
        harness.run(4 * STEP);
        assert_eq!(harness.starts, vec![(5, 100)]);
    }

    #[test]
    fn launching_while_stopped_applies_at_once_and_reset_applies_queued() {
        let mut sequencer = Sequencer::new(48_000.0);
        sequencer.set_clip(2, 5, Some(&clip(1)));
        sequencer.launch(2, 5);
        assert_eq!(sequencer.shared().roll(2).playing, Some(5));
        sequencer.set_clip(2, 6, Some(&clip(2)));
        sequencer.set_playing(true);
        sequencer.launch(2, 6);
        assert_eq!(sequencer.shared().roll(2).queued, Some(Queued::Clip(6)));
        sequencer.restart(&mut |_| {});
        assert_eq!(
            sequencer.shared().roll(2),
            RollView {
                playing: Some(6),
                ..RollView::default()
            }
        );
        // An empty slot can't be launched; a scene with it stops the roll.
        sequencer.launch(2, 7);
        assert_eq!(sequencer.shared().roll(2).queued, None);
        let mut picks = [None; MAX_TRACKS];
        picks[2] = Some(7);
        sequencer.launch_scene(picks);
        assert_eq!(sequencer.shared().roll(2).queued, Some(Queued::Stop));
    }

    #[test]
    fn roll_views_round_trip() {
        for view in [
            RollView::default(),
            RollView {
                playing: Some(7),
                queued: Some(Queued::Stop),
                edit_waiting: true,
            },
            RollView {
                playing: None,
                queued: Some(Queued::Clip(3)),
                ..RollView::default()
            },
        ] {
            assert_eq!(RollView::decode(view.encode()), view);
        }
    }

    /// Chords of `beats` each, one note a chord: degrees 0, 1, 2...
    fn chords(first: i16, beats: &[usize]) -> TrackNotes {
        let mut start = 0;
        let notes: Vec<NoteEvent> = beats
            .iter()
            .enumerate()
            .map(|(index, beats)| {
                let note = NoteEvent::new(start, beats * 4, first + index as i16, 100);
                start += beats * 4;
                note
            })
            .collect();
        TrackNotes::from_notes(start, &notes)
    }

    fn chord_harness(clip: &TrackNotes) -> Harness {
        let mut harness = Harness::new();
        harness.sequencer.set_playing(false);
        harness.sequencer.set_chord_lane(0, true);
        harness.sequencer.set_clip(0, 0, Some(clip));
        harness.sequencer.launch(0, 0);
        harness.sequencer.set_playing(true);
        harness
    }

    fn degrees(harness: &Harness) -> Vec<i16> {
        harness.starts.iter().map(|(degree, _)| *degree).collect()
    }

    #[test]
    fn a_chord_edit_lands_on_the_next_chord_and_keeps_its_place() {
        let mut harness = chord_harness(&chords(0, &[4, 4, 4, 4]));
        harness.run(STEP * 6);
        // Mid-way through chord 0, every chord gets shorter.
        harness
            .sequencer
            .set_clip(0, 0, Some(&chords(10, &[2, 2, 2, 2])));
        assert!(harness.sequencer.shared().roll(0).edit_waiting);
        harness.run(BAR - STEP * 6 - 10);
        assert_eq!(degrees(&harness), [0], "chord 0 finishes first");
        assert!(harness.ends.is_empty());
        harness.run(BAR);
        assert_eq!(degrees(&harness), [0, 11, 12], "then chords 1 and 2");
        assert!(!harness.sequencer.shared().roll(0).edit_waiting);
    }

    #[test]
    fn a_chord_edit_starts_again_if_its_place_is_gone() {
        let mut harness = chord_harness(&chords(0, &[4, 4, 4, 4]));
        harness.run(BAR * 2 + 10);
        harness.sequencer.set_clip(0, 0, Some(&chords(10, &[4, 4])));
        harness.run(BAR * 2);
        assert_eq!(degrees(&harness), [0, 1, 2, 10, 11]);
    }

    #[test]
    fn a_chord_edit_is_heard_from_the_start_after_reset() {
        let mut harness = chord_harness(&chords(0, &[4, 4]));
        harness.run(STEP);
        harness.sequencer.set_clip(0, 0, Some(&chords(10, &[4, 4])));
        harness.sequencer.restart(&mut |_| {});
        assert!(!harness.sequencer.shared().roll(0).edit_waiting);
        harness.starts.clear();
        harness.run(BAR);
        assert!(degrees(&harness).starts_with(&[10]));
    }

    #[test]
    fn a_chord_clip_plays_past_64_steps() {
        let mut harness = chord_harness(&chords(0, &[16, 16, 4]));
        harness.run(BAR * 9 + 10);
        assert_eq!(degrees(&harness), [0, 1, 2, 0]);
    }

    #[test]
    fn a_held_chord_still_reaches_the_next_one_after_a_tempo_change() {
        let mut harness = chord_harness(&chords(0, &[4, 4]));
        harness.run(STEP * 8);
        harness.sequencer.set_tempo(60.0);
        // Half a bar is left, now at half speed: 16 of the old steps.
        for _ in 0..STEP * 16 - 10 {
            harness.sequencer.process_tick(None, &mut |activity| {
                assert!(!matches!(activity, StepActivity::Release { .. }));
            });
        }
        let mut released = 0;
        for _ in 0..20 {
            harness.sequencer.process_tick(None, &mut |activity| {
                released += usize::from(matches!(activity, StepActivity::Release { .. }));
            });
        }
        assert_eq!(released, 1);
    }
}
