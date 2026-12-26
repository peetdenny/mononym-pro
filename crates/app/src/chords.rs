//! Chord tracks: their state, how a sequence becomes notes for the engine,
//! and the Chords view.

use std::sync::mpsc::{Receiver, channel};

use mononym_core::chord::{
    CHORD_BEATS, Chord, ChordKind, Extra, FAMILY, KINDS, MAX_CHORDS, PRESETS, ROOTS, VoicedNote,
    pitch, sequence_beats, sequence_names, voice,
};
use mononym_engine::{ClipSound, HoldLoop, PadSound, analyse, pad_degree, render_clip};

use super::*;
use crate::sequences::Sequence;

/// 16th steps in a beat.
const STEPS_PER_BEAT: usize = 4;
/// A click waits this long before a sequence plays, in case it's the first
/// half of a double-click.
const LISTEN_DELAY: Duration = Duration::from_millis(300);
/// Long enough for an edit to reach the audio thread and be reported back.
const EDIT_REPORT_TIME: Duration = Duration::from_millis(150);

fn sound_id(sound: PadSound) -> String {
    sound.label().to_lowercase()
}

fn sound_from_id(id: &str) -> PadSound {
    PadSound::ALL
        .into_iter()
        .find(|sound| sound_id(*sound) == id)
        .unwrap_or_default()
}

/// One arranged chord as notes for the engine, starting at step `start`.
fn chord_notes(
    chord: &Chord,
    voiced: Vec<VoicedNote>,
    start: usize,
    tuning: &TuningSystem,
) -> Vec<NoteEvent> {
    let length = usize::from(chord.beats) * STEPS_PER_BEAT;
    // Bigger chords play each note softer, so they aren't louder.
    let gain = (4.0 / voiced.len().max(4) as f32).sqrt();
    let velocity = (gain * f32::from(mononym_engine::MAX_VELOCITY)) as u8;
    voiced
        .into_iter()
        .map(|note| {
            let degree = pad_degree(pitch(tuning, chord, note));
            NoteEvent::new(start, length, degree, velocity)
        })
        .collect()
}

/// A sequence arranged and tuned, as the notes the engine plays.
fn engine_notes(chords: &[Chord], tuning: &TuningSystem) -> TrackNotes {
    let mut notes = Vec::new();
    let mut start = 0;
    for (chord, voiced) in chords.iter().zip(voice(chords)) {
        notes.extend(chord_notes(chord, voiced, start, tuning));
        start += usize::from(chord.beats) * STEPS_PER_BEAT;
    }
    TrackNotes::from_notes(start, &notes)
}

/// Which chord of a sequence is playing at `step`, and how far through it
/// (0 to 1).
fn chord_at(chords: &[Chord], step: usize) -> Option<(usize, f32)> {
    let mut start = 0;
    for (index, chord) in chords.iter().enumerate() {
        let length = usize::from(chord.beats) * STEPS_PER_BEAT;
        if step < start + length {
            return Some((index, (step - start + 1) as f32 / length as f32));
        }
        start += length;
    }
    None
}

fn length_label(beats: u32) -> String {
    match beats {
        2 => "½ bar".to_string(),
        4 => "1 bar".to_string(),
        beats if beats % 4 == 0 => format!("{} bars", beats / 4),
        beats => format!("{}½ bars", beats / 4),
    }
}

#[derive(Clone)]
pub struct ChordTrackState {
    pub name: String,
    pub colour: usize,
    /// The sound, unless `sampled`. Both are kept, so switching back and
    /// forth loses neither.
    pub sound: PadSound,
    pub sampled: bool,
    pub sample: Option<String>,
    /// The pitch the sample was recorded at: a MIDI note, and how many cents
    /// it's off by.
    pub root_note: u8,
    pub root_cents: f32,
    /// Repeats the sample's middle for as long as a chord lasts.
    pub hold: bool,
    /// The part of a sample to repeat, with the audio it was worked out for.
    hold_loop: Option<(Arc<Vec<f32>>, Option<HoldLoop>)>,
    /// The track's sequences; the view shows `selected`.
    pub clips: [Option<Vec<Chord>>; MAX_CLIPS],
    pub clip_names: [Option<String>; MAX_CLIPS],
    pub selected: usize,
    /// The chord of that clip the editor shows.
    pub selected_chord: usize,
    /// The slot last launched: playing, or starting on the next bar.
    pub launched: Option<usize>,
    /// Entry n is this track's choice in scene n: a clip slot, or `None`.
    pub scene_clips: [Option<usize>; MAX_CLIPS],
    pub level: f32,
    pub muted: bool,
    pub soloed: bool,
    /// The sequence still sounding while an edit to it waits for the next
    /// chord, and when the edit was made.
    heard: Option<(Vec<Chord>, Instant)>,
}

impl ChordTrackState {
    pub fn from_project(track: &project::ChordTrack) -> Self {
        let clip = |slot: usize| track.clips.get(slot).and_then(Option::as_ref);
        Self {
            name: track.name.clone(),
            colour: track.colour,
            sound: sound_from_id(&track.sound),
            sampled: track.sound == SAMPLE_VOICE_ID,
            sample: track.sample.clone(),
            root_note: track.root_note,
            root_cents: track.root_cents,
            hold: track.hold,
            hold_loop: None,
            clips: std::array::from_fn(|slot| clip(slot).map(|clip| clip.chords.clone())),
            clip_names: std::array::from_fn(|slot| clip(slot).and_then(|clip| clip.name.clone())),
            selected: track.playing.unwrap_or(0),
            selected_chord: 0,
            launched: track.playing,
            scene_clips: std::array::from_fn(|scene| {
                track.scene_clips.get(scene).copied().flatten()
            }),
            level: track.level,
            muted: track.muted,
            soloed: track.soloed,
            heard: None,
        }
    }

    pub fn to_project(&self) -> project::ChordTrack {
        project::ChordTrack {
            name: self.name.clone(),
            colour: self.colour,
            sound: if self.sampled {
                SAMPLE_VOICE_ID.to_string()
            } else {
                sound_id(self.sound)
            },
            sample: self.sample.clone(),
            root_note: self.root_note,
            root_cents: self.root_cents,
            hold: self.hold,
            clips: self
                .clips
                .iter()
                .zip(&self.clip_names)
                .map(|(chords, name)| {
                    chords.as_ref().map(|chords| project::ChordClip {
                        name: name.clone(),
                        chords: chords.clone(),
                    })
                })
                .collect(),
            playing: self.launched,
            scene_clips: self.scene_clips.to_vec(),
            level: self.level,
            muted: self.muted,
            soloed: self.soloed,
        }
    }

    /// The sample's root as an exact pitch.
    fn root(&self) -> Cents {
        Cents::from_midi_note(f64::from(self.root_note) + f64::from(self.root_cents) / 100.0)
    }

    /// Sets the root to a pitch: the nearest note and the cents left over.
    fn set_root(&mut self, pitch: Cents) {
        let (low, high) = project::ROOT_NOTE_RANGE.into_inner();
        let note = pitch
            .midi_note()
            .round()
            .clamp(f64::from(low), f64::from(high));
        self.root_note = note as u8;
        let cents = pitch.0 - Cents::from_midi_note(note).0;
        self.root_cents = cents.clamp(-50.0, 50.0).round() as f32;
    }

    /// What the engine plays the track with. A track set to Sample with
    /// none chosen yet stays on its pad, so it doesn't fall silent.
    fn voice(&mut self, registry: &SampleRegistry) -> TrackVoice {
        let Some(name) = self.sample.as_deref().filter(|_| self.sampled) else {
            return TrackVoice::Pad(self.sound);
        };
        let data = registry.get(name).and_then(|entry| entry.data.as_ref());
        TrackVoice::SamplePad {
            id: registry.playable_id(name),
            root: self.root(),
            hold: data.and_then(|data| self.hold_loop(data)),
        }
    }

    /// The same sound for a clip that's only being listened to.
    fn clip_sound(&mut self, registry: &SampleRegistry) -> ClipSound {
        let data = self
            .sample
            .as_deref()
            .filter(|_| self.sampled)
            .and_then(|name| registry.get(name)?.data.as_ref());
        match data {
            Some(data) => ClipSound::Sample {
                data: Arc::clone(data),
                root: self.root(),
                hold: self.hold_loop(data),
            },
            None => ClipSound::Pad(self.sound),
        }
    }

    /// The part of the sample to repeat, if Hold is on. Working it out takes
    /// a moment, so it's kept.
    fn hold_loop(&mut self, data: &SampleData) -> Option<HoldLoop> {
        if !self.hold {
            return None;
        }
        match &self.hold_loop {
            Some((samples, hold)) if Arc::ptr_eq(samples, &data.samples) => *hold,
            _ => {
                let hold = analyse(data).hold;
                self.hold_loop = Some((Arc::clone(&data.samples), hold));
                hold
            }
        }
    }

    pub fn clip_name(&self, slot: usize) -> Option<&str> {
        self.clip_names.get(slot)?.as_deref()
    }

    /// How a clip shows in the grid: its name, or its chords.
    pub fn clip_label(&self, slot: usize) -> String {
        match (self.clip_name(slot), self.clips[slot].as_ref()) {
            (Some(name), _) => name.to_string(),
            (None, Some(chords)) => sequence_names(chords),
            (None, None) => String::new(),
        }
    }

    fn has_clip(&self, slot: usize) -> bool {
        self.clips.get(slot).is_some_and(Option::is_some)
    }

    /// The clip this track plays in `scene`, if that slot holds one.
    pub fn scene_pick(&self, scene: usize) -> Option<usize> {
        (*self.scene_clips.get(scene)?).filter(|slot| self.has_clip(*slot))
    }

    pub fn save_scene(&mut self, scene: usize) {
        let playing = self.launched.filter(|slot| self.has_clip(*slot));
        if let Some(pick) = self.scene_clips.get_mut(scene) {
            *pick = playing;
        }
    }

    pub fn scenes_using(&self, slot: usize) -> Vec<usize> {
        (0..self.scene_clips.len())
            .filter(|scene| self.scene_pick(*scene) == Some(slot))
            .collect()
    }

    /// Empties a slot. Scenes that played it stop this track instead.
    fn delete_clip(&mut self, slot: usize) {
        self.clips[slot] = None;
        self.clip_names[slot] = None;
        if self.launched == Some(slot) {
            self.launched = None;
        }
        for pick in &mut self.scene_clips {
            if *pick == Some(slot) {
                *pick = None;
            }
        }
    }

    pub fn mix(&self) -> RollMix {
        RollMix {
            level: self.level.clamp(0.0, 1.0),
            muted: self.muted,
            soloed: self.soloed,
        }
    }

    /// Changes a slot's chords. A clip goes by the name of the listed
    /// sequence it holds, or by its chords if it isn't one, unless the
    /// person gave it a name of their own.
    fn set_chords(&mut self, slot: usize, chords: Vec<Chord>, choices: &[Sequence]) {
        let own_name = self
            .clip_name(slot)
            .is_some_and(|name| choices.iter().all(|choice| choice.name != name));
        if !own_name {
            self.clip_names[slot] = choices
                .iter()
                .find(|choice| choice.chords == chords)
                .and_then(|choice| project::clean_name(&choice.name));
        }
        self.clips[slot] = Some(chords);
    }

    /// Whether filling a slot would lose chords that exist nowhere else.
    fn holds_own_chords(&self, slot: usize, choices: &[Sequence]) -> bool {
        self.clips[slot]
            .as_ref()
            .is_some_and(|chords| choices.iter().all(|choice| choice.chords != *chords))
    }

    /// A clip's picture for the Perform grid.
    pub fn icon(&self, slot: usize) -> Option<ClipIcon> {
        let chords = self.clips.get(slot)?.as_ref()?;
        let mut start = 0;
        Some(ClipIcon::Chords {
            bars: chords
                .iter()
                .map(|chord| {
                    let bar = (start, u32::from(chord.beats), chord.root);
                    start += u32::from(chord.beats);
                    bar
                })
                .collect(),
            beats: sequence_beats(chords),
            names: sequence_names(chords),
        })
    }
}

/// Something being listened to outside the music.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    /// A sequence, by its place in the list.
    Sequence(usize),
    /// A single chord.
    Chord,
}

pub struct Listening {
    what: Heard,
    /// The rendered sound, while it's still being made.
    rendering: Option<Receiver<Vec<f32>>>,
    /// When it starts while `rendering`, and then when it ends.
    until: Instant,
}

/// What was done in the chord editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChordEdit {
    Set(Chord),
    MoveLeft,
    MoveRight,
    Remove,
}

/// Applies an edit to the chord at `place`. Returns where that chord is now,
/// or `None` if nothing changes.
fn edit_chords(chords: &mut Vec<Chord>, place: usize, edit: ChordEdit) -> Option<usize> {
    match edit {
        ChordEdit::Set(chord) => {
            let slot = chords.get_mut(place).filter(|slot| **slot != chord)?;
            *slot = chord;
            Some(place)
        }
        ChordEdit::MoveLeft if place > 0 && place < chords.len() => {
            chords.swap(place - 1, place);
            Some(place - 1)
        }
        ChordEdit::MoveRight if place + 1 < chords.len() => {
            chords.swap(place, place + 1);
            Some(place + 1)
        }
        // The last chord stays: a clip with none is an empty slot, and
        // that's what deleting the clip is for.
        ChordEdit::Remove if chords.len() > 1 && place < chords.len() => {
            chords.remove(place);
            Some(place.min(chords.len() - 1))
        }
        _ => None,
    }
}

/// The engine lane a chord track plays on. Rolls fill the 8 lanes from the
/// front and chord tracks from the back.
pub fn chord_lane(index: usize) -> usize {
    (MAX_TRACKS - 1).saturating_sub(index)
}

impl MononymApp {
    fn push_chord_clip(&mut self, index: usize, slot: usize) {
        let Some(track) = self.chords.get(index) else {
            return;
        };
        let notes = track.clips[slot]
            .as_ref()
            .map(|chords| engine_notes(chords, &self.tuning.system));
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_roll_clip(chord_lane(index), slot, notes)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Sends every chord clip again, for a new tuning. The playing one is
    /// heard from its next chord.
    pub(super) fn push_chord_clips(&mut self) {
        for index in 0..self.chords.len() {
            for slot in 0..MAX_CLIPS {
                self.push_chord_clip(index, slot);
            }
        }
    }

    pub(super) fn push_chord_voice(&mut self, index: usize) {
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        let voice = track.voice(&self.registry);
        if let Some(engine) = &mut self.engine
            && let Err(err) = engine.set_track_voice(chord_lane(index), voice)
        {
            self.status = Some(engine_error_message(&err));
        }
    }

    /// Gives a chord track a sample and starts playing it, with its root and
    /// Hold set to suit it.
    pub(super) fn set_chord_sample(&mut self, index: usize, name: Option<String>) {
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        track.sampled |= name.is_some();
        let data = name
            .as_deref()
            .and_then(|name| self.registry.get(name)?.data.clone());
        if let Some(data) = data {
            let analysis = analyse(&data);
            track.hold = analysis.steady && analysis.hold.is_some();
            track.hold_loop = Some((Arc::clone(&data.samples), analysis.hold));
            track.set_root(analysis.pitch.unwrap_or(Cents::C4));
            self.status = analysis.pitch.is_none().then(|| {
                "Couldn’t hear a clear note in that sample, so its root is set to C4. If the chords sound out of tune, change Root."
                    .to_string()
            });
        }
        track.sample = name;
        self.push_chord_voice(index);
    }

    /// Sends every chord track's sound and clips, and starts what each one
    /// has launched.
    pub(super) fn push_all_chords(&mut self) {
        for index in 0..self.chords.len() {
            self.chords[index].heard = None;
            self.push_chord_voice(index);
        }
        self.push_chord_clips();
        for index in 0..self.chords.len() {
            let launched = self.chords[index].launched;
            if let Some(engine) = &mut self.engine {
                let result = match launched {
                    Some(slot) => engine.launch_roll_clip(chord_lane(index), slot),
                    None => engine.stop_roll(chord_lane(index)),
                };
                if let Err(err) = result {
                    self.status = Some(engine_error_message(&err));
                }
            }
        }
    }

    /// The clip slot a chord track is playing (as the engine reports it
    /// while playing) and what happens on the next bar.
    pub(super) fn chord_lane_state(&self, index: usize) -> (Option<usize>, Option<Queued>) {
        if self.playing {
            let view = self.roll_state.roll(chord_lane(index));
            return (view.playing.map(usize::from), view.queued);
        }
        (
            self.chords.get(index).and_then(|track| track.launched),
            None,
        )
    }

    /// Where the playing sequence is: the chord, how far through it, and
    /// (step, steps) for the whole sequence. While an edit waits for the
    /// next chord, this follows the sequence that's still sounding.
    pub(super) fn chord_position(&self, index: usize) -> Option<(usize, f32, (usize, usize))> {
        if !self.playing {
            return None;
        }
        let step = self.current_step[chord_lane(index)]?;
        let track = self.chords.get(index)?;
        let (playing, _) = self.chord_lane_state(index);
        let chords = match &track.heard {
            Some((chords, _)) => chords,
            None => track.clips.get(playing?)?.as_ref()?,
        };
        let steps = sequence_beats(chords) as usize * STEPS_PER_BEAT;
        let (chord, through) = chord_at(chords, step)?;
        Some((chord, through, (step, steps)))
    }

    /// Forgets each sequence that has finished sounding since it was
    /// edited. Called once a frame.
    pub(super) fn settle_chord_edits(&mut self) {
        for (index, track) in self.chords.iter_mut().enumerate() {
            let landed = track.heard.as_ref().is_some_and(|(_, edited)| {
                edited.elapsed() > EDIT_REPORT_TIME
                    && !self.roll_state.roll(chord_lane(index)).edit_waiting
            });
            if landed || !self.playing {
                track.heard = None;
            }
        }
    }

    /// Changes a clip's chords. If it's playing, the change is heard from
    /// the next chord. A silent track starts playing a slot that was empty,
    /// so filling one is enough to hear it.
    fn change_clip(&mut self, index: usize, slot: usize, chords: Vec<Chord>) {
        let choices = self.sequences.choices();
        let (playing, _) = self.chord_lane_state(index);
        let sounding = self.playing && playing == Some(slot);
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        if sounding && let Some(before) = track.clips[slot].clone() {
            match &mut track.heard {
                Some((_, edited)) => *edited = Instant::now(),
                None => track.heard = Some((before, Instant::now())),
            }
        }
        let start = track.clips[slot].is_none() && track.launched.is_none();
        track.set_chords(slot, chords, &choices);
        self.push_chord_clip(index, slot);
        if start {
            self.perform(PerformAction::LaunchClip {
                lane: Lane::Chords(index),
                slot,
            });
        }
    }

    /// Fills a slot with a listed sequence.
    fn use_sequence(&mut self, index: usize, slot: usize, place: usize) {
        let choices = self.sequences.choices();
        let (Some(choice), Some(track)) = (choices.get(place), self.chords.get_mut(index)) else {
            return;
        };
        track.selected_chord = 0;
        self.change_clip(index, slot, choice.chords.clone());
    }

    /// Adds a chord to the end of the selected clip, making one if the slot
    /// is empty.
    fn add_chord(&mut self, index: usize, chord: Chord) {
        let track = &mut self.chords[index];
        let slot = track.selected;
        let mut chords = track.clips[slot].clone().unwrap_or_default();
        if chords.len() >= MAX_CHORDS {
            self.status = Some(format!(
                "A clip holds {MAX_CHORDS} chords. Remove one to make room for {}.",
                chord.name()
            ));
            return;
        }
        chords.push(chord);
        track.selected_chord = chords.len() - 1;
        self.change_clip(index, slot, chords);
    }

    pub(super) fn chord_clip_input(&mut self, index: usize, input: ClipInput) {
        let lane = Lane::Chords(index);
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        match input {
            ClipInput::Select(slot) => {
                track.selected = slot;
                track.selected_chord = 0;
            }
            ClipInput::Create(slot) => {
                // A copy of the playing clip, or the first ready-made one.
                let source = track.launched.filter(|playing| track.has_clip(*playing));
                match source {
                    Some(playing) => {
                        let taken: Vec<&str> = track
                            .clip_names
                            .iter()
                            .flatten()
                            .map(String::as_str)
                            .collect();
                        let name = copy_name(track.clip_name(playing), &taken);
                        track.clips[slot] = track.clips[playing].clone();
                        track.clip_names[slot] = name;
                    }
                    None => {
                        let choices = self.sequences.choices();
                        track.set_chords(slot, PRESETS[0].chords.to_vec(), &choices);
                    }
                }
                track.selected = slot;
                self.push_chord_clip(index, slot);
            }
            ClipInput::Rename(slot) => {
                let current = track.clip_name(slot).unwrap_or_default().to_string();
                self.start_rename(RenameTarget::Clip { lane, slot }, current);
            }
            ClipInput::Launch(slot) => {
                track.selected = slot;
                self.perform(PerformAction::LaunchClip { lane, slot });
            }
            ClipInput::Stop => self.perform(PerformAction::StopLane(lane)),
            ClipInput::Delete(slot) => {
                if track.scenes_using(slot).is_empty() {
                    self.delete_lane_clip(lane, slot);
                } else {
                    self.confirm_clip_delete = Some((lane, slot));
                }
            }
        }
    }

    pub(super) fn delete_chord_clip(&mut self, index: usize, slot: usize) {
        if let Some(track) = self.chords.get_mut(index) {
            track.delete_clip(slot);
            self.push_chord_clip(index, slot);
        }
    }

    // ------------------------------------------------------- listening

    /// Plays a listed sequence once through so it can be heard before it's
    /// used, or stops it if it's the one playing.
    fn listen_to_sequence(&mut self, place: usize, chords: &[Chord]) {
        let what = Heard::Sequence(place);
        let again = self
            .listening
            .as_ref()
            .is_some_and(|listening| listening.what == what);
        if again {
            self.stop_listening();
            return;
        }
        let notes = engine_notes(chords, &self.tuning.system);
        self.listen(what, notes, self.bpm, LISTEN_DELAY);
    }

    /// Plays one chord of a sequence, arranged as it is there.
    fn listen_to_chord(&mut self, chords: &[Chord], place: usize) {
        let Some((chord, voiced)) = chords.iter().zip(voice(chords)).nth(place) else {
            return;
        };
        // One bar at a middling tempo, however long the chord lasts.
        let chord = Chord { beats: 4, ..*chord };
        let notes = chord_notes(&chord, voiced, 0, &self.tuning.system);
        let notes = TrackNotes::from_notes(4 * STEPS_PER_BEAT, &notes);
        self.listen(Heard::Chord, notes, 120.0, Duration::ZERO);
    }

    /// Plays something outside the music, replacing whatever was being
    /// listened to. Like a sample audition, it isn't recorded.
    fn listen(&mut self, what: Heard, notes: TrackNotes, bpm: f64, delay: Duration) {
        self.stop_listening();
        let Some(engine) = &self.engine else {
            return;
        };
        let rate = engine.sample_rate() as u32;
        let notes = Box::new(notes);
        let sound = self
            .chords
            .first_mut()
            .map_or(ClipSound::Pad(PadSound::default()), |track| {
                track.clip_sound(&self.registry)
            });
        let (sender, rendering) = channel();
        let ctx = self.egui_ctx.clone();
        // Off the UI thread: a slow twelve bars takes a moment to make.
        let spawned = std::thread::Builder::new()
            .name("mononym-chord-listen".to_string())
            .spawn(move || {
                let _ = sender.send(render_clip(&notes, &sound, bpm, rate));
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.listening = Some(Listening {
                    what,
                    rendering: Some(rendering),
                    until: Instant::now() + delay,
                });
            }
            Err(err) => {
                self.status = Some(format!("Couldn’t play that: {err}. Try again."));
            }
        }
    }

    pub(super) fn stop_listening(&mut self) {
        if let Some(listening) = self.listening.take()
            && listening.rendering.is_none()
            && let Some(engine) = &mut self.engine
        {
            let _ = engine.stop_preview();
        }
    }

    /// Starts a sequence once its sound is ready, and notices when it ends.
    /// Called once a frame.
    pub(super) fn poll_listening(&mut self) {
        if self.view != View::Chords {
            self.stop_listening();
        }
        let Some(listening) = &mut self.listening else {
            return;
        };
        let Some(rendering) = &listening.rendering else {
            if Instant::now() >= listening.until {
                self.listening = None;
            } else {
                self.egui_ctx
                    .request_repaint_after(Duration::from_millis(100));
            }
            return;
        };
        let wait = listening.until.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            self.egui_ctx.request_repaint_after(wait);
            return;
        }
        let samples = match rendering.try_recv() {
            Ok(samples) => samples,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.listening = None;
                return;
            }
        };
        let Some(engine) = &mut self.engine else {
            return;
        };
        let data = Arc::new(SampleData {
            name: "Chords".to_string(),
            samples: Arc::new(samples),
            sample_rate: engine.sample_rate() as u32,
            source: None,
        });
        listening.rendering = None;
        listening.until = Instant::now() + Duration::from_secs_f32(data.seconds());
        // It takes over from any sample audition.
        self.audition = None;
        if let Err(err) = engine.preview(data) {
            self.listening = None;
            self.status = Some(engine_error_message(&err));
        }
    }

    // ------------------------------------------------------------ view

    pub(super) fn chords_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let area = ui.available_rect_before_wrap();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for index in 0..self.chords.len() {
                    self.chord_controls(ui, index);
                    if self.chords[index].sampled {
                        ui.add_space(4.0);
                        self.chord_sample_controls(ui, index);
                    }
                    ui.add_space(8.0);
                    self.chord_cards(ui, index);
                    ui.add_space(4.0);
                    self.chord_editor(ui, index);
                    ui.add_space(10.0);
                    self.chord_palette(ui, index);
                    ui.add_space(10.0);
                    self.sequence_list(ui, index);
                }
                ui.add_space(12.0);
                ui.label(
                    RichText::new(self.tuning.info())
                        .color(SECONDARY)
                        .size(12.0),
                );
            });
        if !self.chords.is_empty() {
            self.chord_sample_drop(ui, area);
        }
    }

    /// A sample dropped anywhere on the view becomes the track's sound.
    fn chord_sample_drop(&mut self, ui: &egui::Ui, area: egui::Rect) {
        let Some(dragged) = egui::DragAndDrop::payload::<PathBuf>(ui.ctx()) else {
            return;
        };
        if !ui.rect_contains_pointer(area) {
            return;
        }
        let color = track_color(self.chords[0].colour);
        ui.painter().rect_stroke(
            area.expand(4.0),
            6.0,
            Stroke::new(1.5_f32, color),
            egui::StrokeKind::Inside,
        );
        if ui.input(|input| input.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            self.assign_sample(
                SampleTarget::Chords(0),
                SamplePick::File((*dragged).clone()),
            );
        }
    }

    /// The sample a chord track plays, the pitch it was recorded at, and
    /// whether it holds.
    fn chord_sample_controls(&mut self, ui: &mut egui::Ui, index: usize) {
        let items = self.sample_menu_items();
        let current = self.chords[index].sample.clone();
        let label = current.as_deref().map(|name| self.sample_label(name));
        ui.horizontal(|ui| {
            ui.label("Sample");
            let outcome = sample_menu(
                ui,
                ("chord_sample", index),
                160.0,
                current.as_deref(),
                label.as_deref(),
                &items,
            );
            self.sample_menu_open |= outcome.open;
            if let Some(choice) = outcome.audition {
                self.toggle_audition(choice);
            }
            if let Some(choice) = outcome.pick {
                self.assign_sample(SampleTarget::Chords(index), choice);
            }
            if current.is_none() {
                ui.label(
                    RichText::new("Choose a sample here or in the Samples panel. Warm plays until you do.")
                        .color(SECONDARY)
                        .size(12.0),
                );
                return;
            }
            let track = &mut self.chords[index];
            let color = track_color(track.colour);
            let mut changed = false;
            ui.label("Root");
            changed |= number_field(
                ui,
                egui::DragValue::new(&mut track.root_note)
                    .range(project::ROOT_NOTE_RANGE)
                    .speed(0.1)
                    .custom_formatter(|value, _| note_name(value as u8))
                    .custom_parser(|text| parse_note_name(text).map(f64::from)),
            )
            .on_hover_text("The note the sample plays at its own speed. Mononym listens for it when you choose a sample")
            .changed();
            changed |= number_field(
                ui,
                egui::DragValue::new(&mut track.root_cents)
                    .range(-50.0..=50.0)
                    .speed(0.2)
                    .custom_formatter(|value, _| format!("{:+.0}¢", value + 0.0))
                    .custom_parser(|text| text.trim().trim_end_matches('¢').trim().parse().ok()),
            )
            .on_hover_text("How far the sample is from that note")
            .changed();
            let hold = egui::Button::new(RichText::new("Hold").color(if track.hold {
                BG
            } else {
                TEXT
            }))
            .fill(if track.hold { color } else { INPUT })
            .min_size(egui::vec2(26.0, 22.0));
            if ui
                .add(hold)
                .on_hover_text("On: the middle of the sample repeats until the chord ends. Off: it plays once and rings out")
                .clicked()
            {
                track.hold = !track.hold;
                changed = true;
            }
            if changed {
                self.push_chord_voice(index);
            }
        });
    }

    fn chord_controls(&mut self, ui: &mut egui::Ui, index: usize) {
        let color = track_color(self.chords[index].colour);
        let beat_on = !self.playing || self.engine_tick() / PPQ as u64 % 2 == 0;
        let (playing, queued) = self.chord_lane_state(index);
        let position = self.chord_position(index).map(|(_, _, position)| position);
        let mut clip_input = None;
        let mut mix_changed = false;
        let mut sound_changed = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(self.chords[index].name.clone())
                    .color(color)
                    .strong(),
            );
            clip_input = clip_strip(
                ui,
                index,
                &StripSlots::chords(&self.chords[index], playing, position),
                color,
                playing,
                queued,
                position.map(|(step, _)| Phase::At(step as _)),
                beat_on,
            );
            ui.separator();
            let track = &mut self.chords[index];
            mix_changed = mix_controls(
                ui,
                &mut track.level,
                &mut track.muted,
                &mut track.soloed,
                color,
            );
            ui.separator();
            ui.label("Sound");
            egui::ComboBox::from_id_salt(("chord_sound", index))
                .selected_text(if track.sampled {
                    "Sample"
                } else {
                    track.sound.label()
                })
                .width(76.0)
                .show_ui(ui, |ui| {
                    for sound in PadSound::ALL {
                        let chosen = !track.sampled && track.sound == sound;
                        if ui.selectable_label(chosen, sound.label()).clicked() {
                            track.sound = sound;
                            track.sampled = false;
                            sound_changed = true;
                        }
                    }
                    ui.separator();
                    if ui.selectable_label(track.sampled, "Sample").clicked() && !track.sampled {
                        track.sampled = true;
                        sound_changed = true;
                    }
                });
            ui.separator();
            let slot = track.selected;
            let text = match &track.clips[slot] {
                Some(chords) => format!(
                    "Clip {}: {}, {}",
                    slot + 1,
                    track.clip_name(slot).unwrap_or("no name"),
                    length_label(sequence_beats(chords))
                ),
                None => format!("Clip {}: empty", slot + 1),
            };
            ui.label(RichText::new(text).color(SECONDARY));
        });
        if mix_changed {
            self.push_roll_mix();
        }
        if sound_changed {
            self.push_chord_voice(index);
            let track = &self.chords[index];
            if track.sampled && track.sample.is_none() {
                self.set_browser_open(true);
            }
        }
        match clip_input {
            // An empty slot shows what there is to fill it with.
            Some((index, ClipInput::Create(slot))) => {
                self.chord_clip_input(index, ClipInput::Select(slot))
            }
            Some((index, input)) => self.chord_clip_input(index, input),
            None => {}
        }
    }

    /// The selected clip's chords as a row of cards, each as wide as it is
    /// long. The one playing fills up, and clicking one edits it.
    fn chord_cards(&mut self, ui: &mut egui::Ui, index: usize) {
        const NAME_SIZE: f32 = 26.0;
        const HEIGHT: f32 = 118.0;
        const GAP: f32 = 8.0;
        let track = &self.chords[index];
        let slot = track.selected;
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), HEIGHT),
            egui::Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        let Some(chords) = &track.clips[slot] else {
            dashed_rect(&painter, rect.shrink(1.0), BORDER);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!(
                    "Clip {} is empty. Double-click a chord or a sequence below to fill it.",
                    slot + 1
                ),
                egui::FontId::proportional(14.0),
                SECONDARY,
            );
            return;
        };
        let (playing, _) = self.chord_lane_state(index);
        let now = (playing == Some(slot))
            .then(|| self.chord_position(index))
            .flatten();
        let room = rect.width() - GAP * (chords.len() as f32 - 1.0);
        let beat_width = room / sequence_beats(chords).max(1) as f32;
        let mut left = rect.left();
        let mut pressed = None;
        for (place, chord) in chords.iter().enumerate() {
            let card = egui::Rect::from_min_size(
                egui::pos2(left, rect.top()),
                egui::vec2(beat_width * f32::from(chord.beats), HEIGHT),
            );
            left = card.right() + GAP;
            let response = ui.interact(
                card,
                ui.id().with(("chord_card", index, place)),
                egui::Sense::click(),
            );
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                pressed = Some(place);
            }
            let through = now
                .filter(|(current, _, _)| *current == place)
                .map(|(_, through, _)| through);
            painter.rect_filled(card, 6.0, if through.is_some() { INPUT } else { RAISED });
            if let Some(through) = through {
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        card.left_bottom() - egui::vec2(0.0, 5.0),
                        egui::vec2(card.width() * through, 5.0),
                    ),
                    2.0,
                    PLAYHEAD,
                );
                painter.rect_stroke(
                    card,
                    6.0,
                    Stroke::new(1.5_f32, PLAYHEAD),
                    egui::StrokeKind::Inside,
                );
            }
            if place == track.selected_chord {
                painter.rect_stroke(
                    card.shrink(if through.is_some() { 2.0 } else { 0.0 }),
                    6.0,
                    Stroke::new(1.5_f32, TEXT),
                    egui::StrokeKind::Inside,
                );
            }
            let inside = card.width() - 20.0;
            // A long name on a narrow card gets smaller rather than cut off.
            let font = |size: f32| egui::FontId::new(size, bold_family());
            let full = ui.fonts(|fonts| {
                let name = fonts.layout_no_wrap(chord.name(), font(NAME_SIZE), TEXT);
                name.size().x
            });
            let size = (NAME_SIZE * inside / full.max(1.0))
                .floor()
                .clamp(12.0, NAME_SIZE);
            let name = one_line_font(ui, &chord.name(), font(size), TEXT, inside);
            painter.galley(card.left_top() + egui::vec2(10.0, 10.0), name, TEXT);
            // A tooltip would cover the settings below, so only a name that's
            // still cut off gets one.
            if full * size > inside * NAME_SIZE {
                response.on_hover_text(chord.name());
            }
            let length = length_label(u32::from(chord.beats));
            for (text, up) in [(length, 48.0), (chord.note_names().join(" "), 28.0)] {
                let galley = one_line(ui, &text, 13.0, SECONDARY, inside);
                painter.galley(
                    card.left_bottom() + egui::vec2(10.0, -up),
                    galley,
                    SECONDARY,
                );
            }
        }
        if let Some(place) = pressed {
            let chords = chords.clone();
            self.chords[index].selected_chord = place;
            // While the music plays, it's heard when it comes round.
            if !self.playing {
                self.listen_to_chord(&chords, place);
            }
        }
    }

    /// The selected chord's settings. An empty clip leaves the row blank, so
    /// the pads below don't move when its first chord goes in.
    fn chord_editor(&mut self, ui: &mut egui::Ui, index: usize) {
        const HEIGHT: f32 = 24.0;
        let row = egui::vec2(ui.available_width(), HEIGHT);
        let track = &self.chords[index];
        let color = track_color(track.colour);
        let slot = track.selected;
        let selected = track.clips[slot]
            .as_ref()
            .and_then(|chords| chords.get(track.selected_chord).or(chords.last()));
        let (heading, hint) = match selected {
            Some(chord) => (
                format!("Change {}", chord.name()),
                "click a chord above to change that one instead",
            ),
            None => (String::new(), ""),
        };
        ui.horizontal(|ui| {
            ui.label(bold(&heading, 13.0));
            ui.label(RichText::new(hint).color(SECONDARY).size(12.0));
        });
        let Some(mut chords) = track.clips[slot].clone() else {
            ui.allocate_exact_size(row, egui::Sense::hover());
            return;
        };
        let place = track.selected_chord.min(chords.len() - 1);
        let chord = chords[place];
        let mut changed = chord;
        let mut edit = None;
        let choice = |ui: &mut egui::Ui, label: &str, on: bool, enabled: bool| {
            let button = egui::Button::new(RichText::new(label).color(if on { BG } else { TEXT }))
                .fill(if on { color } else { INPUT })
                .min_size(egui::vec2(26.0, 22.0));
            ui.add_enabled(enabled, button)
        };
        let left_to_right = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(row, left_to_right, |ui| {
            egui::ComboBox::from_id_salt(("chord_root", index))
                .selected_text(ROOTS[usize::from(chord.root)])
                .width(48.0)
                .height(320.0)
                .show_ui(ui, |ui| {
                    for (root, name) in ROOTS.iter().enumerate() {
                        ui.selectable_value(&mut changed.root, root as u8, *name);
                    }
                });
            for kind in [ChordKind::Major, ChordKind::Minor] {
                if choice(ui, kind.label(), chord.kind == kind, true).clicked() {
                    changed.set_kind(kind);
                }
            }
            let rare = !matches!(chord.kind, ChordKind::Major | ChordKind::Minor);
            egui::ComboBox::from_id_salt(("chord_kind", index))
                .selected_text(if rare { chord.kind.label() } else { "More" })
                .width(86.0)
                .show_ui(ui, |ui| {
                    for kind in &KINDS[2..] {
                        if ui
                            .selectable_label(chord.kind == *kind, kind.label())
                            .clicked()
                        {
                            changed.set_kind(*kind);
                        }
                    }
                });
            ui.add_space(6.0);
            ui.label(RichText::new("Add").color(SECONDARY));
            for extra in Extra::ALL {
                let hint = match extra {
                    Extra::Seventh => "The bluesy 7th",
                    Extra::MajorSeventh => "The dreamy 7th",
                    Extra::Ninth => "Adds sparkle on top",
                    Extra::Eleventh if chord.kind == ChordKind::Major => {
                        "Takes the 3rd’s place, because the two clash"
                    }
                    Extra::Eleventh => "Open and floating",
                    Extra::Thirteenth => "Warm and jazzy",
                };
                if choice(ui, extra.label(), chord.has(extra), chord.can_have(extra))
                    .on_hover_text(hint)
                    .on_disabled_hover_text("This kind of chord already plays that note")
                    .clicked()
                {
                    changed.toggle(extra);
                }
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Bars").color(SECONDARY));
            for beats in CHORD_BEATS {
                let label = match beats {
                    2 => "½".to_string(),
                    beats => (beats / 4).to_string(),
                };
                if choice(ui, &label, chord.beats == beats, true).clicked() {
                    changed.beats = beats;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if choice(ui, "Remove", false, chords.len() > 1)
                    .on_disabled_hover_text(
                        "A clip needs at least one chord. To delete the clip, right-click its square above",
                    )
                    .clicked()
                {
                    edit = Some(ChordEdit::Remove);
                }
                if choice(ui, "▶", false, place + 1 < chords.len())
                    .on_hover_text("Move this chord later")
                    .clicked()
                {
                    edit = Some(ChordEdit::MoveRight);
                }
                if choice(ui, "◀", false, place > 0)
                    .on_hover_text("Move this chord earlier")
                    .clicked()
                {
                    edit = Some(ChordEdit::MoveLeft);
                }
            });
        });
        if changed != chord {
            edit = Some(ChordEdit::Set(changed));
        }
        if let Some(edit) = edit
            && let Some(place) = edit_chords(&mut chords, place, edit)
        {
            self.chords[index].selected_chord = place;
            // Changing only its length doesn't change how it sounds.
            changed.beats = chord.beats;
            if changed != chord && !self.playing {
                self.listen_to_chord(&chords, place);
            }
            self.change_clip(index, slot, chords);
        }
    }

    /// Seven chords that all fit together, and every other one under More.
    fn chord_palette(&mut self, ui: &mut egui::Ui, index: usize) {
        const HEIGHT: f32 = 46.0;
        const GAP: f32 = 8.0;
        ui.horizontal(|ui| {
            ui.label(bold("Add a chord", 13.0));
            ui.label(
                RichText::new("click to hear it, double-click to add it")
                    .color(SECONDARY)
                    .size(12.0),
            );
        });
        ui.add_space(2.0);
        let (area, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), HEIGHT),
            egui::Sense::hover(),
        );
        let count = FAMILY.len() + 1;
        let width = (area.width() - GAP * (count as f32 - 1.0)) / count as f32;
        let pad = |place: usize| {
            egui::Rect::from_min_size(
                area.min + egui::vec2(place as f32 * (width + GAP), 0.0),
                egui::vec2(width, HEIGHT),
            )
        };
        let mut hear = None;
        let mut add = None;
        for (place, chord) in FAMILY.into_iter().enumerate() {
            let rect = pad(place);
            let response = ui
                .interact(
                    rect,
                    ui.id().with(("chord_pad", index, place)),
                    egui::Sense::click(),
                )
                .on_hover_text(chord.note_names().join(" "));
            let fill = if response.hovered() { INPUT } else { RAISED };
            ui.painter().rect_filled(rect, 6.0, fill);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                chord.name(),
                egui::FontId::new(17.0, bold_family()),
                TEXT,
            );
            if response.double_clicked() {
                add = Some(chord);
            } else if response.clicked() {
                hear = Some(chord);
            }
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(pad(FAMILY.len())), |ui| {
            ui.centered_and_justified(|ui| {
                ui.menu_button("More", |ui| {
                    for (root, name) in ROOTS.iter().enumerate() {
                        ui.menu_button(*name, |ui| {
                            for kind in KINDS {
                                let chord = Chord::new(root as u8, kind);
                                if ui
                                    .button(format!("{}  {}", chord.name(), kind.label()))
                                    .clicked()
                                {
                                    add = Some(chord);
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            });
        });
        if let Some(chord) = add {
            self.add_chord(index, chord);
        } else if let Some(chord) = hear {
            self.listen_to_chord(&[chord], 0);
        }
    }

    /// The sequences to choose from: the ready-made ones, then the
    /// person's own. Click to hear one, double-click to use it.
    fn sequence_list(&mut self, ui: &mut egui::Ui, index: usize) {
        const COLUMNS: usize = 4;
        const HEIGHT: f32 = 50.0;
        const GAP: f32 = 8.0;
        let slot = self.chords[index].selected;
        let color = track_color(self.chords[index].colour);
        ui.horizontal(|ui| {
            ui.label(bold("Sequences", 13.0));
            ui.label(
                RichText::new(format!(
                    "click to hear one, double-click to put it in clip {}",
                    slot + 1
                ))
                .color(SECONDARY)
                .size(12.0),
            );
        });
        ui.add_space(2.0);
        let choices = self.sequences.choices();
        // One more tile saves the clip.
        let rows = (choices.len() + 1).div_ceil(COLUMNS);
        let (area, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), rows as f32 * (HEIGHT + GAP) - GAP),
            egui::Sense::hover(),
        );
        let width = (area.width() - GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32;
        let mut hear = None;
        let mut take = None;
        let mut rename = None;
        let mut remove = None;
        let tile_at = |place: usize| {
            let corner = egui::vec2(
                (place % COLUMNS) as f32 * (width + GAP),
                (place / COLUMNS) as f32 * (HEIGHT + GAP),
            );
            egui::Rect::from_min_size(area.min + corner, egui::vec2(width, HEIGHT))
        };
        for (place, choice) in choices.iter().enumerate() {
            let tile = tile_at(place);
            let response = ui.interact(
                tile,
                ui.id().with(("sequence", index, place)),
                egui::Sense::click(),
            );
            let chosen = self.chords[index].clips[slot].as_ref() == Some(&choice.chords);
            let heard = self
                .listening
                .as_ref()
                .is_some_and(|listening| listening.what == Heard::Sequence(place));
            let fill = if response.hovered() { INPUT } else { RAISED };
            ui.painter().rect_filled(tile, 6.0, fill);
            if chosen || heard {
                ui.painter().rect_stroke(
                    tile,
                    6.0,
                    Stroke::new(1.5_f32, if heard { PLAYHEAD } else { color }),
                    egui::StrokeKind::Inside,
                );
            }
            let name = one_line(ui, &choice.name, 13.0, TEXT, width - 40.0);
            ui.painter()
                .galley(tile.min + egui::vec2(10.0, 7.0), name, TEXT);
            let names = one_line(
                ui,
                &sequence_names(&choice.chords),
                12.0,
                SECONDARY,
                width - 20.0,
            );
            ui.painter()
                .galley(tile.min + egui::vec2(10.0, 27.0), names, SECONDARY);
            if heard {
                ui.painter().text(
                    tile.right_top() + egui::vec2(-10.0, 7.0),
                    egui::Align2::RIGHT_TOP,
                    "♪",
                    egui::FontId::proportional(13.0),
                    PLAYHEAD,
                );
            }
            let response = response.on_hover_text(format!(
                "{}, {}",
                sequence_names(&choice.chords),
                length_label(sequence_beats(&choice.chords))
            ));
            if response.double_clicked() {
                take = Some(place);
            } else if response.clicked() {
                hear = Some(place);
            }
            // The ready-made ones always stay.
            if let Some(own) = place.checked_sub(PRESETS.len()) {
                response.context_menu(|ui| {
                    if ui.button("Rename").clicked() {
                        rename = Some(own);
                        ui.close();
                    }
                    if ui.button("Remove from this list").clicked() {
                        remove = Some(own);
                        ui.close();
                    }
                });
            }
        }
        let save = self.save_tile(ui, index, tile_at(choices.len()), &choices);

        if let Some(place) = take {
            self.stop_listening();
            let track = &self.chords[index];
            if track.holds_own_chords(slot, &choices) {
                self.confirm_sequence = Some((index, slot, place));
            } else {
                self.use_sequence(index, slot, place);
            }
        } else if let Some(place) = hear {
            self.listen_to_sequence(place, &choices[place].chords);
        }
        if let Some(own) = remove {
            self.stop_listening();
            self.sequences.sequences.remove(own);
            // Both point at places in the list, which have just moved.
            self.rename = None;
            self.confirm_sequence = None;
            self.save_sequences();
        }
        if save {
            let track = &self.chords[index];
            let chords = track.clips[slot].as_deref().unwrap_or_default();
            let name = track
                .clip_name(slot)
                .map_or_else(|| sequence_names(chords), str::to_string);
            self.start_rename(RenameTarget::NewSequence { index, slot }, name);
        } else if let Some(own) = rename {
            let current = self.sequences.sequences[own].name.clone();
            self.start_rename(RenameTarget::Sequence(own), current);
        }
    }

    /// The last tile of the list, which saves the selected clip to it.
    /// Returns whether it was clicked.
    fn save_tile(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        tile: egui::Rect,
        choices: &[Sequence],
    ) -> bool {
        let track = &self.chords[index];
        let slot = track.selected;
        let can_save = track.holds_own_chords(slot, choices);
        let response = ui.interact(
            tile,
            ui.id().with(("save_sequence", index)),
            egui::Sense::click(),
        );
        let hovered = can_save && response.hovered();
        dashed_rect(ui.painter(), tile, if hovered { SECONDARY } else { BORDER });
        ui.painter().text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            format!("+ Save clip {} to this list", slot + 1),
            egui::FontId::proportional(13.0),
            if can_save { TEXT } else { HINT },
        );
        let response = response.on_hover_text(if can_save {
            "Keeps these chords for every project"
        } else if track.has_clip(slot) {
            "These chords are already in the list"
        } else {
            "This clip is empty"
        });
        can_save && response.clicked()
    }

    /// Saves a clip to the person's own sequences. A clip without a name
    /// takes the one just given.
    pub(super) fn save_clip_to_list(&mut self, index: usize, slot: usize, name: Option<String>) {
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        let chords = track.clips[slot].clone().unwrap_or_default();
        if self.sequences.add(name.as_deref(), &chords).is_none() {
            return;
        }
        // A list of its chords isn't a name: it would go stale.
        let by_chords = project::clean_name(&sequence_names(&chords));
        if track.clip_name(slot).is_none() && name != by_chords {
            track.clip_names[slot] = name;
        }
        self.save_sequences();
    }

    pub(super) fn save_sequences(&mut self) {
        if self.sequences.save(&self.config_dir).is_err() {
            self.status = Some(
                "Couldn’t save your chord sequences, so changes to the list may be gone next time. Check there’s free space on your disk."
                    .to_string(),
            );
        }
    }

    /// Asks before a listed sequence replaces chords that aren't in the
    /// list.
    pub(super) fn sequence_window(&mut self, ctx: &egui::Context) {
        let Some((index, slot, place)) = self.confirm_sequence else {
            return;
        };
        let choices = self.sequences.choices();
        let Some(choice) = choices.get(place) else {
            self.confirm_sequence = None;
            return;
        };
        let mut done = None;
        egui::Window::new("Replace your chords")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!(
                    "Replace the chords in clip {} with {}? To keep them, cancel and save the clip to the list first.",
                    slot + 1,
                    choice.name
                ));
                ui.horizontal(|ui| {
                    if ui.button("Replace").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        if let Some(replace) = done {
            self.confirm_sequence = None;
            if replace {
                self.use_sequence(index, slot, place);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices() -> Vec<Sequence> {
        crate::sequences::SavedSequences::default().choices()
    }

    fn preset(name: &str) -> Vec<Chord> {
        let preset = PRESETS.iter().find(|preset| preset.name == name);
        preset.unwrap().chords.to_vec()
    }

    fn track() -> ChordTrackState {
        ChordTrackState::from_project(&project::ChordTrack::default())
    }

    #[test]
    fn a_sequence_becomes_notes_that_fill_it_end_to_end() {
        for tuning in TuningKind::ALL {
            for preset in &PRESETS {
                let notes = engine_notes(preset.chords, &tuning.system());
                assert_eq!(
                    usize::from(notes.steps),
                    sequence_beats(preset.chords) as usize * STEPS_PER_BEAT
                );
                // Every step has a chord sounding, at least three notes big.
                for step in 0..usize::from(notes.steps) {
                    assert!(notes.iter().filter(|note| note.contains(step)).count() >= 3);
                }
                // A chord never plays one pitch twice.
                for (index, note) in notes.iter().enumerate() {
                    assert!(
                        !notes
                            .iter()
                            .skip(index + 1)
                            .any(|other| other.start == note.start && other.degree == note.degree)
                    );
                }
            }
        }
    }

    #[test]
    fn the_playing_chord_follows_the_step() {
        // Dm7 and G7 for a bar, then Cmaj7 for two.
        let chords = &preset("Jazz walk");
        assert_eq!(chord_at(chords, 0).map(|(chord, _)| chord), Some(0));
        assert_eq!(chord_at(chords, 16).map(|(chord, _)| chord), Some(1));
        assert_eq!(chord_at(chords, 63), Some((2, 1.0)));
        assert_eq!(chord_at(chords, 64), None);
    }

    #[test]
    fn a_clip_takes_a_sequences_name_but_never_overwrites_yours() {
        let mut track = track();
        track.set_chords(0, preset("Rock"), &choices());
        assert_eq!(track.clip_name(0), Some("Rock"));
        track.set_chords(0, preset("Fifties"), &choices());
        assert_eq!(track.clip_name(0), Some("Fifties"));
        track.clip_names[0] = Some("A part".to_string());
        track.set_chords(0, preset("Blues"), &choices());
        assert_eq!(track.clip_name(0), Some("A part"));
        assert_eq!(track.clips[0], Some(preset("Blues")));
    }

    #[test]
    fn a_root_is_the_nearest_note_and_the_cents_left() {
        let mut track = track();
        track.set_root(Cents(5678.0));
        assert_eq!((track.root_note, track.root_cents), (57, -22.0));
        assert!((track.root().0 - 5678.0).abs() < 1e-6);
        track.set_root(Cents(-5000.0));
        assert_eq!(track.root_note, *project::ROOT_NOTE_RANGE.start());
    }

    #[test]
    fn sample_with_none_chosen_keeps_playing_the_pad() {
        let mut track = track();
        track.sampled = true;
        let registry = SampleRegistry::default();
        assert_eq!(track.voice(&registry), TrackVoice::Pad(PadSound::Warm));
        // A missing sample is silent, like a roll's.
        track.sample = Some("Lost".to_string());
        assert!(matches!(
            track.voice(&registry),
            TrackVoice::SamplePad { id: None, .. }
        ));
        let again = ChordTrackState::from_project(&track.to_project());
        assert!(again.sampled && again.sample == track.sample);
    }

    #[test]
    fn a_changed_sequence_loses_its_name_and_gets_it_back() {
        let mut track = track();
        track.set_chords(0, preset("Rock"), &choices());
        assert!(!track.holds_own_chords(0, &choices()));
        let mut chords = preset("Rock");
        chords[0].toggle(Extra::Seventh);
        track.set_chords(0, chords, &choices());
        assert_eq!(track.clip_label(0), "C7 Bb F C");
        assert!(track.holds_own_chords(0, &choices()));
        track.set_chords(0, preset("Rock"), &choices());
        assert_eq!(track.clip_label(0), "Rock");
    }

    #[test]
    fn chords_move_change_and_go_but_one_always_stays() {
        let mut chords = preset("Pop anthem");
        assert_eq!(edit_chords(&mut chords, 0, ChordEdit::MoveLeft), None);
        assert_eq!(edit_chords(&mut chords, 0, ChordEdit::MoveRight), Some(1));
        assert_eq!(sequence_names(&chords), "G C Am F");
        assert_eq!(edit_chords(&mut chords, 3, ChordEdit::MoveRight), None);
        assert_eq!(edit_chords(&mut chords, 3, ChordEdit::Remove), Some(2));
        assert_eq!(sequence_names(&chords), "G C Am");
        let minor = Chord::new(7, ChordKind::Minor);
        assert_eq!(edit_chords(&mut chords, 0, ChordEdit::Set(minor)), Some(0));
        assert_eq!(edit_chords(&mut chords, 0, ChordEdit::Set(minor)), None);
        assert_eq!(sequence_names(&chords), "Gm C Am");
        chords.truncate(1);
        assert_eq!(edit_chords(&mut chords, 0, ChordEdit::Remove), None);
    }

    #[test]
    fn scene_1_plays_clip_1_once_it_has_a_sequence() {
        let mut track = track();
        assert_eq!(track.scene_pick(0), None);
        track.set_chords(0, preset("Rock"), &choices());
        assert_eq!(track.scene_pick(0), Some(0));
        assert_eq!(track.scenes_using(0), vec![0]);
        track.delete_clip(0);
        assert_eq!(track.scene_clips[0], None);
    }

    #[test]
    fn a_chord_track_survives_saving() {
        let mut track = track();
        track.set_chords(2, preset("Blues"), &choices());
        track.launched = Some(2);
        track.muted = true;
        let saved = track.to_project();
        assert_eq!(ChordTrackState::from_project(&saved).to_project(), saved);
    }

    #[test]
    fn lengths_read_as_words() {
        let labels: Vec<String> = [2, 4, 8, 6, 48].map(length_label).to_vec();
        assert_eq!(labels, ["½ bar", "1 bar", "2 bars", "1½ bars", "12 bars"]);
    }

    #[test]
    fn chord_lanes_never_meet_the_rolls() {
        assert_eq!(chord_lane(0), 7);
        assert_eq!(
            mononym_core::chord::MAX_CHORDS * 16 * STEPS_PER_BEAT,
            mononym_engine::MAX_CLIP_STEPS
        );
    }
}
