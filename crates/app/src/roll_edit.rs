//! Piano roll note editing: which part of a note the pointer is on, and
//! what a drag on that part does. Positions are in steps (16ths), with
//! fractions for where the pointer is inside a step. Pure, so it can be
//! tested without a UI.

use mononym_engine::NoteEvent;

/// Widest an edge handle gets, in screen points.
pub const HANDLE_POINTS: f32 = 6.0;

/// How far past a note's right edge its end handle still catches the
/// pointer, in screen points, so a thin note is easy to grab.
pub const END_SLOP_POINTS: f32 = 3.0;

/// The part of a note under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    /// The left edge: dragging moves the start, the end stays put.
    Start,
    /// The right edge: dragging moves the end, the start stays put.
    End,
    /// The middle: dragging moves the whole note.
    Body,
}

/// The note on `degree` under the pointer at `x` steps, and which part of it.
/// `cell_width` is the width of one step in screen points.
pub fn grip_at(notes: &[NoteEvent], degree: i16, x: f32, cell_width: f32) -> Option<(usize, Grip)> {
    let cell_width = cell_width.max(1.0);
    let slop = END_SLOP_POINTS / cell_width;
    let on_row = || {
        notes
            .iter()
            .enumerate()
            .filter(move |(_, note)| note.degree == degree)
    };
    // A note the pointer is inside wins over a neighbour's end slop.
    let inside = on_row().find(|(_, note)| x >= note.start as f32 && x < note.end() as f32);
    let (index, note) = inside.or_else(|| {
        on_row().find(|(_, note)| x >= note.end() as f32 && x < note.end() as f32 + slop)
    })?;

    let start = note.start as f32;
    let end = note.end() as f32;
    // Handles are at most a third of the note each, so the middle of even a
    // one-step note can still be grabbed to move it.
    let handle = (HANDLE_POINTS / cell_width).min((end - start) / 3.0);
    let grip = if x >= end - handle {
        Grip::End
    } else if x < start + handle {
        Grip::Start
    } else {
        Grip::Body
    };
    Some((index, grip))
}

/// Where a note goes when its `grip` has been dragged `delta_steps` across
/// and `delta_degrees` up from where the drag began. `original` is the note
/// as it was when the drag began, and `notes` holds every note on the roll
/// (the dragged one at `index`). Edges snap to whole steps, a note is at
/// least one step long, stays inside a roll of `steps` steps and never runs
/// into its neighbours on the same row. Returns `None` when a move would
/// land on another note, so the caller can leave the note where it last was.
pub fn drag(
    notes: &[NoteEvent],
    index: usize,
    original: NoteEvent,
    grip: Grip,
    delta_steps: f32,
    delta_degrees: i32,
    steps: usize,
) -> Option<NoteEvent> {
    let delta = delta_steps.round() as i64;
    let start = i64::from(original.start);
    let end = original.end() as i64;
    let steps = steps.max(1) as i64;

    let others = |degree: i16| {
        notes
            .iter()
            .enumerate()
            .filter(move |&(i, note)| i != index && note.degree == degree)
            .map(|(_, note)| *note)
    };

    match grip {
        Grip::End => {
            // Up to the next note's start on this row, or the end of the roll.
            let limit = others(original.degree)
                .filter(|note| i64::from(note.start) > start)
                .map(|note| i64::from(note.start))
                .min()
                .unwrap_or(steps)
                .min(steps)
                .max(start + 1);
            let new_end = (end + delta).clamp(start + 1, limit);
            Some(with(original, start, new_end - start, original.degree))
        }
        Grip::Start => {
            // Back to the previous note's end on this row, or step 0.
            let floor = others(original.degree)
                .filter(|note| i64::from(note.start) < start)
                .map(|note| note.end() as i64)
                .max()
                .unwrap_or(0)
                .min(start);
            let new_start = (start + delta).clamp(floor, end - 1);
            Some(with(original, new_start, end - new_start, original.degree))
        }
        Grip::Body => {
            let length = end - start;
            // Keep the whole note on the roll when it fits; a note longer
            // than the roll keeps its start on it.
            let last_start = (steps - length).max(0).min(steps - 1);
            let new_start = (start + delta).clamp(0, last_start);
            let degree = (i32::from(original.degree) + delta_degrees)
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            let moved = with(original, new_start, length, degree);
            let clashes = others(degree).any(|note| overlaps(note, moved));
            (!clashes).then_some(moved)
        }
    }
}

fn overlaps(a: NoteEvent, b: NoteEvent) -> bool {
    (a.start as usize) < b.end() && (b.start as usize) < a.end()
}

fn with(note: NoteEvent, start: i64, length: i64, degree: i16) -> NoteEvent {
    NoteEvent {
        start: start.clamp(0, i64::from(u16::MAX)) as u16,
        length: length.clamp(1, i64::from(u16::MAX)) as u16,
        degree,
        ..note
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(start: usize, length: usize, degree: i16) -> NoteEvent {
        NoteEvent::new(start, length, degree, 100)
    }

    const CELL: f32 = 24.0;

    #[test]
    fn edges_and_body_are_found() {
        let notes = [note(4, 4, 0)];
        // Steps 4..8, handles a quarter step wide at 24 points a step.
        assert_eq!(grip_at(&notes, 0, 4.1, CELL), Some((0, Grip::Start)));
        assert_eq!(grip_at(&notes, 0, 6.0, CELL), Some((0, Grip::Body)));
        assert_eq!(grip_at(&notes, 0, 7.9, CELL), Some((0, Grip::End)));
        // Just past the right edge still grabs the end.
        assert_eq!(grip_at(&notes, 0, 8.1, CELL), Some((0, Grip::End)));
        assert_eq!(grip_at(&notes, 0, 8.5, CELL), None);
        assert_eq!(grip_at(&notes, 0, 3.9, CELL), None);
        assert_eq!(grip_at(&notes, 1, 6.0, CELL), None);
    }

    #[test]
    fn a_one_step_note_keeps_a_middle() {
        let notes = [note(2, 1, 0)];
        // At the narrowest cells handles shrink to a third of the note.
        assert_eq!(grip_at(&notes, 0, 2.5, 8.0), Some((0, Grip::Body)));
        assert_eq!(grip_at(&notes, 0, 2.9, 8.0), Some((0, Grip::End)));
        assert_eq!(grip_at(&notes, 0, 2.1, 8.0), Some((0, Grip::Start)));
    }

    #[test]
    fn touching_notes_give_the_start_to_the_right_hand_note() {
        let notes = [note(0, 4, 0), note(4, 4, 0)];
        assert_eq!(grip_at(&notes, 0, 4.05, CELL), Some((1, Grip::Start)));
        assert_eq!(grip_at(&notes, 0, 3.95, CELL), Some((0, Grip::End)));
    }

    #[test]
    fn end_snaps_to_the_nearest_step() {
        let original = note(4, 2, 0);
        let notes = [original];
        let length = |delta| {
            drag(&notes, 0, original, Grip::End, delta, 0, 16)
                .unwrap()
                .length
        };
        assert_eq!(length(0.4), 2);
        assert_eq!(length(0.6), 3);
        assert_eq!(length(3.2), 5);
        assert_eq!(length(-0.6), 1);
    }

    #[test]
    fn notes_are_at_least_one_step_long() {
        let original = note(4, 3, 0);
        let notes = [original];
        let end = drag(&notes, 0, original, Grip::End, -10.0, 0, 16).unwrap();
        assert_eq!((end.start, end.length), (4, 1));
        let start = drag(&notes, 0, original, Grip::Start, 10.0, 0, 16).unwrap();
        assert_eq!((start.start, start.length), (6, 1));
    }

    #[test]
    fn start_moves_and_the_end_stays() {
        let original = note(4, 2, 0);
        let notes = [original];
        let earlier = drag(&notes, 0, original, Grip::Start, -3.0, 0, 16).unwrap();
        assert_eq!((earlier.start, earlier.end()), (1, 6));
        let clamped = drag(&notes, 0, original, Grip::Start, -9.0, 0, 16).unwrap();
        assert_eq!((clamped.start, clamped.end()), (0, 6));
    }

    #[test]
    fn edges_stop_at_the_roll_and_at_neighbours() {
        let original = note(4, 2, 0);
        let notes = [note(0, 2, 0), original, note(9, 2, 0), note(6, 4, 1)];
        // The note on another row doesn't get in the way; the one at 9 does.
        let end = drag(&notes, 1, original, Grip::End, 20.0, 0, 16).unwrap();
        assert_eq!(end.end(), 9);
        let start = drag(&notes, 1, original, Grip::Start, -20.0, 0, 16).unwrap();
        assert_eq!(start.start, 2);
        // With nothing after it, the end stops at the end of the roll.
        let alone = [original];
        let end = drag(&alone, 0, original, Grip::End, 20.0, 0, 16).unwrap();
        assert_eq!(end.end(), 16);
    }

    #[test]
    fn body_moves_in_time_and_pitch_and_keeps_its_length() {
        let original = note(4, 3, 0);
        let notes = [original];
        let moved = drag(&notes, 0, original, Grip::Body, 2.4, 5, 16).unwrap();
        assert_eq!((moved.start, moved.length, moved.degree), (6, 3, 5));
        let late = drag(&notes, 0, original, Grip::Body, 20.0, 0, 16).unwrap();
        assert_eq!((late.start, late.end()), (13, 16));
        let early = drag(&notes, 0, original, Grip::Body, -20.0, 0, 16).unwrap();
        assert_eq!(early.start, 0);
    }

    #[test]
    fn a_move_onto_another_note_is_refused() {
        let original = note(0, 2, 0);
        let notes = [original, note(4, 2, 0), note(4, 2, 3)];
        assert_eq!(drag(&notes, 0, original, Grip::Body, 3.0, 0, 16), None);
        assert_eq!(drag(&notes, 0, original, Grip::Body, 4.0, 3, 16), None);
        assert!(drag(&notes, 0, original, Grip::Body, 2.0, 0, 16).is_some());
        assert!(drag(&notes, 0, original, Grip::Body, 4.0, 1, 16).is_some());
    }

    #[test]
    fn velocity_survives_every_edit() {
        let original = NoteEvent::new(4, 2, 0, 40);
        let notes = [original];
        for grip in [Grip::Start, Grip::End, Grip::Body] {
            let edited = drag(&notes, 0, original, grip, 1.0, 0, 16).unwrap();
            assert_eq!(edited.velocity, 40);
        }
    }
}
