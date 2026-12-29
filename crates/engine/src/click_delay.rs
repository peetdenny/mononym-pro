//! How late a recording is, worked out from the metronome clicks in it.
//!
//! The audio system says when sound goes out and comes in, but real speakers
//! and microphones add a delay it doesn't mention. Each click in a recording
//! shows how much. This runs on the UI thread, once, after a recording.

use crate::metronome::{BAR_HZ, BEAT_HZ, CLICK_SECS};

/// A click is looked for from this long before its beat…
const EARLIEST_SECS: f32 = 0.050;
/// …to this long after it, which is enough for Bluetooth.
const LATEST_SECS: f32 = 0.350;
/// How closely the delay is measured.
const STEP_SECS: f32 = 0.0002;
/// Clicks this close together agree.
const AGREE_SECS: f32 = 0.004;

/// The usual delay of the clicks after their beats, in seconds; negative if
/// they're early. `start` is the sample where the first beat, which begins a
/// bar, should be. `None` if the clicks can't be made out.
pub fn click_delay(
    samples: &[f32],
    start: usize,
    beats: usize,
    bpm: f64,
    rate: u32,
) -> Option<f32> {
    let rate_f = rate as f32;
    let beat_secs = 60.0 / bpm.max(1.0);
    // Never as far as the next beat, whose click could be taken for this one.
    let latest = LATEST_SECS.min(beat_secs as f32 - EARLIEST_SECS - CLICK_SECS);
    let bar_shape = shape(BAR_HZ, rate_f);
    let beat_shape = shape(BEAT_HZ, rate_f);
    let mut delays: Vec<f32> = (0..beats)
        .filter_map(|beat| {
            let at = start as f64 + beat as f64 * beat_secs * f64::from(rate);
            let shape = if beat % 4 == 0 {
                &bar_shape
            } else {
                &beat_shape
            };
            let steps = ((latest + EARLIEST_SECS) / STEP_SECS) as usize;
            let mut best = (0.0f32, 0.0f32);
            for step in 0..steps {
                let delay = step as f32 * STEP_SECS - EARLIEST_SECS;
                let from = at + f64::from(delay * rate_f);
                if from < 0.0 {
                    continue;
                }
                let from = from.round() as usize;
                let Some(heard) = samples.get(from..from + shape.len()) else {
                    break;
                };
                let strength = likeness(heard, shape);
                if strength > best.0 {
                    best = (strength, delay);
                }
            }
            (best.0 > 0.0).then_some(best.1)
        })
        .collect();
    delays.sort_by(f32::total_cmp);
    let middle = *delays.get(delays.len() / 2)?;
    // Noise is loudest anywhere, but clicks are all late by the same amount.
    let agreeing: Vec<f32> = delays
        .into_iter()
        .filter(|delay| (delay - middle).abs() <= AGREE_SECS)
        .collect();
    (agreeing.len() * 4 >= beats * 3).then(|| agreeing.iter().sum::<f32>() / agreeing.len() as f32)
}

/// A click as a pair of waves a quarter turn apart, so that it's recognised
/// whatever the speaker and microphone do to its phase.
fn shape(hz: f32, rate: f32) -> Vec<(f32, f32)> {
    let length = (CLICK_SECS * rate) as usize;
    (0..length)
        .map(|index| {
            let left = 1.0 - index as f32 / length as f32;
            let (sin, cos) = (std::f32::consts::TAU * hz * index as f32 / rate).sin_cos();
            let level = left * left * left;
            (sin * level, cos * level)
        })
        .collect()
}

fn likeness(heard: &[f32], shape: &[(f32, f32)]) -> f32 {
    let (sin, cos) = heard
        .iter()
        .zip(shape)
        .fold((0.0, 0.0), |(sin, cos), (sample, wave)| {
            (sin + sample * wave.0, cos + sample * wave.1)
        });
    sin.hypot(cos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metronome::Metronome;

    fn noise(length: usize, level: f32) -> Vec<f32> {
        let mut seed = 1u32;
        (0..length)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * level
            })
            .collect()
    }

    /// Two bars of clicks, each `delay` late, starting at 48,000.
    fn clicks(delay: f32, bpm: f64, rate: u32, room: f32) -> Vec<f32> {
        let beat = 60.0 / bpm * f64::from(rate);
        let mut samples = noise(48_000 + (beat * 8.0) as usize + 100, room);
        for index in 0..8 {
            let mut click = Metronome::new(rate as f32);
            click.set(true, 0.3);
            click.click(index % 4 == 0);
            let at = 48_000.0 + index as f64 * beat + f64::from(delay) * f64::from(rate);
            for sample in samples.iter_mut().skip(at as usize).take(4_000) {
                *sample += click.next_sample();
            }
        }
        samples
    }

    #[test]
    fn measures_how_late_the_clicks_are() {
        for (delay, bpm, rate) in [
            (0.035, 120.0, 48_000),
            (0.0, 120.0, 44_100),
            (-0.012, 90.0, 48_000),
            (0.220, 120.0, 48_000),
            (0.035, 300.0, 44_100),
        ] {
            let samples = clicks(delay, bpm, rate, 0.05);
            let measured = click_delay(&samples, 48_000, 8, bpm, rate).unwrap();
            assert!((measured - delay).abs() < 0.001, "{delay} was {measured}");
        }
    }

    #[test]
    fn a_noise_over_a_click_or_two_does_no_harm() {
        let mut samples = clicks(0.035, 120.0, 48_000, 0.01);
        // Two beats are drowned out.
        let bang = noise(20_000, 1.0);
        for from in [70_000, 140_000] {
            for (sample, bang) in samples[from..].iter_mut().zip(&bang) {
                *sample += bang;
            }
        }
        let measured = click_delay(&samples, 48_000, 8, 120.0, 48_000).unwrap();
        assert!((measured - 0.035).abs() < 0.001, "{measured}");
    }

    #[test]
    fn says_nothing_when_the_clicks_cannot_be_heard() {
        let silence = vec![0.0; 250_000];
        assert_eq!(click_delay(&silence, 48_000, 8, 120.0, 48_000), None);
        let room = noise(250_000, 0.1);
        assert_eq!(click_delay(&room, 48_000, 8, 120.0, 48_000), None);
        assert_eq!(click_delay(&[], 48_000, 8, 120.0, 48_000), None);
    }
}
