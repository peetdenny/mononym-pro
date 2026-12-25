//! Works out what a sample needs to play held chords: its pitch, whether its
//! sound stays strong enough to hold, and which part can repeat.
//!
//! This runs on the UI thread. The audio thread only gets the small, copyable
//! [`HoldLoop`].

use mononym_core::tuning::Cents;

use crate::samples::SampleData;

/// Loudness is measured over windows this long.
const WINDOW_SECS: f32 = 0.040;
/// Shorter sounds are hits, not something to hold.
const MIN_STEADY_SECS: f32 = 0.4;
/// How much of its loudness a steady sound keeps from its first half to its
/// second.
const MIN_STEADY_RATIO: f32 = 0.63;
const MIN_LOOP_SECS: f32 = 0.08;
const MAX_BLEND_SECS: f32 = 0.25;
/// How far the loop's end moves to line up with its start: one cycle of a
/// 50 Hz note.
const ALIGN_SECS: f32 = 0.020;
const LOWEST_HZ: f32 = 50.0;
const HIGHEST_HZ: f32 = 2200.0;
/// How much a frame may differ from itself one cycle later and still count
/// as having a pitch (0 is a perfect repeat).
const PITCH_THRESHOLD: f32 = 0.15;

/// The part of a sample that repeats while a note is held, in frames. The
/// last `blend` frames before `end` fade into the ones before `start`, so
/// jumping from `end` to `start` can't be heard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoldLoop {
    pub start: u32,
    pub end: u32,
    pub blend: u32,
    /// How alike the two blended parts are, from 0.0 to 1.0. Unlike parts
    /// need more gain mid-blend to keep the level even.
    pub match_quality: f32,
}

impl HoldLoop {
    /// The loop, if it fits a sample of `frames` frames.
    pub(crate) fn fits(self, frames: usize) -> bool {
        self.start < self.end
            && self.blend <= self.start
            && self.blend <= self.end - self.start
            && self.end as usize <= frames
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SampleAnalysis {
    /// The pitch it was recorded at, or `None` if it has no clear one.
    pub pitch: Option<Cents>,
    /// Whether it stays strong enough to hold without pulsing.
    pub steady: bool,
    /// The part to repeat, or `None` if it's too short to have one.
    pub hold: Option<HoldLoop>,
}

pub fn analyse(sample: &SampleData) -> SampleAnalysis {
    let rate = sample.sample_rate.max(1) as f32;
    let samples = sample.samples.as_slice();
    let Some((from, to)) = body(samples, rate) else {
        return SampleAnalysis::default();
    };
    SampleAnalysis {
        pitch: pitch(&samples[from..to], rate),
        steady: is_steady(&samples[from..to], rate),
        hold: hold_loop(samples, from, to, rate),
    }
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
    (sum / samples.len().max(1) as f32).sqrt()
}

/// The sounding part: from where it gets going to where it has died away.
fn body(samples: &[f32], rate: f32) -> Option<(usize, usize)> {
    let window = ((WINDOW_SECS * rate) as usize).max(1);
    let levels: Vec<f32> = samples.chunks(window).map(rms).collect();
    let loudest = levels.iter().copied().fold(0.0, f32::max);
    if loudest <= 0.0 {
        return None;
    }
    let first = levels.iter().position(|level| *level >= loudest * 0.5)?;
    let last = levels.iter().rposition(|level| *level >= loudest * 0.1)?;
    Some((first * window, ((last + 1) * window).min(samples.len())))
}

fn is_steady(body: &[f32], rate: f32) -> bool {
    let part = |from: f32, to: f32| {
        let at = |share: f32| (share * body.len() as f32) as usize;
        rms(&body[at(from)..at(to)])
    };
    body.len() as f32 >= MIN_STEADY_SECS * rate
        && part(0.6, 0.8) >= MIN_STEADY_RATIO * part(0.2, 0.4)
}

/// Picks a loop in the middle of the body, then moves its end to where the
/// waveform best matches the start.
fn hold_loop(samples: &[f32], from: usize, to: usize, rate: f32) -> Option<HoldLoop> {
    let length = to - from;
    let start = from + length * 3 / 10;
    let end = from + length * 17 / 20;
    let align = ((ALIGN_SECS * rate) as usize).min((end - start) / 8);
    if ((end - start - 2 * align) as f32) < MIN_LOOP_SECS * rate {
        return None;
    }
    let blend = ((end - start) * 2 / 5)
        .min((MAX_BLEND_SECS * rate) as usize)
        .min(start);
    if blend == 0 {
        return None;
    }
    let target = &samples[start - blend..start];
    let score = |end: usize, stride: usize| {
        let (mut both, mut a, mut b) = (0.0f32, 0.0f32, 0.0f32);
        let candidate = &samples[end - blend..end];
        for (x, y) in target.iter().zip(candidate).step_by(stride) {
            both += x * y;
            a += x * x;
            b += y * y;
        }
        both / (a * b).sqrt().max(f32::MIN_POSITIVE)
    };
    let best = |ends: &mut dyn Iterator<Item = usize>, stride: usize| {
        ends.map(|end| (end, score(end, stride)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
    };
    // A rough pass, then every frame around the best place.
    let last = (end + align).min(samples.len());
    let (rough, _) = best(&mut (end - align..=last).step_by(4), 4)?;
    let (end, quality) = best(&mut (rough - 4..=(rough + 4).min(samples.len())), 1)?;
    Some(HoldLoop {
        start: start as u32,
        end: end as u32,
        blend: blend as u32,
        match_quality: quality.clamp(0.0, 1.0),
    })
}

/// The pitch most of the sound agrees on.
fn pitch(body: &[f32], rate: f32) -> Option<Cents> {
    // Enough detail for the highest note, and much quicker.
    let shrink = ((rate / 22_050.0) as usize).max(1);
    let small: Vec<f32> = body
        .chunks_exact(shrink)
        .map(|frames| frames.iter().sum::<f32>() / shrink as f32)
        .collect();
    let rate = rate / shrink as f32;
    let longest = (rate / LOWEST_HZ) as usize;
    let frame = longest * 3 + 2;
    if small.len() < frame {
        return None;
    }
    const FRAMES: usize = 9;
    let mut found: Vec<f64> = (0..FRAMES)
        .filter_map(|place| {
            let from = (small.len() - frame) * place / (FRAMES - 1);
            cycle_length(&small[from..from + frame], longest, rate)
        })
        .map(|cycle| Cents::from_hz(f64::from(rate) / cycle).0)
        .collect();
    found.sort_by(f64::total_cmp);
    let middle = *found.get(found.len() / 2)?;
    let agreeing = found
        .iter()
        .filter(|cents| (**cents - middle).abs() < 50.0)
        .count();
    (agreeing * 2 > FRAMES).then_some(Cents(middle))
}

/// One cycle's length in frames, by the YIN method: the first delay at which
/// the sound nearly repeats itself.
fn cycle_length(frame: &[f32], longest: usize, rate: f32) -> Option<f64> {
    let window = longest * 2;
    let shortest = ((rate / HIGHEST_HZ) as usize).max(2);
    let mut difference = vec![0.0f32; longest + 2];
    for (delay, sum) in difference.iter_mut().enumerate().skip(1) {
        *sum = frame[..window]
            .iter()
            .zip(&frame[delay..])
            .map(|(a, b)| (a - b) * (a - b))
            .sum();
    }
    let mut total = 0.0;
    let relative: Vec<f32> = difference
        .iter()
        .enumerate()
        .map(|(delay, value)| {
            total += value;
            if total > 0.0 {
                value * delay as f32 / total
            } else {
                1.0
            }
        })
        .collect();
    let mut delay = (shortest..=longest).find(|delay| relative[*delay] < PITCH_THRESHOLD)?;
    while delay < longest && relative[delay + 1] < relative[delay] {
        delay += 1;
    }
    let mut cycle = dip(&difference, delay);
    // Measuring over several cycles pins the length down more finely.
    let mut cycles = 1.0;
    while cycle * cycles * 2.0 + 2.0 < longest as f64 {
        cycles *= 2.0;
        let near = (cycle * cycles).round() as usize;
        let lowest = (near - 1..=near + 1)
            .min_by(|a, b| difference[*a].total_cmp(&difference[*b]))
            .unwrap_or(near);
        cycle = dip(&difference, lowest) / cycles;
    }
    Some(cycle)
}

/// Where a dip in `values` bottoms out, between whole numbers.
fn dip(values: &[f32], at: usize) -> f64 {
    let [before, here, after] = [values[at - 1], values[at], values[at + 1]].map(f64::from);
    let bend = before - 2.0 * here + after;
    let shift = if bend > 0.0 {
        ((before - after) / (2.0 * bend)).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    at as f64 + shift
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;

    pub(crate) fn data(rate: u32, seconds: f32, mut wave: impl FnMut(f32) -> f32) -> SampleData {
        let frames = (seconds * rate as f32) as usize;
        SampleData {
            name: "test".to_string(),
            samples: Arc::new((0..frames).map(|i| wave(i as f32 / rate as f32)).collect()),
            sample_rate: rate,
            source: None,
        }
    }

    /// A tone with a few harmonics, louder than its first one.
    pub(crate) fn tone(hz: f32, time: f32) -> f32 {
        let part = |n: f32| (std::f32::consts::TAU * ((hz * n * time) % 1.0)).sin();
        0.3 * part(1.0) + 0.4 * part(2.0) + 0.2 * part(3.0)
    }

    fn noise() -> impl FnMut(f32) -> f32 {
        let mut seed = 1u32;
        move |_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32_768.0 - 1.0
        }
    }

    #[test]
    fn pitch_is_found_to_a_few_cents() {
        for rate in [22_050, 44_100, 48_000, 96_000] {
            for cents in [3650.0, 4812.0, 6000.0, 6933.0, 8421.0] {
                let hz = Cents(cents).hz() as f32;
                let sample = data(rate, 1.0, |time| tone(hz, time));
                let found = analyse(&sample).pitch.expect("a clear pitch").0;
                assert!(
                    (found - cents).abs() < 4.0,
                    "{found}, not {cents} at {rate}"
                );
            }
        }
    }

    #[test]
    fn noise_and_silence_have_no_pitch() {
        assert_eq!(analyse(&data(44_100, 1.0, noise())).pitch, None);
        assert_eq!(
            analyse(&data(44_100, 1.0, |_| 0.0)),
            SampleAnalysis::default()
        );
        assert_eq!(
            analyse(&data(44_100, 0.0, |_| 0.0)),
            SampleAnalysis::default()
        );
    }

    #[test]
    fn steady_sounds_hold_and_dying_ones_ring_out() {
        let steady = |time: f32| tone(220.0, time) * (time / 0.1).min(1.0);
        assert!(analyse(&data(44_100, 1.5, steady)).steady);
        // With silence before and after, and a swell.
        let swell = |time: f32| match time {
            0.5..2.5 => steady(time - 0.5) * (0.8 + 0.2 * (time * 5.0).sin()),
            _ => 0.0,
        };
        assert!(analyse(&data(44_100, 3.0, swell)).steady);
        for fade in [0.1, 0.4, 1.5] {
            let pluck = |time: f32| tone(220.0, time) * (-time / fade).exp();
            assert!(!analyse(&data(44_100, 4.0, pluck)).steady, "{fade}");
        }
        assert!(!analyse(&data(44_100, 0.2, steady)).steady);
    }

    #[test]
    fn a_loop_lines_up_with_its_start() {
        for hz in [65.4, 233.1, 700.0] {
            let sample = data(44_100, 1.0, |time| tone(hz, time));
            let hold = analyse(&sample).hold.expect("a loop");
            assert!(hold.fits(sample.len()));
            assert!(hold.match_quality > 0.99, "{hz} Hz: {hold:?}");
        }
    }

    #[test]
    fn odd_samples_never_panic() {
        for frames in 0..400 {
            let sample = data(8000, frames as f32 / 200.0, noise());
            if let Some(hold) = analyse(&sample).hold {
                assert!(hold.fits(sample.len()));
            }
        }
        analyse(&data(1, 5.0, noise()));
    }
}
