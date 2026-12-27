//! Records what is played on a MIDI keyboard as notes in a roll's clip.
//!
//! It runs on the audio thread, so a note's place comes from the audio
//! clock however late the UI is. Finished notes go to the UI through a
//! queue, and the UI puts them in the clip.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rtrb::Producer;

use crate::clock::{BAR_TICKS, ROLL_TICKS_PER_STEP};
use crate::command::NoteEvent;

/// Notes being held, or waiting for their step to go by.
const MAX_OPEN: usize = 256;
const STEP: f64 = ROLL_TICKS_PER_STEP as f64;

/// The clip a take records into. `id` is the UI's, one for each take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakeTarget {
    pub id: u16,
    pub track: u8,
    pub slot: u8,
}

/// A finished note, ready to go in the clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedNote {
    pub target: TakeTarget,
    pub note: NoteEvent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TakeState {
    #[default]
    Off,
    /// Until the clip starts.
    Waiting,
    Recording,
}

/// Which take the audio thread is on, for the UI.
#[derive(Default)]
pub struct NoteTakeShared(AtomicU32);

impl NoteTakeShared {
    fn publish(&self, id: u16, state: TakeState) {
        let value = u32::from(id) << 2 | state as u32;
        // Release: a UI that sees Off also sees every note sent before it.
        self.0.store(value, Ordering::Release);
    }

    /// The state of take `id`, or `None` if the audio thread hasn't got to
    /// it yet.
    pub fn state(&self, id: u16) -> Option<TakeState> {
        let value = self.0.load(Ordering::Acquire);
        (value >> 2 == u32::from(id)).then_some(match value & 3 {
            1 => TakeState::Waiting,
            2 => TakeState::Recording,
            _ => TakeState::Off,
        })
    }
}

/// Where the clip being recorded is, as the sequencer has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClipPlace {
    /// Playing: ticks since its step 0, and its length in steps.
    At { ticks: u64, steps: u16 },
    /// Starts on the next bar, this many ticks away.
    Starting { ticks: u64 },
    /// Neither, or the music is stopped.
    Silent,
}

impl ClipPlace {
    pub fn starting(clock_tick: u64) -> Self {
        let bar = u64::from(BAR_TICKS);
        Self::Starting {
            ticks: (bar - clock_tick % bar) % bar,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Open {
    target: TakeTarget,
    key: u8,
    degree: i16,
    velocity: u8,
    /// The step in the clip it starts on.
    start: u16,
    /// The most steps it can last, to the end of the clip.
    room: u16,
    /// When that step falls, on the recorder's own clock.
    due: i64,
    /// Its length in steps, once the key is let go.
    length: Option<u16>,
}

pub struct NoteTake {
    target: Option<TakeTarget>,
    state: TakeState,
    /// Ticks played since the app opened. Unlike the master clock it never
    /// goes back, so a Reset can't confuse a held note.
    now: i64,
    /// When the take began.
    began: i64,
    open: [Option<Open>; MAX_OPEN],
    notes: Producer<RecordedNote>,
    shared: Arc<NoteTakeShared>,
}

impl NoteTake {
    pub fn new(notes: Producer<RecordedNote>, shared: Arc<NoteTakeShared>) -> Self {
        Self {
            target: None,
            state: TakeState::Off,
            now: 0,
            began: 0,
            open: [None; MAX_OPEN],
            notes,
            shared,
        }
    }

    pub fn target(&self) -> Option<TakeTarget> {
        self.target
    }

    /// Starts a take, which begins when its clip plays, or ends the one
    /// running.
    pub fn set_target(&mut self, target: Option<TakeTarget>) {
        self.end_held(0.0);
        match target {
            Some(target) => {
                self.target = Some(target);
                self.set_state(TakeState::Waiting);
            }
            None => self.finish(),
        }
    }

    fn set_state(&mut self, state: TakeState) {
        self.state = state;
        if let Some(target) = self.target {
            self.shared.publish(target.id, state);
        }
    }

    fn finish(&mut self) {
        self.set_state(TakeState::Off);
        self.target = None;
    }

    /// Moves time on by one tick.
    pub fn tick(&mut self) {
        self.now += 1;
    }

    /// Call after anything that may start or stop the clip. A take ends when
    /// its clip stops.
    pub fn follow(&mut self, place: ClipPlace) {
        let playing = matches!(place, ClipPlace::At { .. });
        match self.state {
            TakeState::Waiting if playing => {
                self.began = self.now;
                self.set_state(TakeState::Recording);
            }
            TakeState::Recording if !playing => {
                self.end_held(0.0);
                self.finish();
            }
            _ => {}
        }
    }

    /// A key went down. `late` is how many ticks behind the player is,
    /// because they play to what they hear.
    pub fn press(&mut self, key: u8, degree: i16, velocity: u8, place: ClipPlace, late: f64) {
        let Some(target) = self.target else {
            return;
        };
        let (start, due, room) = match place {
            ClipPlace::At { ticks, steps } => {
                let steps = i64::from(steps.max(1));
                let ticks = ticks as i64;
                let step = ((ticks as f64 - late) / STEP).round() as i64;
                let due = self.now - ticks + step * STEP as i64;
                if due < self.began {
                    // Meant for before the take began.
                    return;
                }
                let start = step.rem_euclid(steps);
                (start, due, steps - start)
            }
            // Just ahead of the first beat still counts as on it.
            ClipPlace::Starting { ticks } if ticks as f64 + late <= STEP / 2.0 => {
                (0, self.now + ticks as i64, i64::from(u16::MAX))
            }
            _ => return,
        };
        // With no room left the note is heard but not recorded.
        if let Some(slot) = self.open.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Open {
                target,
                key,
                degree,
                velocity,
                start: start as u16,
                room: room as u16,
                due,
                length: None,
            });
        }
    }

    /// A key's note ended.
    pub fn release(&mut self, key: u8, late: f64) {
        let now = self.now as f64 - late;
        for open in self.open.iter_mut().flatten() {
            if open.key == key && open.length.is_none() {
                open.end(now);
            }
        }
    }

    fn end_held(&mut self, late: f64) {
        let now = self.now as f64 - late;
        for open in self.open.iter_mut().flatten() {
            if open.length.is_none() {
                open.end(now);
            }
        }
    }

    /// Sends the notes that are ready. While the clip plays, a note waits
    /// until its step has gone by, or the clip would play it again at once.
    pub fn send_ready(&mut self, playing: bool) {
        for slot in &mut self.open {
            let Some(open) = slot else { continue };
            let Some(length) = open.length else { continue };
            if playing && open.due >= self.now {
                continue;
            }
            let note = RecordedNote {
                target: open.target,
                note: NoteEvent {
                    start: open.start,
                    length,
                    degree: open.degree,
                    velocity: open.velocity,
                },
            };
            if self.notes.push(note).is_err() {
                // Full: try again on the next block.
                return;
            }
            *slot = None;
        }
    }
}

impl Open {
    fn end(&mut self, now: f64) {
        let steps = ((now - self.due as f64) / STEP).round();
        self.length = Some(steps.clamp(1.0, f64::from(self.room)) as u16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::{Consumer, RingBuffer};

    const TARGET: TakeTarget = TakeTarget {
        id: 1,
        track: 0,
        slot: 0,
    };

    /// A take on a 16-step clip that began at tick 0.
    struct Rig {
        take: NoteTake,
        sent: Consumer<RecordedNote>,
        ticks: u64,
        late: f64,
    }

    impl Rig {
        fn new(late: f64) -> Self {
            let (producer, sent) = RingBuffer::new(64);
            let mut take = NoteTake::new(producer, Arc::new(NoteTakeShared::default()));
            take.set_target(Some(TARGET));
            let mut rig = Self {
                take,
                sent,
                ticks: 0,
                late,
            };
            rig.take.follow(rig.place());
            rig
        }

        fn place(&self) -> ClipPlace {
            ClipPlace::At {
                ticks: self.ticks % 384,
                steps: 16,
            }
        }

        /// Plays on until `tick`.
        fn until(&mut self, tick: u64) {
            while self.ticks < tick {
                self.ticks += 1;
                self.take.tick();
                self.take.follow(self.place());
                self.take.send_ready(true);
            }
        }

        fn press(&mut self, tick: u64) {
            self.until(tick);
            self.take.press(60, 3, 100, self.place(), self.late);
        }

        fn release(&mut self, tick: u64) {
            self.until(tick);
            self.take.release(60, self.late);
        }

        fn notes(&mut self) -> Vec<(u16, u16)> {
            std::iter::from_fn(|| self.sent.pop().ok())
                .map(|sent| (sent.note.start, sent.note.length))
                .collect()
        }
    }

    #[test]
    fn both_ends_snap_to_the_nearest_step() {
        for (down, up, expected) in [
            (0, 24, (0, 1)),
            (11, 60, (0, 3)),
            (13, 60, (1, 2)),
            (90, 200, (4, 4)),
            (48, 50, (2, 1)),
        ] {
            let mut rig = Rig::new(0.0);
            rig.press(down);
            rig.release(up);
            rig.until(up + 30);
            assert_eq!(rig.notes(), [expected], "{down} to {up}");
        }
    }

    #[test]
    fn the_sound_delay_is_taken_off() {
        // Aimed at step 4, but heard and so played 14 ticks late.
        let mut rig = Rig::new(14.0);
        rig.press(96 + 14);
        rig.release(144 + 14);
        rig.until(200);
        assert_eq!(rig.notes(), [(4, 2)]);
    }

    #[test]
    fn a_note_just_before_the_loop_waits_until_step_0_has_gone_by() {
        let mut rig = Rig::new(0.0);
        rig.press(376);
        rig.release(380);
        rig.until(384);
        assert_eq!(rig.notes(), []);
        rig.until(385);
        assert_eq!(rig.notes(), [(0, 1)]);
    }

    #[test]
    fn a_late_note_can_belong_to_the_end_of_the_last_pass() {
        let mut rig = Rig::new(20.0);
        rig.press(384 + 2);
        rig.release(384 + 100);
        rig.until(500);
        assert_eq!(rig.notes(), [(15, 1)]);
    }

    #[test]
    fn a_long_note_stops_at_the_end_of_the_clip() {
        let mut rig = Rig::new(0.0);
        rig.press(240);
        rig.release(1000);
        rig.until(1001);
        assert_eq!(rig.notes(), [(10, 6)]);
    }

    #[test]
    fn nothing_from_before_the_take_is_kept() {
        let mut rig = Rig::new(20.0);
        rig.press(2);
        rig.release(30);
        rig.until(60);
        assert_eq!(rig.notes(), []);
    }

    #[test]
    fn a_press_just_before_the_clip_starts_counts_as_step_0() {
        let (producer, mut sent) = RingBuffer::new(8);
        let mut take = NoteTake::new(producer, Arc::new(NoteTakeShared::default()));
        take.set_target(Some(TARGET));
        take.press(50, 1, 90, ClipPlace::Starting { ticks: 100 }, 0.0);
        take.press(60, 3, 90, ClipPlace::Starting { ticks: 8 }, 2.0);
        for _ in 0..56 {
            take.tick();
        }
        take.release(60, 0.0);
        take.send_ready(true);
        let note = sent.pop().unwrap().note;
        assert_eq!((note.start, note.length, note.degree), (0, 2, 3));
        assert!(sent.pop().is_err());
    }

    #[test]
    fn the_take_ends_with_its_clip_and_keeps_held_notes() {
        let mut rig = Rig::new(0.0);
        let shared = Arc::clone(&rig.take.shared);
        assert_eq!(shared.state(1), Some(TakeState::Recording));
        assert_eq!(shared.state(2), None);
        rig.press(96);
        rig.until(144);
        rig.take.follow(ClipPlace::Silent);
        rig.take.send_ready(false);
        assert_eq!(rig.notes(), [(4, 2)]);
        assert_eq!(shared.state(1), Some(TakeState::Off));
        rig.take.press(60, 3, 100, rig.place(), 0.0);
        rig.take.release(60, 0.0);
        rig.take.send_ready(false);
        assert_eq!(rig.notes(), []);
    }

    #[test]
    fn the_same_key_twice_makes_two_notes() {
        let mut rig = Rig::new(0.0);
        for tick in [0, 48] {
            rig.press(tick);
            rig.release(tick + 20);
        }
        rig.until(100);
        assert_eq!(rig.notes(), [(0, 1), (2, 1)]);
    }
}
