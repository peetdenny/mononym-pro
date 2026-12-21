//! Polyphonic sample playback. Samples live in a fixed table indexed by id;
//! voices hold `Arc<SampleData>`, so triggering never allocates. Resampling is
//! linear interpolation from the sample's rate to the output rate.
//!
//! Three kinds of voice share the pool: Rhythm hits (one-shot, scaled by
//! their track's bus gain), roll notes (held until released, then faded out)
//! and auditions (previews of a sample before it is chosen).
//!
//! Nothing here frees memory: every `Arc` the sampler lets go of is handed
//! to a `retire` callback, which the engine sends back to the UI thread.

use std::sync::Arc;

use mononym_core::tuning::Cents;

use crate::command::MAX_SAMPLES;
use crate::samples::SampleData;

const MAX_SAMPLE_VOICES: usize = 64;
/// Fade after a roll note ends, so a long sample never clicks off.
pub const ROLL_RELEASE_SECS: f32 = 0.050;
/// Fade when an audition is stopped or replaced.
pub const PREVIEW_FADE_SECS: f32 = 0.005;
/// Roll notes are chords: leave headroom for several at once.
const ROLL_GAIN: f32 = 0.5;
/// Auditions play at a Rhythm track's default level.
const PREVIEW_GAIN: f32 = 0.8;
/// How far a roll note may bend a sample: four octaves either way.
const MIN_RATE: f64 = 1.0 / 16.0;
const MAX_RATE: f64 = 16.0;

/// The playback rate that turns a sample recorded at `root` into `pitch`.
/// Any tuning works, because a pitch is just cents.
pub fn pitch_rate(pitch: Cents, root: Cents) -> f64 {
    let rate = 2f64.powf((pitch.0 - root.0) / 1200.0);
    if rate.is_finite() {
        rate.clamp(MIN_RATE, MAX_RATE)
    } else {
        1.0
    }
}

/// What started a voice, which decides its gain and how it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// A Rhythm hit on a track bus; its gain is applied at render time.
    Rhythm(u8),
    /// A roll note, held until released.
    Roll { track: u8, degree: i16 },
    /// An audition.
    Preview,
}

#[derive(Clone)]
struct Voice {
    data: Option<Arc<SampleData>>,
    position: f64,
    /// Source frames consumed per output frame.
    step: f64,
    velocity: f32,
    owner: Owner,
    age: u64,
    /// 1.0 while the voice plays, falling to 0.0 once it's released.
    fade: f32,
    /// How much `fade` drops each frame; 0.0 until the voice is released.
    fade_step: f32,
}

impl Voice {
    fn empty() -> Self {
        Self {
            data: None,
            position: 0.0,
            step: 1.0,
            velocity: 0.0,
            owner: Owner::Rhythm(0),
            age: 0,
            fade: 1.0,
            fade_step: 0.0,
        }
    }

    fn is_releasing(&self) -> bool {
        self.fade_step > 0.0
    }

    fn release(&mut self, samples: f32) {
        if self.data.is_some() && !self.is_releasing() {
            self.fade_step = 1.0 / samples.max(1.0);
        }
    }
}

/// One rendered frame, split so an audition can be heard but not recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SamplerFrame {
    /// Rhythm hits and roll notes: part of the piece.
    pub mix: f32,
    /// Auditions.
    pub preview: f32,
}

pub struct Sampler {
    voices: [Voice; MAX_SAMPLE_VOICES],
    table: Box<[Option<Arc<SampleData>>]>,
    sample_rate: f32,
    age: u64,
}

impl Sampler {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        Self {
            voices: std::array::from_fn(|_| Voice::empty()),
            table: (0..MAX_SAMPLES).map(|_| None).collect(),
            sample_rate,
            age: 0,
        }
    }

    /// Puts a sample into slot `id` (or clears it), returning what was there.
    pub fn set_sample(
        &mut self,
        id: u16,
        data: Option<Arc<SampleData>>,
    ) -> Option<Arc<SampleData>> {
        let slot = self.table.get_mut(id as usize)?;
        std::mem::replace(slot, data)
    }

    pub fn sample(&self, id: u16) -> Option<&Arc<SampleData>> {
        self.table.get(id as usize).and_then(Option::as_ref)
    }

    /// Starts sample `id` on a track bus. `rate` scales playback: 1.0 is the
    /// sample's own pitch, 2.0 an octave up.
    pub fn trigger(
        &mut self,
        bus: u8,
        id: u16,
        rate: f64,
        velocity: f32,
        retire: &mut impl FnMut(Arc<SampleData>),
    ) {
        if let Some(data) = self.sample(id).cloned() {
            self.start(Owner::Rhythm(bus), data, rate, velocity, retire);
        }
    }

    /// Starts a roll note: sample `id` at `rate`, held until
    /// [`Self::note_off`] for the same track and degree.
    pub fn note_on(
        &mut self,
        track: u8,
        degree: i16,
        id: u16,
        rate: f64,
        velocity: f32,
        retire: &mut impl FnMut(Arc<SampleData>),
    ) {
        if let Some(data) = self.sample(id).cloned() {
            self.start(Owner::Roll { track, degree }, data, rate, velocity, retire);
        }
    }

    /// Ends a roll note with a short fade.
    pub fn note_off(&mut self, track: u8, degree: i16) {
        let samples = ROLL_RELEASE_SECS * self.sample_rate;
        for voice in &mut self.voices {
            if voice.owner == (Owner::Roll { track, degree }) {
                voice.release(samples);
            }
        }
    }

    /// Ends every roll note (on Stop, or when the tuning changes).
    pub fn release_rolls(&mut self) {
        let samples = ROLL_RELEASE_SECS * self.sample_rate;
        for voice in &mut self.voices {
            if matches!(voice.owner, Owner::Roll { .. }) {
                voice.release(samples);
            }
        }
    }

    /// Auditions a sample at its own pitch. Any audition already playing
    /// fades out, so only one is heard at a time.
    pub fn preview(&mut self, data: Arc<SampleData>, retire: &mut impl FnMut(Arc<SampleData>)) {
        self.stop_preview();
        self.start(Owner::Preview, data, 1.0, PREVIEW_GAIN, retire);
    }

    /// Fades out the audition, if one is playing.
    pub fn stop_preview(&mut self) {
        let samples = PREVIEW_FADE_SECS * self.sample_rate;
        for voice in &mut self.voices {
            if voice.owner == Owner::Preview {
                voice.release(samples);
            }
        }
    }

    /// Puts a sample on a voice: a free one, else the oldest one already
    /// fading, else the oldest.
    fn start(
        &mut self,
        owner: Owner,
        data: Arc<SampleData>,
        rate: f64,
        velocity: f32,
        retire: &mut impl FnMut(Arc<SampleData>),
    ) {
        if data.is_empty() {
            retire(data);
            return;
        }
        self.age = self.age.wrapping_add(1);
        let oldest = |releasing_only: bool| {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, voice)| !releasing_only || voice.is_releasing())
                .min_by_key(|(_, voice)| voice.age)
                .map(|(index, _)| index)
        };
        let index = self
            .voices
            .iter()
            .position(|voice| voice.data.is_none())
            .or_else(|| oldest(true))
            .or_else(|| oldest(false))
            .unwrap_or(0);
        let voice = &mut self.voices[index];
        voice.step = (data.sample_rate as f64 / self.sample_rate as f64) * rate.max(0.0);
        voice.position = 0.0;
        voice.velocity = velocity.clamp(0.0, 1.0);
        voice.owner = owner;
        voice.age = self.age;
        voice.fade = 1.0;
        voice.fade_step = 0.0;
        if let Some(previous) = voice.data.replace(data) {
            retire(previous);
        }
    }

    /// Drops every voice on a Rhythm bus (after its mute fade has completed).
    pub fn kill_bus(&mut self, bus: u8, retire: &mut impl FnMut(Arc<SampleData>)) {
        for voice in &mut self.voices {
            if voice.owner == Owner::Rhythm(bus)
                && let Some(data) = voice.data.take()
            {
                retire(data);
            }
        }
    }

    /// Renders one frame, scaling Rhythm voices by their bus gain. The sums
    /// aren't clipped here: the master stage and the recorder see the true
    /// level.
    pub fn render_frame(
        &mut self,
        bus_gains: &[f32],
        roll_gains: &[f32],
        retire: &mut impl FnMut(Arc<SampleData>),
    ) -> SamplerFrame {
        let mut frame = SamplerFrame::default();
        for voice in &mut self.voices {
            let Some(data) = voice.data.as_ref() else {
                continue;
            };
            let index = voice.position as usize;
            if index >= data.samples.len() || voice.fade <= 0.0 {
                if let Some(data) = voice.data.take() {
                    retire(data);
                }
                continue;
            }
            let fraction = (voice.position - index as f64) as f32;
            let current = data.samples[index];
            let next = data.samples.get(index + 1).copied().unwrap_or(0.0);
            let value = (current + (next - current) * fraction) * voice.velocity * voice.fade;
            match voice.owner {
                Owner::Rhythm(bus) => {
                    let gain = bus_gains.get(bus as usize).copied().unwrap_or(1.0);
                    frame.mix += value * gain;
                }
                Owner::Roll { track, .. } => {
                    let gain = roll_gains.get(track as usize).copied().unwrap_or(1.0);
                    frame.mix += value * ROLL_GAIN * gain;
                }
                Owner::Preview => frame.preview += value,
            }
            voice.position += voice.step;
            if voice.fade_step > 0.0 {
                voice.fade = (voice.fade - voice.fade_step).max(0.0);
            }
        }
        frame
    }

    /// Renders one frame with auditions mixed in.
    pub fn render_with(
        &mut self,
        bus_gains: &[f32],
        retire: &mut impl FnMut(Arc<SampleData>),
    ) -> f32 {
        let frame = self.render_frame(bus_gains, &[], retire);
        frame.mix + frame.preview
    }

    pub fn is_idle(&self) -> bool {
        self.voices.iter().all(|voice| voice.data.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(frames: &[f32], rate: u32) -> Arc<SampleData> {
        Arc::new(SampleData {
            name: "test".to_string(),
            samples: Arc::new(frames.to_vec()),
            sample_rate: rate,
            source: None,
        })
    }

    fn sampler_with(data: Arc<SampleData>) -> Sampler {
        let mut sampler = Sampler::new(48_000.0);
        sampler.set_sample(0, Some(data));
        sampler
    }

    fn render(sampler: &mut Sampler) -> f32 {
        sampler.render_with(&[1.0; 8], &mut drop)
    }

    #[test]
    fn plays_once_then_goes_silent() {
        let mut sampler = sampler_with(sample(&[0.5, 0.25, 0.0, -0.25], 48_000));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        let rendered: Vec<f32> = (0..4).map(|_| render(&mut sampler)).collect();
        assert_eq!(rendered, vec![0.5, 0.25, 0.0, -0.25]);
        assert_eq!(render(&mut sampler), 0.0);
        assert!(sampler.is_idle());
    }

    #[test]
    fn resamples_from_the_source_rate() {
        // Source at half the output rate: each frame is held for two output frames.
        let mut sampler = sampler_with(sample(&[1.0, 0.0], 24_000));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        let rendered: Vec<f32> = (0..4).map(|_| render(&mut sampler)).collect();
        assert!((rendered[0] - 1.0).abs() < 1e-6);
        assert!((rendered[1] - 0.5).abs() < 1e-6);
        assert!((rendered[2] - 0.0).abs() < 1e-6);
        assert_eq!(rendered[3], 0.0);
    }

    #[test]
    fn rate_scales_pitch() {
        let mut sampler = sampler_with(sample(&[0.0, 0.5, 1.0, 0.5, 0.0], 48_000));
        // Double rate reads every second frame.
        sampler.trigger(0, 0, 2.0, 1.0, &mut drop);
        assert!((render(&mut sampler) - 0.0).abs() < 1e-6);
        assert!((render(&mut sampler) - 1.0).abs() < 1e-6);
        assert!((render(&mut sampler) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn voices_are_polyphonic_and_unclipped() {
        let mut sampler = sampler_with(sample(&[0.75; 8], 48_000));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        // Two voices at 0.75 sum to 1.5: the master stage decides on clipping.
        assert!((render(&mut sampler) - 1.5).abs() < 1e-6);
    }

    #[test]
    fn bus_gain_only_scales_its_own_voices() {
        let mut sampler = sampler_with(sample(&[0.5; 8], 48_000));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        sampler.trigger(3, 0, 1.0, 1.0, &mut drop);
        let gains = [0.0, 1.0, 1.0, 0.5, 1.0, 1.0, 1.0, 1.0];
        assert!((sampler.render_with(&gains, &mut drop) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn finished_samples_are_retired_not_dropped() {
        let data = sample(&[0.5], 48_000);
        let mut sampler = sampler_with(Arc::clone(&data));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        let mut retired = Vec::new();
        for _ in 0..3 {
            sampler.render_with(&[1.0; 8], &mut |arc| retired.push(arc));
        }
        assert_eq!(retired.len(), 1);
        let previous = sampler.set_sample(0, None);
        assert!(previous.is_some());
    }

    #[test]
    fn pitch_rate_follows_cents_in_any_tuning() {
        assert!((pitch_rate(Cents::C4, Cents::C4) - 1.0).abs() < 1e-12);
        assert!((pitch_rate(Cents(7200.0), Cents::C4) - 2.0).abs() < 1e-12);
        assert!((pitch_rate(Cents(4800.0), Cents::C4) - 0.5).abs() < 1e-12);
        // One step of 19-EDO above the root.
        let step = 1200.0 / 19.0;
        let expected = 2f64.powf(1.0 / 19.0);
        assert!((pitch_rate(Cents(6000.0 + step), Cents::C4) - expected).abs() < 1e-12);
        // Extreme shifts are capped, and nonsense falls back to the root.
        assert_eq!(pitch_rate(Cents(20_000.0), Cents::C4), MAX_RATE);
        assert_eq!(pitch_rate(Cents(-20_000.0), Cents::C4), MIN_RATE);
        assert_eq!(pitch_rate(Cents(f64::NAN), Cents::C4), 1.0);
    }

    #[test]
    fn roll_notes_hold_then_fade_by_degree() {
        let mut sampler = sampler_with(sample(&[1.0; 48_000], 48_000));
        sampler.note_on(2, 0, 0, 1.0, 1.0, &mut drop);
        sampler.note_on(2, 5, 0, 1.0, 1.0, &mut drop);
        assert!((render(&mut sampler) - 2.0 * ROLL_GAIN).abs() < 1e-6);
        // Releasing one degree leaves the other at full level.
        sampler.note_off(2, 5);
        let release = (ROLL_RELEASE_SECS * 48_000.0) as usize;
        let mut previous = f32::MAX;
        for _ in 0..release {
            let value = render(&mut sampler);
            assert!(value <= previous + 1e-6, "the fade never rises");
            previous = value;
        }
        for _ in 0..4 {
            render(&mut sampler);
        }
        assert!((render(&mut sampler) - ROLL_GAIN).abs() < 1e-6);
        // Another track's note-off doesn't touch this one.
        sampler.note_off(3, 0);
        assert!((render(&mut sampler) - ROLL_GAIN).abs() < 1e-6);
        sampler.release_rolls();
        for _ in 0..release + 4 {
            render(&mut sampler);
        }
        assert!(sampler.is_idle());
    }

    #[test]
    fn a_roll_note_is_not_cut_by_rhythm_mutes() {
        let mut sampler = sampler_with(sample(&[1.0; 64], 48_000));
        sampler.note_on(0, 0, 0, 1.0, 1.0, &mut drop);
        sampler.kill_bus(0, &mut drop);
        // Bus gains only scale Rhythm voices.
        let value = sampler.render_with(&[0.0; 8], &mut drop);
        assert!((value - ROLL_GAIN).abs() < 1e-6);
    }

    #[test]
    fn auditions_are_kept_apart_from_the_mix() {
        let mut sampler = sampler_with(sample(&[0.5; 64], 48_000));
        sampler.trigger(0, 0, 1.0, 1.0, &mut drop);
        sampler.preview(sample(&[1.0; 64], 48_000), &mut drop);
        let frame = sampler.render_frame(&[1.0; 8], &[], &mut drop);
        assert!((frame.mix - 0.5).abs() < 1e-6);
        assert!((frame.preview - PREVIEW_GAIN).abs() < 1e-6);
    }

    #[test]
    fn a_new_audition_fades_out_the_last_one() {
        let mut sampler = Sampler::new(48_000.0);
        sampler.preview(sample(&[1.0; 48_000], 48_000), &mut drop);
        render(&mut sampler);
        sampler.preview(sample(&[0.0; 48_000], 48_000), &mut drop);
        // The old audition ramps down rather than cutting off.
        let first = sampler.render_frame(&[1.0; 8], &[], &mut drop).preview;
        let second = sampler.render_frame(&[1.0; 8], &[], &mut drop).preview;
        assert!(first > 0.5 * PREVIEW_GAIN && second < first);
        let fade = (PREVIEW_FADE_SECS * 48_000.0) as usize;
        for _ in 0..fade + 2 {
            render(&mut sampler);
        }
        assert_eq!(sampler.render_frame(&[1.0; 8], &[], &mut drop).preview, 0.0);
        sampler.stop_preview();
        for _ in 0..fade + 2 {
            render(&mut sampler);
        }
        assert!(sampler.is_idle());
    }

    #[test]
    fn stealing_prefers_a_voice_that_is_fading() {
        let mut sampler = sampler_with(sample(&[1.0; 48_000], 48_000));
        for degree in 0..MAX_SAMPLE_VOICES as i16 {
            sampler.note_on(0, degree, 0, 1.0, 1.0, &mut drop);
        }
        // The newest note is fading; a new one takes its voice, not degree 0's.
        sampler.note_off(0, MAX_SAMPLE_VOICES as i16 - 1);
        sampler.note_on(1, 0, 0, 1.0, 1.0, &mut drop);
        assert!(sampler.voices.iter().any(|voice| voice.owner
            == (Owner::Roll {
                track: 0,
                degree: 0
            })));
    }
}
