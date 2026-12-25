//! Chord tracks: their state, how a sequence becomes notes for the engine,
//! and the Chords view.

use std::sync::mpsc::{Receiver, channel};

use mononym_core::chord::{Chord, PRESETS, Preset, pitch, sequence_beats, sequence_names, voice};
use mononym_engine::{PadSound, pad_degree, render_clip};

use super::*;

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

/// A sequence arranged and tuned, as the notes the engine plays.
fn engine_notes(chords: &[Chord], tuning: &TuningSystem) -> TrackNotes {
    let mut notes = Vec::new();
    let mut start = 0;
    for (chord, voiced) in chords.iter().zip(voice(chords)) {
        let length = usize::from(chord.beats) * STEPS_PER_BEAT;
        // Bigger chords play each note softer, so they aren't louder.
        let gain = (4.0 / voiced.len().max(4) as f32).sqrt();
        let velocity = (gain * f32::from(mononym_engine::MAX_VELOCITY)) as u8;
        for note in voiced {
            let degree = pad_degree(pitch(tuning, chord, note));
            notes.push(NoteEvent::new(start, length, degree, velocity));
        }
        start += length;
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
    pub sound: PadSound,
    /// The track's sequences; the view shows `selected`.
    pub clips: [Option<Vec<Chord>>; MAX_CLIPS],
    pub clip_names: [Option<String>; MAX_CLIPS],
    pub selected: usize,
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
            clips: std::array::from_fn(|slot| clip(slot).map(|clip| clip.chords.clone())),
            clip_names: std::array::from_fn(|slot| clip(slot).and_then(|clip| clip.name.clone())),
            selected: track.playing.unwrap_or(0),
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
            sound: sound_id(self.sound),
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

    /// Puts a ready-made sequence in a slot. The clip takes the sequence's
    /// name unless the user gave it one of their own.
    fn put_sequence(&mut self, slot: usize, preset: &Preset) {
        let own_name = self
            .clip_name(slot)
            .is_some_and(|name| PRESETS.iter().all(|preset| preset.name != name));
        if !own_name {
            self.clip_names[slot] = project::clean_name(preset.name);
        }
        self.clips[slot] = Some(preset.chords.to_vec());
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

/// A sequence being listened to before it's used, by its place in
/// [`PRESETS`].
pub struct Listening {
    preset: usize,
    /// The rendered sound, while it's still being made.
    rendering: Option<Receiver<Vec<f32>>>,
    /// When it starts while `rendering`, and then when it ends.
    until: Instant,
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

    /// Sends every chord track's sound and clips, and starts what each one
    /// has launched.
    pub(super) fn push_all_chords(&mut self) {
        for index in 0..self.chords.len() {
            self.chords[index].heard = None;
            let sound = self.chords[index].sound;
            if let Some(engine) = &mut self.engine
                && let Err(err) = engine.set_track_voice(chord_lane(index), TrackVoice::Pad(sound))
            {
                self.status = Some(engine_error_message(&err));
            }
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

    /// Fills a slot with a ready-made sequence. A silent track starts
    /// playing it, so choosing one is enough to hear it.
    fn use_sequence(&mut self, index: usize, slot: usize, preset: &Preset) {
        let (playing, _) = self.chord_lane_state(index);
        let sounding = self.playing && playing == Some(slot);
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        if sounding
            && track.heard.is_none()
            && let Some(chords) = track.clips[slot].clone()
        {
            track.heard = Some((chords, Instant::now()));
        }
        track.put_sequence(slot, preset);
        let silent = track.launched.is_none();
        self.push_chord_clip(index, slot);
        if silent {
            self.perform(PerformAction::LaunchClip {
                lane: Lane::Chords(index),
                slot,
            });
        }
    }

    pub(super) fn chord_clip_input(&mut self, index: usize, input: ClipInput) {
        let lane = Lane::Chords(index);
        let Some(track) = self.chords.get_mut(index) else {
            return;
        };
        match input {
            ClipInput::Select(slot) => track.selected = slot,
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
                    None => track.put_sequence(slot, &PRESETS[0]),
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

    /// Plays a ready-made sequence once through so it can be heard before
    /// it's used, or stops it if it's the one playing. Like a sample
    /// audition, it isn't recorded.
    fn listen(&mut self, preset: usize) {
        let again = self
            .listening
            .as_ref()
            .is_some_and(|listening| listening.preset == preset);
        self.stop_listening();
        if again {
            return;
        }
        let (Some(engine), Some(sequence)) = (&self.engine, PRESETS.get(preset)) else {
            return;
        };
        let rate = engine.sample_rate() as u32;
        let notes = Box::new(engine_notes(sequence.chords, &self.tuning.system));
        let sound = self
            .chords
            .first()
            .map_or(PadSound::default(), |track| track.sound);
        let bpm = self.bpm;
        let (sender, rendering) = channel();
        let ctx = self.egui_ctx.clone();
        // Off the UI thread: a slow twelve bars takes a moment to make.
        let spawned = std::thread::Builder::new()
            .name("mononym-chord-listen".to_string())
            .spawn(move || {
                let _ = sender.send(render_clip(&notes, sound, bpm, rate));
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.listening = Some(Listening {
                    preset,
                    rendering: Some(rendering),
                    until: Instant::now() + LISTEN_DELAY,
                });
            }
            Err(err) => {
                self.status = Some(format!(
                    "Couldn’t play {}: {err}. Try again.",
                    sequence.name
                ));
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
            name: PRESETS[listening.preset].name.to_string(),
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
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for index in 0..self.chords.len() {
                    self.chord_controls(ui, index);
                    ui.add_space(8.0);
                    self.chord_cards(ui, index);
                    ui.add_space(14.0);
                    self.sequence_list(ui, index);
                }
                ui.add_space(12.0);
                ui.label(
                    RichText::new(self.tuning.info())
                        .color(SECONDARY)
                        .size(12.0),
                );
            });
    }

    fn chord_controls(&mut self, ui: &mut egui::Ui, index: usize) {
        let color = track_color(self.chords[index].colour);
        let beat_on = !self.playing || self.engine_tick() / PPQ as u64 % 2 == 0;
        let (playing, queued) = self.chord_lane_state(index);
        let position = self.chord_position(index).map(|(_, _, position)| position);
        let mut clip_input = None;
        let mut mix_changed = false;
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
        match clip_input {
            // An empty slot shows the list of sequences to choose from.
            Some((index, ClipInput::Create(slot))) => self.chords[index].selected = slot,
            Some((index, input)) => self.chord_clip_input(index, input),
            None => {}
        }
    }

    /// The selected clip's chords as a row of cards, each as wide as it is
    /// long. The one playing fills up.
    fn chord_cards(&mut self, ui: &mut egui::Ui, index: usize) {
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
                    "Clip {} is empty. Double-click a sequence below to fill it.",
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
        for (place, chord) in chords.iter().enumerate() {
            let card = egui::Rect::from_min_size(
                egui::pos2(left, rect.top()),
                egui::vec2(beat_width * f32::from(chord.beats), HEIGHT),
            );
            left = card.right() + GAP;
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
            let inside = card.width() - 20.0;
            let name = one_line_font(
                ui,
                &chord.name(),
                egui::FontId::new(26.0, bold_family()),
                TEXT,
                inside,
            );
            painter.galley(card.left_top() + egui::vec2(10.0, 10.0), name, TEXT);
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
    }

    /// The ready-made sequences: click to hear one, double-click to use it.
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
        let rows = PRESETS.len().div_ceil(COLUMNS);
        let (area, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), rows as f32 * (HEIGHT + GAP) - GAP),
            egui::Sense::hover(),
        );
        let width = (area.width() - GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32;
        let mut hear = None;
        let mut take = None;
        for (place, preset) in PRESETS.iter().enumerate() {
            let corner = egui::vec2(
                (place % COLUMNS) as f32 * (width + GAP),
                (place / COLUMNS) as f32 * (HEIGHT + GAP),
            );
            let tile = egui::Rect::from_min_size(area.min + corner, egui::vec2(width, HEIGHT));
            let response = ui.interact(
                tile,
                ui.id().with(("sequence", index, place)),
                egui::Sense::click(),
            );
            let chosen = self.chords[index].clips[slot].as_deref() == Some(preset.chords);
            let heard = self
                .listening
                .as_ref()
                .is_some_and(|listening| listening.preset == place);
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
            let name = one_line(ui, preset.name, 13.0, TEXT, width - 40.0);
            ui.painter()
                .galley(tile.min + egui::vec2(10.0, 7.0), name, TEXT);
            let names = one_line(
                ui,
                &sequence_names(preset.chords),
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
                sequence_names(preset.chords),
                length_label(sequence_beats(preset.chords))
            ));
            if response.double_clicked() {
                take = Some(preset);
            } else if response.clicked() {
                hear = Some(place);
            }
        }
        if let Some(preset) = take {
            self.stop_listening();
            self.use_sequence(index, slot, preset);
        } else if let Some(place) = hear {
            self.listen(place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str) -> &'static Preset {
        PRESETS.iter().find(|preset| preset.name == name).unwrap()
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
        let chords = preset("Jazz walk").chords;
        assert_eq!(chord_at(chords, 0).map(|(chord, _)| chord), Some(0));
        assert_eq!(chord_at(chords, 16).map(|(chord, _)| chord), Some(1));
        assert_eq!(chord_at(chords, 63), Some((2, 1.0)));
        assert_eq!(chord_at(chords, 64), None);
    }

    #[test]
    fn a_clip_takes_a_sequences_name_but_never_overwrites_yours() {
        let mut track = track();
        track.put_sequence(0, preset("Rock"));
        assert_eq!(track.clip_name(0), Some("Rock"));
        track.put_sequence(0, preset("Fifties"));
        assert_eq!(track.clip_name(0), Some("Fifties"));
        track.clip_names[0] = Some("A part".to_string());
        track.put_sequence(0, preset("Blues"));
        assert_eq!(track.clip_name(0), Some("A part"));
        assert_eq!(track.clips[0].as_deref(), Some(preset("Blues").chords));
    }

    #[test]
    fn scene_1_plays_clip_1_once_it_has_a_sequence() {
        let mut track = track();
        assert_eq!(track.scene_pick(0), None);
        track.put_sequence(0, preset("Rock"));
        assert_eq!(track.scene_pick(0), Some(0));
        assert_eq!(track.scenes_using(0), vec![0]);
        track.delete_clip(0);
        assert_eq!(track.scene_clips[0], None);
    }

    #[test]
    fn a_chord_track_survives_saving() {
        let mut track = track();
        track.put_sequence(2, preset("Blues"));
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
