//! Putting recorded notes into a roll's clip, and taking a whole take out
//! again. Pure, so it can be tested without a UI or a keyboard.

use mononym_engine::{MAX_NOTES, NoteEvent, TakeTarget};

/// What one take did to its clip.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteTake {
    pub target: TakeTarget,
    added: Vec<NoteEvent>,
    /// The clip's own notes that recorded ones took the place of.
    replaced: Vec<NoteEvent>,
}

fn overlaps(a: &NoteEvent, b: &NoteEvent) -> bool {
    a.degree == b.degree && (a.start as usize) < b.end() && (b.start as usize) < a.end()
}

impl NoteTake {
    pub fn new(target: TakeTarget) -> Self {
        Self {
            target,
            added: Vec::new(),
            replaced: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
    }

    /// Adds a recorded note to the clip, in place of any it overlaps at the
    /// same pitch. Returns false, changing nothing, if the clip is full.
    pub fn add(&mut self, notes: &mut Vec<NoteEvent>, note: NoteEvent) -> bool {
        let gone: Vec<NoteEvent> = notes
            .iter()
            .filter(|old| overlaps(old, &note))
            .copied()
            .collect();
        if notes.len() - gone.len() >= MAX_NOTES {
            return false;
        }
        notes.retain(|old| !overlaps(old, &note));
        for old in gone {
            // One this take added itself is simply gone.
            match self.added.iter().position(|added| *added == old) {
                Some(index) => {
                    self.added.remove(index);
                }
                None => self.replaced.push(old),
            }
        }
        notes.push(note);
        self.added.push(note);
        true
    }

    /// Takes the take back out of the clip. Notes edited by hand since then
    /// are left alone, and win over ones that would come back on top of
    /// them.
    pub fn remove(&mut self, notes: &mut Vec<NoteEvent>) {
        for note in self.added.drain(..) {
            if let Some(index) = notes.iter().position(|old| *old == note) {
                notes.remove(index);
            }
        }
        for note in self.replaced.drain(..) {
            if notes.len() < MAX_NOTES && !notes.iter().any(|old| overlaps(old, &note)) {
                notes.push(note);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(start: usize, length: usize, degree: i16) -> NoteEvent {
        NoteEvent::new(start, length, degree, 100)
    }

    fn take() -> NoteTake {
        NoteTake::new(TakeTarget {
            id: 1,
            track: 0,
            slot: 0,
        })
    }

    #[test]
    fn layers_add_up_and_come_out_together() {
        let mut notes = vec![note(0, 2, 0)];
        let mut take = take();
        assert!(take.add(&mut notes, note(4, 1, 0)));
        assert!(take.add(&mut notes, note(0, 2, 3)));
        assert_eq!(notes.len(), 3);
        take.remove(&mut notes);
        assert_eq!(notes, [note(0, 2, 0)]);
        assert!(take.is_empty());
    }

    #[test]
    fn a_replaced_note_comes_back() {
        let mut notes = vec![note(0, 4, 0), note(6, 1, 0)];
        let mut take = take();
        take.add(&mut notes, note(2, 2, 0));
        assert_eq!(notes, [note(6, 1, 0), note(2, 2, 0)]);
        // Recorded over again in the same take.
        take.add(&mut notes, note(3, 2, 0));
        assert_eq!(notes, [note(6, 1, 0), note(3, 2, 0)]);
        take.remove(&mut notes);
        assert_eq!(notes, [note(6, 1, 0), note(0, 4, 0)]);
    }

    #[test]
    fn hand_edits_after_a_take_are_kept() {
        let mut notes = vec![note(0, 4, 0)];
        let mut take = take();
        take.add(&mut notes, note(0, 1, 0));
        // Dragged longer by hand, so it's no longer the recorded note.
        notes[0].length = 3;
        take.remove(&mut notes);
        assert_eq!(notes, [note(0, 3, 0)]);
    }

    #[test]
    fn a_full_clip_takes_no_more_but_can_still_replace() {
        let mut notes: Vec<NoteEvent> = (0..MAX_NOTES)
            .map(|index| note(index % 64, 1, (index / 64) as i16))
            .collect();
        let mut take = take();
        assert!(!take.add(&mut notes, note(0, 1, 500)));
        assert!(take.add(&mut notes, note(0, 1, 0)));
        assert_eq!(notes.len(), MAX_NOTES);
    }
}
