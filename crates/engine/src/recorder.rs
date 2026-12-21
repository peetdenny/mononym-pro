//! Recording the master output. The audio thread only copies interleaved
//! stereo frames into a lock-free ring buffer; a writer thread drains it and
//! writes a 32-bit float WAV. The audio thread never touches the disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, PopError, Producer, RingBuffer};

/// -60 dBFS, the tail threshold.
const TAIL_PEAK: f32 = 0.001;
/// The tail closes after this much quiet...
const TAIL_QUIET_MS: u64 = 250;
/// ...or after this much time, whichever comes first.
const TAIL_MAX_SECS: u64 = 3;

/// Everything the audio thread and the UI share about one take.
pub struct TakeShared {
    pub dropped_blocks: AtomicU64,
    pub frames: AtomicU64,
    pub peak: AtomicU32,
    pub finished: AtomicBool,
    /// Why the take stopped early, if it did.
    pub error: std::sync::Mutex<Option<String>>,
}

impl TakeShared {
    fn new() -> Self {
        Self {
            dropped_blocks: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            peak: AtomicU32::new(0),
            finished: AtomicBool::new(false),
            error: std::sync::Mutex::new(None),
        }
    }

    pub fn dropped_blocks(&self) -> u64 {
        self.dropped_blocks.load(Ordering::Relaxed)
    }

    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }

    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|error| error.clone())
    }
}

fn set_error(shared: &TakeShared, message: String) {
    if let Ok(mut error) = shared.error.lock() {
        *error = Some(message);
    }
}

/// The audio-thread end of a take.
pub struct Capture {
    producer: Producer<f32>,
    shared: Arc<TakeShared>,
    tail_quiet: u64,
    tail_total: u64,
    stopping: bool,
}

impl Capture {
    /// Two seconds of interleaved stereo f32 samples.
    pub fn buffer_samples(sample_rate: f64) -> usize {
        (sample_rate * 2.0 * 2.0) as usize
    }

    /// Feeds one interleaved stereo frame. Returns `true` once the take
    /// should close (tail elapsed or the writer is gone).
    pub fn push_frame(&mut self, left: f32, right: f32, sample_rate: f64) -> bool {
        if self.stopping {
            let peak = left.abs().max(right.abs());
            if peak > TAIL_PEAK {
                self.tail_quiet = 0;
            } else {
                self.tail_quiet += 1;
            }
            self.tail_total += 1;
            if self.tail_quiet >= (TAIL_QUIET_MS * sample_rate as u64 / 1000)
                || self.tail_total >= TAIL_MAX_SECS * sample_rate as u64
            {
                return true;
            }
        }
        if self.producer.is_abandoned() {
            return true;
        }
        // Push both channels together so the writer never sees a half frame.
        if self.producer.push_entire_slice(&[left, right]).is_err() {
            self.shared.dropped_blocks.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.shared.frames.fetch_add(1, Ordering::Relaxed);
        let peak = left.abs().max(right.abs());
        self.shared
            .peak
            .fetch_max(peak.to_bits(), Ordering::Relaxed);
        false
    }

    /// Starts the tail: capture continues until the output goes quiet.
    pub fn request_stop(&mut self) {
        self.stopping = true;
        self.tail_quiet = 0;
        self.tail_total = 0;
    }
}

/// The UI-side handle to a take being written.
pub struct Take {
    pub shared: Arc<TakeShared>,
    pub path: PathBuf,
    pub sample_rate: u32,
}

/// Creates the ring buffer and writer thread for a new take, writing to
/// `<name>.wav.part` until it closes cleanly.
pub fn start_capture(
    final_path: &Path,
    sample_rate: u32,
) -> Result<(Capture, Take), std::io::Error> {
    let part_path = part_path(final_path);
    if let Some(parent) = final_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Fail early if the file can't be created.
    drop(std::fs::File::create(&part_path)?);

    let (producer, consumer) = RingBuffer::new(Capture::buffer_samples(sample_rate as f64));
    let shared = Arc::new(TakeShared::new());
    let writer_shared = Arc::clone(&shared);
    let writer_part = part_path.clone();
    let writer_final = final_path.to_path_buf();
    std::thread::Builder::new()
        .name("mononym-writer".to_string())
        .spawn(move || {
            write_take(
                writer_part,
                writer_final,
                sample_rate,
                consumer,
                writer_shared,
            )
        })?;

    Ok((
        Capture {
            producer,
            shared: Arc::clone(&shared),
            tail_quiet: 0,
            tail_total: 0,
            stopping: false,
        },
        Take {
            shared,
            path: final_path.to_path_buf(),
            sample_rate,
        },
    ))
}

pub fn part_path(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

fn write_take(
    part_path: PathBuf,
    final_path: PathBuf,
    sample_rate: u32,
    mut consumer: Consumer<f32>,
    shared: Arc<TakeShared>,
) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut error = None;
    let mut writer = match hound::WavWriter::create(&part_path, spec) {
        Ok(writer) => Some(writer),
        Err(err) => {
            error = Some(format!("couldn’t write the take: {err}"));
            None
        }
    };

    let mut frame = [0.0f32; 2];
    let mut in_frame = 0;
    while let Some(writer) = &mut writer {
        match consumer.pop() {
            Ok(sample) => {
                frame[in_frame] = sample;
                in_frame += 1;
                if in_frame == 2 {
                    in_frame = 0;
                    let result = writer
                        .write_sample(frame[0])
                        .and_then(|()| writer.write_sample(frame[1]));
                    if let Err(err) = result {
                        error = Some(format!("the disk is full or unwritable: {err}"));
                        break;
                    }
                }
            }
            Err(PopError::Empty) => {
                if consumer.is_abandoned() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    if let Some(message) = close_take(&part_path, &final_path, writer, error) {
        set_error(&shared, message);
    }
    shared.finished.store(true, Ordering::Relaxed);
}

/// The post-loop close step. Finalises the WAV and, if that worked, renames
/// the `.part` into place, even when an earlier write error stopped the take,
/// so what was captured is kept. Returns the message to show, if any.
fn close_take(
    part_path: &Path,
    final_path: &Path,
    writer: Option<hound::WavWriter<std::io::BufWriter<std::fs::File>>>,
    mut error: Option<String>,
) -> Option<String> {
    let mut finalised = false;
    if let Some(writer) = writer {
        match writer.finalize() {
            Ok(()) => finalised = true,
            Err(err) => {
                if error.is_none() {
                    error = Some(format!("couldn’t finalise the take: {err}"));
                }
            }
        }
    }
    if finalised && let Err(err) = std::fs::rename(part_path, final_path) {
        error.get_or_insert(format!("couldn’t close the take: {err}"));
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(take: &Take) {
        for _ in 0..400 {
            if take.shared.finished() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the writer did not finish");
    }

    #[test]
    fn writes_a_stereo_float_wav_and_closes_on_drop() {
        let dir = std::env::temp_dir().join(format!("mononym-rec-{}", std::process::id()));
        let path = dir.join("take 1.wav");
        let (mut capture, take) = start_capture(&path, 48_000).unwrap();
        for i in 0..1000 {
            let value = (i as f32 / 50.0).sin() * 0.5;
            capture.push_frame(value, value, 48_000.0);
        }
        drop(capture);
        wait(&take);

        assert!(path.exists(), "the .part file was renamed");
        assert!(!part_path(&path).exists());
        let reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(spec.bits_per_sample, 32);
        assert_eq!(spec.sample_format, hound::SampleFormat::Float);
        assert_eq!(reader.len(), 2000);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tail_ends_after_a_quarter_second_of_quiet() {
        let dir = std::env::temp_dir().join(format!("mononym-tail-{}", std::process::id()));
        let path = dir.join("take.wav");
        let (mut capture, take) = start_capture(&path, 1000).unwrap();
        for _ in 0..100 {
            capture.push_frame(0.5, 0.5, 1000.0);
        }
        capture.request_stop();
        let mut frames = 0;
        while !capture.push_frame(0.0, 0.0, 1000.0) {
            frames += 1;
            assert!(frames < 10_000);
        }
        // 250 ms of silence at 1 kHz, checked per frame.
        assert!(frames <= 251);
        drop(capture);
        wait(&take);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_write_error_still_closes_the_take_and_keeps_the_message() {
        let dir = std::env::temp_dir().join(format!("mononym-close-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("take.wav.part");
        let path = dir.join("take.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&part, spec).unwrap();
        for _ in 0..20 {
            writer.write_sample(0.25f32).unwrap();
        }
        let error = close_take(&part, &path, Some(writer), Some("disk full".to_string()));
        assert_eq!(error.as_deref(), Some("disk full"));
        assert!(path.exists());
        assert!(!part.exists());
        assert_eq!(hound::WavReader::open(&path).unwrap().len(), 20);

        // No writer: nothing to rename, the message survives.
        let error = close_take(&part, &dir.join("none.wav"), None, Some("x".to_string()));
        assert_eq!(error.as_deref(), Some("x"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
