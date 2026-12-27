# Mononym: play and record a roll from a MIDI keyboard

Status: approved by Peet on 2026-12-27, with keys like a piano to begin with. Part 1 (playing) is built, and Peet has tried it on the device. Part 2 (recording notes) is built and waiting for Peet to try it.

## Goal

Plug in the Keystation Mini 32 MK3 and its keys play the selected roll, with that roll's own sample or synth sound. Turn on **Record notes** and what you play goes into the roll's clip as ordinary notes you can edit.

## Part 1: playing

- **Plug and play.** The app looks for a keyboard every couple of seconds, as it does for the Launchpad. Any MIDI keyboard should work, not only this one.
- **The keys play the selected roll** in every view, whether or not the music is running. "Keyboard: Roll 1 · Like a piano" at the bottom left of the window shows which, in that roll's colour, and how the keys are mapped. The Keys setting is at the top of the Rolls view, beside Scale, and clicking the label opens it from any view. Click another roll in the Rolls view to play that one. If you switch rolls while holding a key, the held note finishes on the roll it started on.
- **Velocity counts:** harder is louder.
- **Stop silences held keys too,** and so does changing the tuning. Press a key again to hear it. Choosing another sound for the roll ends notes still held on the old one, so Sustain can't leave it ringing underneath.
- **The Sustain button holds notes.** The volume knob, pitch bend and modulation do nothing for now.
- **It goes through the roll's level, mute and solo,** and is included in audio recordings (R). So recording the *sound* of your playing works as soon as part 1 is in.
- **The Launchpad works at the same time.** They're separate connections, so one of you can launch clips while the other plays.

### Delay

Launchpad presses go through the UI, which is fine because they wait for the next bar. Keys can't wait, so they go from the MIDI thread straight to the audio thread through a lock-free queue. A busy or minimised window won't delay them.

The app makes sound in blocks, and a key press waits for the next block and then for that block to play. Release builds now use 256 frames, about 5 ms at 48 kHz (it was 512). Debug builds keep 512, because they're too slow for less. The risk is crackling on a busy project, which needs checking on the Mac.

### Which key plays which note

The keyboard has 12 keys per octave and 19-EDO, the app's default, has 19 notes. No mapping does everything, so there's a **Keys** setting with three choices:

| Keys | What happens in 19-EDO | Good for |
|---|---|---|
| **Like a piano** | Each key plays the nearest note in the tuning. Octaves line up, but 7 of the 19 notes can't be reached. | Playing tunes you know and hearing them retuned |
| **Scale** | The white keys play the 7 notes of your scale, and the black keys are silent. See the scales spec. | Playing every note you've chosen |
| **Every step** | Each key plays the next note up from middle C. Every note can be reached, but an octave is 19 keys wide and familiar shapes don't work. | Exploring the tuning |

**Like a piano** is the default, because the first thing anyone does is play a tune they know. In 12-EDO the two are the same. In Just major, which has 7 notes, Like a piano makes some neighbouring keys play the same note.

With Every step, the keyboard's Octave buttons still move by 12 keys, so they shift by 12 steps, not an octave.

## Part 2: recording notes

- **A Record notes button in each roll's header** while a keyboard is plugged in. It reads "Press Play" or "Waiting for bar" until recording begins, then turns solid red. Pressing it selects that roll, so the keys play it. It's separate from R, which records audio. Only one roll records at a time.
- **It records into the selected clip.** If that clip isn't playing, it launches on the next bar and recording begins there, and a key pressed just before the bar counts as on it. An empty slot gets a new 16-step clip. If the music is stopped, recording begins when you press Play.
- **Each time round adds notes,** so you can build a part up in layers. Playing a pitch over an existing note of the same pitch replaces that note.
- **Notes snap to the nearest 16th,** both start and end, with a minimum of one step. Clips only store whole steps, so looser timing would need a new project format. I'd leave that until you miss it.
- **Remove last take** takes out everything recorded since you last turned Record notes on and brings back any notes it replaced. Notes you've edited by hand since then stay. The app has no undo yet, and a bad take shouldn't mean deleting notes by hand.
- **Recording stops** when you turn it off, press Stop, or that roll changes clip. Keys still held end there.

### Getting the timing right

- The audio thread stamps each note with its place in the clip, and the UI writes it into the clip afterwards. A slow frame can't move a note.
- You play along to what you hear, which is slightly behind the engine. The app subtracts the output delay the audio system reports.
- A note appears in the roll once you let go of the key. One played just before the loop comes round snaps to step 0 of the next pass, and is added only once that step has gone by, so it doesn't sound twice.
- A note held past the end of the clip stops at the end, as drawn notes do.

## How it's built

- `live.rs` in the engine holds the key queue, the key-to-note table (`KeyMap`), and `LiveKeys`, which tracks held and sustained keys. A `None` in the table is a silent key, ready for scales.

- `keyboard.rs` in the app, beside `launchpad.rs`, finds the keyboards and reads their messages. It skips Launchpads and the ports macOS makes for joining apps together (IAC Driver).
- Live notes get their own identity in the synth and sampler. A clip's voices are told apart by track and note, so without this the clip could cut off a key you're holding on the same pitch.
- The audio thread gets the key mapping as a ready-made table, so it does no searching or allocating.
- `note_take.rs` in the engine works out where each note goes, and sends finished notes to the UI through a lock-free queue. `note_takes.rs` in the app puts them in the clip and takes a take out again.
- Recorded notes are ordinary notes, so clips don't change. The Keys setting belongs to the app (`keyboard.ron` in its settings folder), not the project, so **the project format doesn't change**.

## Tests

- Without hardware: MIDI bytes, including keyboards that send "note on, velocity 0" for a release; both mappings in every built-in tuning; snapping, loop wrap, replaced notes and Remove last take; held keys when switching roll, tuning or clip, or unplugging; no allocation in the callback.
- With hardware, by Peet: how the delay feels, any crackle, the Sustain button, unplugging mid-note, and the Launchpad and keyboard together.

## Left out for now

Count-in and metronome (the first time round can be your count-in), free timing, pitch bend, the volume knob, playing chord tracks from the keys, and recording from the Launchpad.

## Sources

- [Keystation Mini 32 MK3 user guide](https://manualmachine.com/maudio/keystationmini32mkiii/7213391-users-guide): velocity, Octave, Sustain and knob behaviour. It doesn't say which message Sustain sends, so the app assumes the standard one (CC 64) until it's checked on the device.
