//! The master output stage: gain, peak metering and clipping detection.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Peak levels and a clip latch, shared between the audio thread and the UI.
/// Non-negative f32 bit patterns order like their values, so `fetch_max`
/// works directly on the bits.
pub struct PeakMeter {
    left: AtomicU32,
    right: AtomicU32,
    clip: AtomicBool,
}

impl Default for PeakMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl PeakMeter {
    pub fn new() -> Self {
        Self {
            left: AtomicU32::new(0),
            right: AtomicU32::new(0),
            clip: AtomicBool::new(false),
        }
    }

    pub fn push_frame(&self, left: f32, right: f32) {
        if left.abs() > 1.0 || right.abs() > 1.0 {
            self.clip.store(true, Ordering::Relaxed);
        }
        self.left.fetch_max(left.abs().to_bits(), Ordering::Relaxed);
        self.right
            .fetch_max(right.abs().to_bits(), Ordering::Relaxed);
    }

    /// Reads and clears the peaks since the last read.
    pub fn take(&self) -> (f32, f32) {
        (
            f32::from_bits(self.left.swap(0, Ordering::Relaxed)),
            f32::from_bits(self.right.swap(0, Ordering::Relaxed)),
        )
    }

    pub fn clipped(&self) -> bool {
        self.clip.load(Ordering::Relaxed)
    }

    pub fn clear_clip(&self) {
        self.clip.store(false, Ordering::Relaxed);
    }
}

/// dBFS from a linear peak, with a floor so silence doesn't produce -inf.
pub fn dbfs(peak: f32) -> f32 {
    if peak <= 1e-9 {
        -120.0
    } else {
        20.0 * peak.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_the_loudest_peak_until_read() {
        let meter = PeakMeter::new();
        meter.push_frame(0.25, 0.5);
        meter.push_frame(0.1, 0.2);
        let (left, right) = meter.take();
        assert_eq!(left, 0.25);
        assert_eq!(right, 0.5);
        assert_eq!(meter.take(), (0.0, 0.0));
    }

    #[test]
    fn latches_clipping() {
        let meter = PeakMeter::new();
        meter.push_frame(1.2, 0.5);
        assert!(meter.clipped());
        meter.clear_clip();
        assert!(!meter.clipped());
    }

    #[test]
    fn converts_to_dbfs() {
        assert!((dbfs(1.0) - 0.0).abs() < 1e-6);
        assert!((dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert_eq!(dbfs(0.0), -120.0);
    }
}
