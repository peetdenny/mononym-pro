//! Plays a Euclidean pattern for a few seconds as an audio smoke test.
//!
//! Run with: cargo run -p mononym-engine --example play_pattern

use std::thread::sleep;
use std::time::Duration;

use mononym_core::rhythm::euclidean;
use mononym_engine::{Engine, NoteEvent, TrackNotes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::start()?;
    println!("output sample rate: {:.0} Hz", engine.sample_rate());

    let notes: Vec<NoteEvent> = euclidean(16, 5, 0)
        .into_iter()
        .enumerate()
        .filter(|(_, on)| *on)
        .enumerate()
        .map(|(ordinal, (step, _))| NoteEvent::new(step, 1, ordinal as i16, 100))
        .collect();
    engine.set_roll_clip(0, 0, Some(TrackNotes::from_notes(16, &notes)))?;
    engine.launch_roll_clip(0, 0)?;
    engine.set_tempo(100.0)?;
    engine.play()?;
    sleep(Duration::from_secs(4));
    engine.stop()?;
    sleep(Duration::from_millis(250));
    Ok(())
}
