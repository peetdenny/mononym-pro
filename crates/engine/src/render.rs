//! Renders a chord clip away from the audio thread, for listening to it
//! before it's used.

use std::sync::Arc;

use mononym_core::tuning::Cents;

use crate::analysis::HoldLoop;
use crate::command::{TrackNotes, pad_pitch};
use crate::sampler::{CHORD_RELEASE_SECS, ChordNote, Sampler, pitch_rate};
use crate::samples::SampleData;
use crate::synth::{PAD_RELEASE_SECS, PadSound, Synth};

/// What a clip is rendered with.
#[derive(Clone, Debug)]
pub enum ClipSound {
    Pad(PadSound),
    Sample {
        data: Arc<SampleData>,
        root: Cents,
        hold: Option<HoldLoop>,
    },
}

/// Renders a chord clip once through, with its fade out. Slow, so it never
/// runs on the audio thread.
pub fn render_clip(notes: &TrackNotes, sound: &ClipSound, bpm: f64, sample_rate: u32) -> Vec<f32> {
    let rate = f64::from(sample_rate.max(1));
    // A 16th note is a quarter of a beat.
    let step = rate * 15.0 / bpm.clamp(20.0, 400.0);
    let at = |steps: usize| (steps as f64 * step) as usize;
    let mut starts: Vec<_> = notes.iter().collect();
    starts.sort_by_key(|note| note.start);
    let mut ends = starts.clone();
    ends.sort_by_key(|note| note.end());
    let mut starts = starts.into_iter().peekable();
    let mut ends = ends.into_iter().peekable();
    let fade = PAD_RELEASE_SECS.max(CHORD_RELEASE_SECS);
    let length = at(notes.steps as usize) + (fade * sample_rate as f32) as usize;
    let mut synth = Synth::new(rate as f32);
    let mut sampler = Sampler::new(rate as f32);
    if let ClipSound::Sample { data, .. } = sound {
        sampler.set_sample(0, Some(Arc::clone(data)));
    }
    (0..length)
        .map(|frame| {
            while let Some(note) = ends.next_if(|note| at(note.end()) <= frame) {
                synth.note_off_degree(0, note.degree);
                sampler.note_off(0, note.degree);
            }
            while let Some(note) = starts.next_if(|note| at(note.start as usize) <= frame) {
                let pitch = pad_pitch(note.degree);
                match sound {
                    ClipSound::Pad(sound) => {
                        synth.pad_on(0, note.degree, pitch, note.gain(), *sound);
                    }
                    ClipSound::Sample { root, hold, .. } => {
                        let note = ChordNote {
                            track: 0,
                            degree: note.degree,
                            id: 0,
                            rate: pitch_rate(pitch, *root),
                            velocity: note.gain(),
                            hold: *hold,
                        };
                        sampler.chord_on(note, &mut |_| {});
                    }
                }
            }
            synth.render_sample() + sampler.render_frame(&[], &[], &mut |_| {}).mix
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{analyse, tests};
    use crate::command::NoteEvent;

    #[test]
    fn a_rendered_clip_plays_each_chord_and_fades_out() {
        let clip = TrackNotes::from_notes(
            32,
            &[
                NoteEvent::new(0, 16, 0, 100),
                NoteEvent::new(16, 16, 800, 100),
            ],
        );
        let data = Arc::new(tests::data(8000, 0.5, |time| tests::tone(261.6, time)));
        let sample = ClipSound::Sample {
            hold: analyse(&data).hold,
            data,
            root: Cents::C4,
        };
        for sound in [ClipSound::Pad(PadSound::Warm), sample] {
            // Two bars at 120 BPM, then a second of fade.
            let sound = render_clip(&clip, &sound, 120.0, 8000);
            assert_eq!(sound.len(), 5 * 8000);
            let peak = |from: usize, to: usize| {
                sound[from * 800..to * 800]
                    .iter()
                    .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
            };
            assert!(peak(5, 15) > 0.05 && peak(25, 35) > 0.05);
            assert!(peak(49, 50) < peak(25, 35) / 5.0);
        }
    }
}
