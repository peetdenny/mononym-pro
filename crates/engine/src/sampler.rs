//! Polyphonic one-shot sample playback. Samples live in a fixed table
//! indexed by id; voices hold `Arc<SampleData>`, so triggering never
//! allocates. Resampling is linear interpolation from the sample's rate to
//! the output rate.
//!
//! Nothing here frees memory: every `Arc` the sampler lets go of is handed
//! to a `retire` callback, which the engine sends back to the UI thread.

use std::sync::Arc;

use crate::command::MAX_SAMPLES;
use crate::samples::SampleData;

const MAX_SAMPLE_VOICES: usize = 16;

#[derive(Clone)]
struct Voice {
    data: Option<Arc<SampleData>>,
    position: f64,
    /// Source frames consumed per output frame.
    step: f64,
    velocity: f32,
    /// Track bus the voice belongs to; its gain is applied at render time.
    bus: u8,
    age: u64,
}

impl Voice {
    fn empty() -> Self {
        Self {
            data: None,
            position: 0.0,
            step: 1.0,
            velocity: 0.0,
            bus: 0,
            age: 0,
        }
    }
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
    /// sample's own pitch, 2.0 an octave up. The oldest voice is stolen when
    /// all are busy.
    pub fn trigger(
        &mut self,
        bus: u8,
        id: u16,
        rate: f64,
        velocity: f32,
        retire: &mut impl FnMut(Arc<SampleData>),
    ) {
        let Some(data) = self.sample(id).cloned() else {
            return;
        };
        if data.is_empty() {
            retire(data);
            return;
        }
        self.age = self.age.wrapping_add(1);
        let index = self
            .voices
            .iter()
            .position(|voice| voice.data.is_none())
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, voice)| voice.age)
                    .map(|(index, _)| index)
                    .unwrap_or(0)
            });
        let voice = &mut self.voices[index];
        voice.step = (data.sample_rate as f64 / self.sample_rate as f64) * rate.max(0.0);
        voice.position = 0.0;
        voice.velocity = velocity.clamp(0.0, 1.0);
        voice.bus = bus;
        voice.age = self.age;
        if let Some(previous) = voice.data.replace(data) {
            retire(previous);
        }
    }

    /// Drops every voice on a bus (after its mute fade has completed).
    pub fn kill_bus(&mut self, bus: u8, retire: &mut impl FnMut(Arc<SampleData>)) {
        for voice in &mut self.voices {
            if voice.bus == bus
                && let Some(data) = voice.data.take()
            {
                retire(data);
            }
        }
    }

    /// Renders one frame, scaling each voice by its bus gain. The sum isn't
    /// clipped here: the master stage and the recorder see the true level.
    pub fn render_with(
        &mut self,
        bus_gains: &[f32],
        retire: &mut impl FnMut(Arc<SampleData>),
    ) -> f32 {
        let mut mix = 0.0;
        for voice in &mut self.voices {
            let Some(data) = voice.data.as_ref() else {
                continue;
            };
            let index = voice.position as usize;
            if index >= data.samples.len() {
                if let Some(data) = voice.data.take() {
                    retire(data);
                }
                continue;
            }
            let fraction = (voice.position - index as f64) as f32;
            let current = data.samples[index];
            let next = data.samples.get(index + 1).copied().unwrap_or(0.0);
            let gain = bus_gains.get(voice.bus as usize).copied().unwrap_or(1.0);
            mix += (current + (next - current) * fraction) * voice.velocity * gain;
            voice.position += voice.step;
        }
        mix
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
}
