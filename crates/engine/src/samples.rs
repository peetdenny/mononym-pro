//! Loading sample banks from disk.
//!
//! Decoding happens on the UI thread; the audio thread only ever receives
//! `Arc<SampleData>`, so a bank load never blocks the callback.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// File extensions we try to decode when scanning a bank folder.
pub const SAMPLE_EXTENSIONS: [&str; 7] = ["wav", "wave", "flac", "mp3", "ogg", "aif", "aiff"];

#[derive(Debug, thiserror::Error)]
pub enum SampleLoadError {
    #[error("could not read {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("could not decode {path}: {message}")]
    Decode { path: String, message: String },
    #[error("no decodable samples in {0}")]
    Empty(String),
}

/// One decoded sample: mono, peak-normalized, at its original rate.
/// Resampling to the output rate happens at playback time.
#[derive(Clone)]
pub struct SampleData {
    pub name: String,
    pub samples: Arc<Vec<f32>>,
    pub sample_rate: u32,
    /// The file this sample was decoded from, when it came from disk.
    pub source: Option<PathBuf>,
}

impl std::fmt::Debug for SampleData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SampleData")
            .field("name", &self.name)
            .field("frames", &self.samples.len())
            .field("sample_rate", &self.sample_rate)
            .finish()
    }
}

impl SampleData {
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / self.sample_rate.max(1) as f32
    }
}

fn decode_error(path: &Path, message: impl ToString) -> SampleLoadError {
    SampleLoadError::Decode {
        path: path.display().to_string(),
        message: message.to_string(),
    }
}

/// Decodes one audio file to mono f32 samples, peak-normalized.
pub fn load_sample(path: &Path) -> Result<SampleData, SampleLoadError> {
    let (mut mono, sample_rate) = decode_mono(path)?;
    normalize(&mut mono);
    Ok(sample_data(path, mono, sample_rate))
}

/// Brings a sample to the loudness every loaded sample has.
pub fn normalize(samples: &mut [f32]) {
    let peak = samples
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    if peak > 0.0 {
        let gain = 0.9 / peak;
        for sample in samples {
            *sample *= gain;
        }
    }
}

/// Decodes a recorded take to mono f32 samples at its own level (no
/// normalising), so playback is true to what was recorded. Meant to be run
/// off the UI thread for long files.
pub fn load_take(path: &Path) -> Result<SampleData, SampleLoadError> {
    let (mono, sample_rate) = decode_mono(path)?;
    Ok(sample_data(path, mono, sample_rate))
}

fn sample_data(path: &Path, mono: Vec<f32>, sample_rate: u32) -> SampleData {
    SampleData {
        name: path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sample".to_string()),
        samples: Arc::new(mono),
        sample_rate,
        source: Some(path.to_path_buf()),
    }
}

fn decode_mono(path: &Path) -> Result<(Vec<f32>, u32), SampleLoadError> {
    let file = Box::new(File::open(path).map_err(|source| SampleLoadError::Io {
        path: path.display().to_string(),
        source,
    })?);
    let stream = MediaSourceStream::new(file, Default::default());

    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| decode_error(path, err))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| decode_error(path, "no audio track"))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| decode_error(path, "unsupported codec"))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|err| decode_error(path, err))?;

    let mut mono = Vec::new();
    let mut sample_rate = 0u32;
    loop {
        match format.next_packet() {
            Ok(Some(packet)) => {
                if packet.track_id != track_id {
                    continue;
                }
                match decoder.decode(&packet) {
                    Ok(buffer) => {
                        sample_rate = buffer.spec().rate();
                        let channels = buffer.spec().channels().count().max(1);
                        let mut interleaved = vec![0.0f32; buffer.samples_interleaved()];
                        buffer.copy_to_slice_interleaved(&mut interleaved);
                        mono.extend(
                            interleaved
                                .chunks(channels)
                                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
                        );
                    }
                    Err(Error::DecodeError(_)) => continue,
                    Err(err) => return Err(decode_error(path, err)),
                }
            }
            Ok(None) => break,
            Err(err) => return Err(decode_error(path, err)),
        }
    }

    if mono.is_empty() || sample_rate == 0 {
        return Err(SampleLoadError::Empty(path.display().to_string()));
    }
    Ok((mono, sample_rate))
}

/// Whether a file has an extension Mononym tries to decode.
pub fn is_sample_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            SAMPLE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
        .unwrap_or(false)
}

/// Decodes every supported file in a folder, sorted by name. Files that fail
/// to decode are skipped with a printed warning.
pub fn load_bank(dir: &Path) -> Result<Vec<Arc<SampleData>>, SampleLoadError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SampleLoadError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_sample_file(path))
        .collect();
    paths.sort();

    let mut bank = Vec::with_capacity(paths.len());
    for path in paths {
        match load_sample(&path) {
            Ok(sample) => bank.push(Arc::new(sample)),
            Err(err) => eprintln!("mononym: skipping sample: {err}"),
        }
    }
    if bank.is_empty() {
        return Err(SampleLoadError::Empty(dir.display().to_string()));
    }
    Ok(bank)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a minimal 16-bit PCM WAV with a sine wave.
    fn write_wav(path: &Path, sample_rate: u32, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn loads_and_normalizes_a_wav() {
        let dir = std::env::temp_dir().join(format!("mononym-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hat.wav");
        let samples: Vec<i16> = (0..1000)
            .map(|i| (((i as f32) * 0.1).sin() * 8000.0) as i16)
            .collect();
        write_wav(&path, 44_100, &samples);

        let sample = load_sample(&path).unwrap();
        assert_eq!(sample.name, "hat");
        assert_eq!(sample.sample_rate, 44_100);
        assert_eq!(sample.len(), 1000);
        let peak = sample.samples.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!((peak - 0.9).abs() < 1e-3);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bank_is_sorted_and_skips_unknown_files() {
        let dir = std::env::temp_dir().join(format!("mononym-bank-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join("b.wav"), 48_000, &[0, 1000, 0, -1000]);
        write_wav(&dir.join("a.wav"), 48_000, &[0, 1000, 0, -1000]);
        std::fs::write(dir.join("notes.txt"), b"not audio").unwrap();

        let bank = load_bank(&dir).unwrap();
        assert_eq!(bank.len(), 2);
        assert_eq!(bank[0].name, "a");
        assert_eq!(bank[1].name, "b");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
