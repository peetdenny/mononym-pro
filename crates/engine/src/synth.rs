//! A small polyphonic synth with selectable waveforms and an ADSR envelope.
//! Saw and square are band-limited with polyBLEP; everything is computed per
//! sample, so microtonal pitches need no special handling.

use mononym_core::tuning::Cents;

use crate::command::{TrackNotes, pad_pitch};

/// Voices shared by every roll: room for two dense 16-note chords on each
/// of two rolls, or one ringing out while the next starts.
const MAX_VOICES: usize = 64;

/// The synth's output level above which the limiter turns it down.
const LIMIT_CEILING: f32 = 0.9;
/// How quickly the limiter lets the level back up once a peak has passed.
const LIMIT_RELEASE_SECS: f32 = 0.150;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Waveform {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
    Organ,
    Bell,
}

impl Waveform {
    pub const ALL: [Self; 6] = [
        Self::Sine,
        Self::Triangle,
        Self::Saw,
        Self::Square,
        Self::Organ,
        Self::Bell,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sine => "Sine",
            Self::Triangle => "Triangle",
            Self::Saw => "Saw",
            Self::Square => "Square",
            Self::Organ => "Organ",
            Self::Bell => "Bell",
        }
    }
}

/// The sounds a chord lane can make: soft, held and slow to fade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PadSound {
    /// Three slightly detuned saws behind a low-pass filter.
    #[default]
    Warm,
}

impl PadSound {
    pub const ALL: [Self; 1] = [Self::Warm];

    pub fn label(self) -> &'static str {
        match self {
            Self::Warm => "Warm",
        }
    }
}

/// Seconds a pad takes to fade in, and to fade out once released. The fade
/// out is longer, so one chord melts into the next.
const PAD_ATTACK_SECS: f32 = 0.30;
const PAD_RELEASE_SECS: f32 = 1.0;
/// How far the outer saws sit from the middle one, in cents.
const PAD_DETUNE_CENTS: f64 = 6.0;
const PAD_CUTOFF_HZ: f32 = 1100.0;

/// What a voice needs to play a pad: three oscillators and a filter.
#[derive(Clone, Copy)]
struct Pad {
    phases: [f32; 3],
    increments: [f32; 3],
    filter: LowPass,
}

impl Pad {
    /// A pad at `pitch`. The oscillators start out of step, so they beat
    /// gently from the first moment rather than starting with a buzz.
    fn new(pitch: Cents, sample_rate: f32) -> Self {
        let increment = |detune: f64| (pitch + Cents(detune)).hz() as f32 / sample_rate;
        Self {
            phases: [0.0, 0.37, 0.71],
            increments: [-PAD_DETUNE_CENTS, 0.0, PAD_DETUNE_CENTS].map(increment),
            filter: LowPass::new(PAD_CUTOFF_HZ, sample_rate),
        }
    }

    fn next(&mut self) -> f32 {
        let mut sum = 0.0;
        for (phase, increment) in self.phases.iter_mut().zip(self.increments) {
            sum += oscillate(Waveform::Saw, *phase, increment);
            *phase = (*phase + increment).fract();
        }
        self.filter.next(sum / 3.0)
    }
}

/// A gentle two-pole low-pass filter (a state-variable filter with no
/// resonance), which stays stable whatever it's fed.
#[derive(Clone, Copy)]
struct LowPass {
    a1: f32,
    a2: f32,
    a3: f32,
    first: f32,
    second: f32,
}

impl LowPass {
    fn new(cutoff: f32, sample_rate: f32) -> Self {
        let cutoff = cutoff.min(sample_rate * 0.45);
        let g = (std::f32::consts::PI * cutoff / sample_rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + std::f32::consts::SQRT_2));
        let a2 = g * a1;
        Self {
            a1,
            a2,
            a3: g * a2,
            first: 0.0,
            second: 0.0,
        }
    }

    fn next(&mut self, input: f32) -> f32 {
        let v3 = input - self.second;
        let v1 = self.a1 * self.first + self.a2 * v3;
        let v2 = self.second + self.a2 * self.first + self.a3 * v3;
        self.first = 2.0 * v1 - self.first;
        self.second = 2.0 * v2 - self.second;
        v2
    }
}

/// Band-limited step correction for discontinuities (polyBLEP).
fn poly_blep(phase: f32, increment: f32) -> f32 {
    let dt = increment.abs();
    if dt == 0.0 {
        return 0.0;
    }
    if phase < dt {
        let t = phase / dt;
        t + t - t * t - 1.0
    } else if phase > 1.0 - dt {
        let t = (phase - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

fn oscillate(waveform: Waveform, phase: f32, increment: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    match waveform {
        Waveform::Sine => (tau * phase).sin(),
        Waveform::Triangle => 1.0 - 4.0 * (phase - 0.5).abs(),
        Waveform::Saw => 2.0 * phase - 1.0 - poly_blep(phase, increment),
        Waveform::Square => {
            let naive = if phase < 0.5 { 1.0 } else { -1.0 };
            naive + poly_blep(phase, increment) - poly_blep((phase + 0.5).fract(), increment)
        }
        Waveform::Organ => {
            let angle = tau * phase;
            (angle.sin() + 0.5 * (2.0 * angle).sin() + 0.25 * (3.0 * angle).sin()) / 1.75
        }
        Waveform::Bell => {
            let modulator = (tau * 2.0 * phase).sin();
            (tau * phase + 2.5 * modulator).sin()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy)]
struct Envelope {
    stage: Stage,
    level: f32,
    attack_step: f32,
    decay_step: f32,
    sustain: f32,
    release_step: f32,
}

impl Envelope {
    fn new(sample_rate: f32) -> Self {
        let sustain = 0.55;
        Self {
            stage: Stage::Idle,
            level: 0.0,
            attack_step: 1.0 / (0.004 * sample_rate),
            decay_step: (1.0 - sustain) / (0.120 * sample_rate),
            sustain,
            release_step: 1.0 / (0.180 * sample_rate),
        }
    }

    /// The shape of a pad: slow in, nearly full while held, slow out.
    fn pad(sample_rate: f32) -> Self {
        let sustain = 0.9;
        Self {
            attack_step: 1.0 / (PAD_ATTACK_SECS * sample_rate),
            decay_step: (1.0 - sustain) / (0.5 * sample_rate),
            sustain,
            release_step: 1.0 / (PAD_RELEASE_SECS * sample_rate),
            ..Self::new(sample_rate)
        }
    }

    /// Takes on another shape without a jump in level.
    fn reshape(&mut self, shape: Self) {
        *self = Self {
            stage: self.stage,
            level: self.level,
            ..shape
        };
    }

    fn trigger(&mut self) {
        self.stage = Stage::Attack;
    }

    fn release(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    fn is_active(&self) -> bool {
        self.stage != Stage::Idle
    }

    fn level(&self) -> f32 {
        self.level
    }

    fn next(&mut self) -> f32 {
        match self.stage {
            Stage::Idle => 0.0,
            Stage::Attack => {
                self.level += self.attack_step;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
                self.level
            }
            Stage::Decay => {
                self.level -= self.decay_step;
                if self.level <= self.sustain {
                    self.level = self.sustain;
                    self.stage = Stage::Sustain;
                }
                self.level
            }
            Stage::Sustain => self.sustain,
            Stage::Release => {
                self.level -= self.release_step;
                if self.level <= 0.0 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
                self.level
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Voice {
    pitch: Cents,
    phase: f32,
    phase_inc: f32,
    velocity: f32,
    gate: bool,
    /// Which track (or input) triggered the voice, so releases don't cut
    /// another track playing the same pitch.
    source: u8,
    /// The roll degree this voice plays, so the sequencer can release it by
    /// degree even if the tuning changed while it sounded. `None` for notes
    /// played by pitch.
    degree: Option<i16>,
    waveform: Waveform,
    /// Set while the voice plays a pad instead of `waveform`.
    pad: Option<Pad>,
    env: Envelope,
    /// When the voice was last triggered, from the synth's note counter, so
    /// a full pool gives up its oldest note first.
    age: u64,
}

impl Voice {
    fn new(sample_rate: f32) -> Self {
        Self {
            pitch: Cents(0.0),
            phase: 0.0,
            phase_inc: 0.0,
            velocity: 0.0,
            gate: false,
            source: 0,
            degree: None,
            waveform: Waveform::Sine,
            pad: None,
            env: Envelope::new(sample_rate),
            age: 0,
        }
    }

    fn trigger(
        &mut self,
        source: u8,
        pitch: Cents,
        velocity: f32,
        waveform: Waveform,
        sample_rate: f32,
    ) {
        self.source = source;
        self.degree = None;
        self.pitch = pitch;
        self.velocity = velocity.clamp(0.0, 1.0);
        self.waveform = waveform;
        if self.pad.take().is_some() {
            self.env.reshape(Envelope::new(sample_rate));
        }
        self.gate = true;
        self.phase_inc = pitch.hz() as f32 / sample_rate;
        // Keep the phase: retriggering shouldn't click.
        self.env.trigger();
    }

    fn release(&mut self) {
        self.gate = false;
        self.env.release();
    }

    fn is_active(&self) -> bool {
        self.env.is_active()
    }

    fn next_sample(&mut self) -> f32 {
        let level = self.env.next();
        if !self.env.is_active() {
            return 0.0;
        }
        if let Some(pad) = &mut self.pad {
            // Squared, so the fade out tails off instead of stopping dead.
            return pad.next() * level * level * self.velocity;
        }
        let sample = oscillate(self.waveform, self.phase, self.phase_inc) * level * self.velocity;
        self.phase = (self.phase + self.phase_inc).fract();
        sample
    }
}

/// A peak limiter on the synth's output: it reacts at once to a peak above
/// [`LIMIT_CEILING`] and recovers smoothly, so a pile of voices gets
/// quieter instead of hard-clipping.
struct Limiter {
    /// The recent peak level, held and then decaying.
    envelope: f32,
    release: f32,
}

impl Limiter {
    fn new(sample_rate: f32) -> Self {
        Self {
            envelope: 0.0,
            release: (-1.0 / (LIMIT_RELEASE_SECS * sample_rate)).exp(),
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let peak = input.abs();
        self.envelope = if peak > self.envelope {
            peak
        } else {
            peak + (self.envelope - peak) * self.release
        };
        if self.envelope > LIMIT_CEILING {
            input * (LIMIT_CEILING / self.envelope)
        } else {
            input
        }
    }
}

pub struct Synth {
    voices: [Voice; MAX_VOICES],
    sample_rate: f32,
    gain: f32,
    /// Counts note starts, to age voices.
    notes_started: u64,
    limiter: Limiter,
}

impl Synth {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            voices: std::array::from_fn(|_| Voice::new(sample_rate)),
            sample_rate,
            // Headroom for many simultaneous voices.
            gain: 0.25,
            notes_started: 0,
            limiter: Limiter::new(sample_rate),
        }
    }

    pub fn note_on(&mut self, pitch: Cents, velocity: f32) {
        self.note_on_with(0, pitch, velocity, Waveform::Sine);
    }

    /// Starts a note tagged with a source (a track index, or any id), so a
    /// release from one source never cuts a note from another.
    pub fn note_on_from(&mut self, source: u8, pitch: Cents, velocity: f32) {
        self.note_on_with(source, pitch, velocity, Waveform::Sine);
    }

    pub fn note_on_with(&mut self, source: u8, pitch: Cents, velocity: f32, waveform: Waveform) {
        if let Some(voice) = self.voices.iter_mut().find(|voice| {
            voice.is_active()
                && voice.pitch == pitch
                && voice.source == source
                && voice.degree.is_none()
        }) {
            voice.trigger(source, pitch, velocity, waveform, self.sample_rate);
            voice.age = self.notes_started;
            self.notes_started += 1;
            return;
        }
        let index = self.free_voice();
        let voice = &mut self.voices[index];
        voice.trigger(source, pitch, velocity, waveform, self.sample_rate);
        voice.age = self.notes_started;
        self.notes_started += 1;
    }

    /// Starts a roll note. Each degree on a track is its own voice, so a
    /// chord holds every note; the same degree again retriggers its voice.
    pub fn note_on_degree(
        &mut self,
        source: u8,
        degree: i16,
        pitch: Cents,
        velocity: f32,
        waveform: Waveform,
    ) {
        let sample_rate = self.sample_rate;
        let held = self.voices.iter().position(|voice| {
            voice.is_active() && voice.source == source && voice.degree == Some(degree)
        });
        let index = held.unwrap_or_else(|| self.free_voice());
        let voice = &mut self.voices[index];
        voice.trigger(source, pitch, velocity, waveform, sample_rate);
        voice.degree = Some(degree);
        voice.age = self.notes_started;
        self.notes_started += 1;
    }

    /// Starts a chord note, found again by its degree like a roll note. A
    /// note the last chord also held swells instead of starting over.
    pub fn pad_on(
        &mut self,
        source: u8,
        degree: i16,
        pitch: Cents,
        velocity: f32,
        sound: PadSound,
    ) {
        let sample_rate = self.sample_rate;
        let held = self.voices.iter().position(|voice| {
            voice.is_active()
                && voice.source == source
                && voice.degree == Some(degree)
                && voice.pad.is_some()
        });
        let index = held.unwrap_or_else(|| self.free_voice());
        let voice = &mut self.voices[index];
        if held.is_none() {
            voice.pad = Some(match sound {
                PadSound::Warm => Pad::new(pitch, sample_rate),
            });
            voice.env = Envelope::pad(sample_rate);
        }
        voice.source = source;
        voice.degree = Some(degree);
        voice.pitch = pitch;
        voice.velocity = velocity.clamp(0.0, 1.0);
        voice.gate = true;
        voice.env.trigger();
        voice.age = self.notes_started;
        self.notes_started += 1;
    }

    /// Releases every note one track is holding.
    pub fn release_source(&mut self, source: u8) {
        for voice in &mut self.voices {
            if voice.is_active() && voice.gate && voice.source == source {
                voice.release();
            }
        }
    }

    /// Releases a roll note started by [`Self::note_on_degree`].
    pub fn note_off_degree(&mut self, source: u8, degree: i16) {
        for voice in &mut self.voices {
            if voice.is_active()
                && voice.gate
                && voice.source == source
                && voice.degree == Some(degree)
            {
                voice.release();
            }
        }
    }

    /// An idle voice, or else one to steal: the quietest note that's
    /// already ringing out, or failing that the oldest held note. New notes
    /// always sound; a just-started voice is never the one taken.
    fn free_voice(&self) -> usize {
        if let Some(index) = self.voices.iter().position(|voice| !voice.is_active()) {
            return index;
        }
        let released = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, voice)| !voice.gate)
            .min_by(|(_, a), (_, b)| a.env.level().total_cmp(&b.env.level()))
            .map(|(index, _)| index);
        released.unwrap_or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .min_by_key(|(_, voice)| voice.age)
                .map_or(0, |(index, _)| index)
        })
    }

    pub fn note_off(&mut self, pitch: Cents) {
        for voice in &mut self.voices {
            if voice.is_active() && voice.gate && voice.pitch == pitch {
                voice.release();
            }
        }
    }

    pub fn note_off_from(&mut self, source: u8, pitch: Cents) {
        for voice in &mut self.voices {
            if voice.is_active() && voice.gate && voice.pitch == pitch && voice.source == source {
                voice.release();
            }
        }
    }

    /// Voices still held down (not yet released), for tests.
    #[cfg(test)]
    pub(crate) fn held_voices(&self) -> usize {
        self.voices
            .iter()
            .filter(|voice| voice.is_active() && voice.gate)
            .count()
    }

    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.release();
        }
    }

    pub fn render_sample(&mut self) -> f32 {
        self.render_sample_with(&[])
    }

    /// Renders one sample, scaling each roll's notes by its bus gain in
    /// `roll_gains` (indexed by the roll's source). Notes played by pitch,
    /// and rolls past the end of the slice, play at full gain.
    pub fn render_sample_with(&mut self, roll_gains: &[f32]) -> f32 {
        let sum: f32 = self
            .voices
            .iter_mut()
            .map(|voice| {
                let gain = match voice.degree {
                    Some(_) => roll_gains
                        .get(voice.source as usize)
                        .copied()
                        .unwrap_or(1.0),
                    None => 1.0,
                };
                voice.next_sample() * gain
            })
            .sum();
        // The clamp is a last resort; the limiter keeps well inside it.
        self.limiter.process(sum * self.gain).clamp(-1.0, 1.0)
    }
}

/// Renders a chord clip once through, with its fade out, for listening to
/// it before it's used. Slow, so it never runs on the audio thread.
pub fn render_clip(notes: &TrackNotes, sound: PadSound, bpm: f64, sample_rate: u32) -> Vec<f32> {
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
    let length = at(notes.steps as usize) + (PAD_RELEASE_SECS * sample_rate as f32) as usize;
    let mut synth = Synth::new(rate as f32);
    (0..length)
        .map(|frame| {
            while let Some(note) = ends.next_if(|note| at(note.end()) <= frame) {
                synth.note_off_degree(0, note.degree);
            }
            while let Some(note) = starts.next_if(|note| at(note.start as usize) <= frame) {
                let pitch = pad_pitch(note.degree);
                synth.pad_on(0, note.degree, pitch, note.gain(), sound);
            }
            synth.render_sample()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_fades_in_holds_and_fades_out() {
        let mut synth = Synth::new(48_000.0);
        synth.pad_on(3, 0, Cents::C4, 1.0, PadSound::Warm);
        let mut peak = |frames: usize| {
            (0..frames)
                .map(|_| synth.render_sample().abs())
                .fold(0.0, f32::max)
        };
        let first = peak(480);
        peak(24_000);
        let held = peak(4800);
        assert!(first < held / 20.0, "starts softly ({first} of {held})");
        synth.note_off_degree(3, 0);
        let mut peak = |frames: usize| {
            (0..frames)
                .map(|_| synth.render_sample().abs())
                .fold(0.0, f32::max)
        };
        let fading = peak(4800);
        assert!(fading > held / 3.0, "still ringing ({fading} of {held})");
        peak(48_000);
        assert_eq!(peak(480), 0.0);
    }

    #[test]
    fn a_note_two_chords_share_swells_without_a_jump() {
        let mut synth = Synth::new(48_000.0);
        synth.pad_on(3, 0, Cents::C4, 1.0, PadSound::Warm);
        let mut last = 0.0;
        for _ in 0..48_000 {
            last = synth.render_sample();
        }
        synth.note_off_degree(3, 0);
        synth.pad_on(3, 0, Cents::C4, 1.0, PadSound::Warm);
        assert_eq!(synth.held_voices(), 1);
        for _ in 0..4800 {
            let next = synth.render_sample();
            assert!((next - last).abs() < 0.05, "jumped from {last} to {next}");
            last = next;
        }
    }

    #[test]
    fn a_rendered_clip_plays_each_chord_and_fades_out() {
        use crate::command::NoteEvent;
        let clip = TrackNotes::from_notes(
            32,
            &[
                NoteEvent::new(0, 16, 0, 100),
                NoteEvent::new(16, 16, 800, 100),
            ],
        );
        // Two bars at 120 BPM, then a second of fade.
        let sound = render_clip(&clip, PadSound::Warm, 120.0, 8000);
        assert_eq!(sound.len(), 5 * 8000);
        let peak = |from: usize, to: usize| {
            sound[from * 800..to * 800]
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        };
        assert!(peak(5, 15) > 0.05 && peak(25, 35) > 0.05);
        assert!(peak(49, 50) < peak(25, 35) / 20.0);
    }

    #[test]
    fn a_pad_voice_can_be_reused_by_a_roll() {
        let mut synth = Synth::new(48_000.0);
        for degree in 0..MAX_VOICES as i16 {
            synth.pad_on(3, degree, Cents::C4, 1.0, PadSound::Warm);
        }
        let _ = (0..480).map(|_| synth.render_sample()).count();
        synth.note_on_degree(0, 500, Cents::A4, 1.0, Waveform::Sine);
        assert_eq!(synth.voices.iter().filter(|v| v.pad.is_none()).count(), 1);
        synth.release_source(3);
        assert_eq!(synth.held_voices(), 1);
    }

    #[test]
    fn note_produces_audio_then_silence_after_release() {
        let mut synth = Synth::new(48_000.0);
        synth.note_on(Cents::A4, 1.0);
        let energy: f32 = (0..4800).map(|_| synth.render_sample().abs()).sum();
        assert!(energy > 1.0);
        synth.note_off(Cents::A4);
        let _ = (0..48_000).map(|_| synth.render_sample()).count();
        assert_eq!(synth.render_sample(), 0.0);
    }

    #[test]
    fn stolen_voice_when_all_busy() {
        let mut synth = Synth::new(48_000.0);
        for i in 0..(MAX_VOICES as i32 + 5) {
            synth.note_on(Cents(Cents::A4.0 + i as f64), 1.0);
        }
        // Still renders without panicking after voice stealing.
        assert!(synth.render_sample().is_finite());
    }

    #[test]
    fn every_waveform_renders_finite_audio() {
        for waveform in Waveform::ALL {
            let mut synth = Synth::new(48_000.0);
            synth.note_on_with(0, Cents::A4, 0.8, waveform);
            let energy: f32 = (0..4800)
                .map(|_| {
                    let sample = synth.render_sample();
                    assert!(sample.is_finite(), "{waveform:?} produced {sample}");
                    sample.abs()
                })
                .sum();
            assert!(energy > 1.0, "{waveform:?} was silent");
        }
    }

    #[test]
    fn band_limited_saw_stays_bounded() {
        let mut synth = Synth::new(48_000.0);
        synth.note_on_with(0, Cents(Cents::A4.0 + 2400.0), 1.0, Waveform::Saw);
        for _ in 0..48_000 {
            let sample = synth.render_sample();
            assert!(sample.abs() <= 1.0);
        }
    }

    #[test]
    fn release_is_scoped_to_its_source() {
        let mut synth = Synth::new(48_000.0);
        synth.note_on_with(0, Cents::A4, 1.0, Waveform::Sine);
        synth.note_on_with(1, Cents::A4, 1.0, Waveform::Sine);
        synth.note_off_from(0, Cents::A4);
        // Source 1 still holds a gated voice at the same pitch.
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.is_active() && voice.gate && voice.source == 1)
        );
    }

    #[test]
    fn degrees_are_separate_voices_and_release_by_degree() {
        let mut synth = Synth::new(48_000.0);
        synth.note_on_degree(0, 0, Cents::A4, 1.0, Waveform::Sine);
        synth.note_on_degree(0, 4, Cents(Cents::A4.0 + 400.0), 1.0, Waveform::Sine);
        assert_eq!(synth.held_voices(), 2);
        // Same degree again retriggers rather than stacking.
        synth.note_on_degree(0, 4, Cents(Cents::A4.0 + 400.0), 1.0, Waveform::Sine);
        assert_eq!(synth.held_voices(), 2);
        // Release finds the voice by degree, whatever pitch it plays now
        // (the tuning may have changed while it sounded).
        synth.note_off_degree(0, 4);
        assert_eq!(synth.held_voices(), 1);
        // Another track's degree 0 is its own voice.
        synth.note_on_degree(1, 0, Cents::A4, 1.0, Waveform::Sine);
        synth.note_off_degree(1, 0);
        assert_eq!(synth.held_voices(), 1);
    }

    #[test]
    fn a_full_pool_steals_the_oldest_voice_not_the_newest() {
        let mut synth = Synth::new(48_000.0);
        let extra = 8;
        let total = MAX_VOICES as i16 + extra;
        for degree in 0..total {
            let pitch = Cents(Cents::A4.0 + 10.0 * degree as f64);
            synth.note_on_degree(0, degree, pitch, 1.0, Waveform::Triangle);
        }
        let held = |degree: i16| {
            synth
                .voices
                .iter()
                .any(|voice| voice.is_active() && voice.gate && voice.degree == Some(degree))
        };
        assert!((total - extra..total).all(held), "every new note sounds");
        assert!((0..extra).all(|degree| !held(degree)), "the oldest go");
    }

    #[test]
    fn a_full_pool_steals_released_voices_before_held_ones() {
        let mut synth = Synth::new(48_000.0);
        for degree in 0..MAX_VOICES as i16 {
            synth.note_on_degree(0, degree, Cents::A4, 1.0, Waveform::Triangle);
        }
        let _ = (0..480).map(|_| synth.render_sample()).count();
        // The newest note is released, so it is the one to make room.
        let last = MAX_VOICES as i16 - 1;
        synth.note_off_degree(0, last);
        synth.note_on_degree(0, 100, Cents::A4, 1.0, Waveform::Triangle);
        assert_eq!(synth.held_voices(), MAX_VOICES);
        assert!(!synth.voices.iter().any(|voice| voice.degree == Some(last)));
    }

    #[test]
    fn many_voices_are_limited_rather_than_hard_clipped() {
        let mut synth = Synth::new(48_000.0);
        for degree in 0..24 {
            let pitch = Cents(Cents::A4.0 - 1200.0 + 100.0 * degree as f64);
            synth.note_on_degree(0, degree, pitch, 1.0, Waveform::Square);
        }
        let clamped = (0..48_000)
            .map(|_| synth.render_sample())
            .filter(|sample| sample.abs() >= 1.0)
            .count();
        assert_eq!(clamped, 0, "samples hit the hard clamp");
    }
}
