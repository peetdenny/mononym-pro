//! Polyphonic one-shot sample playback. Voices hold `Arc<SampleData>`, so
//! triggering never allocates; resampling is linear interpolation from the
//! sample's rate to the output rate.

use std::sync::Arc;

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
    bank: Vec<Arc<SampleData>>,
    sample_rate: f32,
    age: u64,
}

impl Sampler {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sample_rate.max(1.0);
        Self {
            voices: std::array::from_fn(|_| Voice::empty()),
            bank: Vec::with_capacity(32),
            sample_rate,
            age: 0,
        }
    }

    pub fn set_bank(&mut self, bank: Vec<Arc<SampleData>>) {
        self.bank = bank;
    }

    pub fn bank(&self) -> &[Arc<SampleData>] {
        &self.bank
    }

    /// Starts one pad (an index into the bank) by name. `rate` scales
    /// playback: 1.0 is the sample's own pitch, 2.0 an octave up.
    pub fn trigger_named(&mut self, name: Option<&str>, rate: f64, velocity: f32) {
        let Some(name) = name else { return };
        if let Some(pad) = self.bank.iter().position(|sample| sample.name == name) {
            self.trigger(pad, rate, velocity);
        }
    }

    /// Starts one pad (an index into the bank). The oldest voice is stolen
    /// when all are busy.
    pub fn trigger(&mut self, pad: usize, rate: f64, velocity: f32) {
        self.trigger_on_bus(0, pad, rate, velocity);
    }

    /// Triggers a pad on a track bus, so its gain can be ramped later.
    pub fn trigger_on_bus(&mut self, bus: u8, pad: usize, rate: f64, velocity: f32) {
        let Some(data) = self.bank.get(pad).cloned() else {
            return;
        };
        if data.is_empty() {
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
        voice.data = Some(data);
    }

    /// Drops every voice on a bus (after its mute fade has completed).
    pub fn kill_bus(&mut self, bus: u8) {
        for voice in &mut self.voices {
            if voice.bus == bus {
                voice.data = None;
            }
        }
    }

    pub fn render_sample(&mut self) -> f32 {
        self.render_with(&[1.0; 8])
    }

    /// Renders one frame, scaling each voice by its bus gain.
    pub fn render_with(&mut self, bus_gains: &[f32]) -> f32 {
        let mut mix = 0.0;
        for voice in &mut self.voices {
            let Some(data) = voice.data.as_ref() else {
                continue;
            };
            let index = voice.position as usize;
            if index >= data.samples.len() {
                voice.data = None;
                continue;
            }
            let fraction = (voice.position - index as f64) as f32;
            let current = data.samples[index];
            let next = data.samples.get(index + 1).copied().unwrap_or(0.0);
            let gain = bus_gains.get(voice.bus as usize).copied().unwrap_or(1.0);
            mix += (current + (next - current) * fraction) * voice.velocity * gain;
            voice.position += voice.step;
        }
        mix.clamp(-1.0, 1.0)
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

    #[test]
    fn plays_once_then_goes_silent() {
        let mut sampler = Sampler::new(48_000.0);
        sampler.set_bank(vec![sample(&[0.5, 0.25, 0.0, -0.25], 48_000)]);
        sampler.trigger(0, 1.0, 1.0);
        let rendered: Vec<f32> = (0..4).map(|_| sampler.render_sample()).collect();
        assert_eq!(rendered, vec![0.5, 0.25, 0.0, -0.25]);
        assert_eq!(sampler.render_sample(), 0.0);
        assert!(sampler.is_idle());
    }

    #[test]
    fn resamples_from_the_source_rate() {
        let mut sampler = Sampler::new(48_000.0);
        // Source at half the output rate: each frame is held for two output frames.
        sampler.set_bank(vec![sample(&[1.0, 0.0], 24_000)]);
        sampler.trigger(0, 1.0, 1.0);
        let rendered: Vec<f32> = (0..4).map(|_| sampler.render_sample()).collect();
        assert!((rendered[0] - 1.0).abs() < 1e-6);
        assert!((rendered[1] - 0.5).abs() < 1e-6);
        assert!((rendered[2] - 0.0).abs() < 1e-6);
        assert_eq!(rendered[3], 0.0);
    }

    #[test]
    fn rate_scales_pitch() {
        let mut sampler = Sampler::new(48_000.0);
        sampler.set_bank(vec![sample(&[0.0, 0.5, 1.0, 0.5, 0.0], 48_000)]);
        // Double rate reads every second frame.
        sampler.trigger(0, 2.0, 1.0);
        assert!((sampler.render_sample() - 0.0).abs() < 1e-6);
        assert!((sampler.render_sample() - 1.0).abs() < 1e-6);
        assert!((sampler.render_sample() - 0.0).abs() < 1e-6);
    }

    #[test]
    fn voices_are_polyphonic() {
        let mut sampler = Sampler::new(48_000.0);
        sampler.set_bank(vec![sample(&[0.5; 8], 48_000)]);
        sampler.trigger(0, 1.0, 1.0);
        sampler.trigger(0, 1.0, 1.0);
        // Two voices at 0.5 sum to 1.0 on the first frame.
        assert!((sampler.render_sample() - 1.0).abs() < 1e-6);
    }
}
