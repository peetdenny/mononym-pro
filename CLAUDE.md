# Mononym
 
Mononym is a desktop sequencer written in Rust with egui, for exploring two things:
 
- **Euclidean rhythms:** up to 8 tracks, each a k-of-n pattern that triggers a sample, running together in polymeter so you can hear how the patterns interact.
- **Microtonality:** piano rolls in tunings such as 19-EDO.

It also has **chord tracks**: ready-made chord sequences, or your own, on a soft pad sound or a sample, so the kids have something to play along with.
 
The users are Peet and his son (8). It's an instrument for playing around, not a commercial product. Clarity and fun come before feature count. Pieces are *performed* live by changing settings while the music plays, so anything that sounds wrong while playing is a bug.
 
## Where things are
 
- `docs/`: feature specs for Euclidean rhythm tracks, chord pads, save and open, recording, the Launchpad, the MIDI keyboard, and scales. They were written before or while the features were built by another agent, so **the code may differ from them**. When they disagree, check with Peet before changing behaviour. Then update the spec so it describes what was actually built.
- `docs/backlog.md`: future ideas, roughly in priority order.
- Launches go through one app-level `PerformAction` so mouse, keyboard and Launchpad behave alike. Don't launch from inside a widget handler.
 
## Rules that must not break
 
### Audio thread
- The audio callback never touches the disk, allocates memory, takes a lock, logs or blocks. It communicates through lock-free structures only (atomics, `rtrb` ring buffers).
- Playback runs from the audio clock, not the UI. Hiding a view, switching tabs, opening a dialog or the UI stalling must never change what is heard.
- Mute, solo, deleting a track and changing level ramp the gain over a few milliseconds (around 5 ms for mute and solo, 10 ms for level), on Rhythm tracks and rolls alike. Never hard-cut a signal.
- Solo is one group across Rhythm tracks, rolls and chord tracks: if anything is soloed, only what's soloed is heard.
 
### Timing
- There is one master clock at **PPQ = 96** ticks per quarter note.
- Piano rolls step in 16ths (24 ticks).
- Rhythm tracks share one step length: 8th = 48 ticks, 16th = 24, 32nd = 12, 16th triplet = 16. This applies to Rhythm tracks only.
- Rhythm tracks are in **polymeter**: each moves forward one step per Rhythm step, and patterns realign every LCM of their step counts.
- Each Rhythm track (lane) and each piano roll holds up to 8 **clips** (patterns, or notes for a roll) and plays at most one. A **scene** picks one clip, or stop, for each track and roll; launching it switches all of them on the same bar. In the Perform view, row n is scene n and each cell points at a clip; columns are the Rhythm tracks, then the rolls, then the chord tracks. A **bar** is 4 beats (384 ticks) counted from Play or Reset; every step length divides it.
- From Play (or Reset) with no edits, `step = (globalStep - offset) mod n`, and the track is silent while `globalStep < offset`. A clip launched while playing starts at its step 0 on the next bar, so then `step = (globalStep - launchStep - offset) mod n`. Rotation is applied as `pattern[i] = base[(i + r) mod n]`.
- Each track keeps its own position, so a live edit doesn't snap it back to that formula:
  - **Steps** lands on the track's next step and carries on from the same place: on step 4 of 8, changing to 12 plays step 5 of 12 next. If the next step doesn't exist in the new length (step 6 of 8 changed to 4), the track starts a new cycle at step 0.
  - **Hits, rotation and offset** take effect at **that track's next step 0**. An offset change then delays that step 0 by (new − old) mod n steps.
  - Sample, level, pitch, mute and solo take effect immediately, even while another edit is waiting.
  - **Launching a clip** or **stopping a track** lands on the next bar, while playing. Editing a clip that isn't playing changes nothing that's heard. A track added while playing starts its first clip on the next bar.
- **Step length** changes on the next bar, and every track keeps its place, so bars always fall on Rhythm steps.
- **Roll clips** launch and stop on the next bar like Rhythm clips, start at their step 0, and loop on their own length. Stopping or switching releases held notes with their normal release. Editing the playing roll clip is heard from the next time those steps come round; a sounding note keeps the end it had at onset.
- **Chord clips** launch, stop and loop like roll clips. Editing the playing one lands on its **next chord** and carries on from the same place in the sequence, or from the start if that place is gone. Chord tracks share the roll sequencer's 8 lanes, filling them from the back.
- **Changing the tempo** keeps a sounding note's length in steps, so a held chord still reaches the next one.
- **Reset** happens on the next Rhythm step boundary while playing: the clock, every Rhythm track (with all edits and queued launches applied) and the piano rolls and chord tracks (likewise) restart together. While stopped, every edit applies at once.
- The engine publishes what each track is actually playing (`RhythmShared`); the UI draws rings, lanes and the alignment readout from that, never from its own edited values.
 
### Metronome
- It clicks from the master clock, on beats and bars, only while playing. It's heard but never recorded, and mute and solo don't affect it.

### Recording a sound
- The microphone's stream is open only while the Record a sound window is. Its callback follows the audio thread rules.
- The count-in is timed on the audio thread, and where a recording starts comes from the audio system's timestamps, never from when the UI noticed.
- A recording in time is exactly its bars long, to the sample, and is never trimmed. Changing the tempo or starting, stopping or resetting the music cancels it.
- **Check timing** measures the delay the audio system doesn't report, from the app's own clicks. It's kept for each microphone and sound output, belongs to the app, and moves only recordings in time.
- Loops go on rolls, not Rhythm tracks: a roll ends its note on Stop, and a Rhythm track lets a sample ring to its end.
- Sounds are saved in `Mononym samples` in the person's Music folder, never overwriting one.

### Launchpad
- Its lights are drawn from what the engine publishes, never from what was pressed. All MIDI stays off the audio thread.
- An empty pad stops its track on the next bar, and so does clicking an empty cell in Perform (Peet's choice after playing it). An empty scene button does nothing. The pads can't edit, delete, record or save.
- It works in every view and through `PerformAction`. The logic in `launchpad.rs` is pure and tested without a device.

### MIDI keyboard
- Keys play the selected roll. Presses go from the MIDI thread straight to the audio thread through a lock-free queue, never through the UI. This is the one exception to `PerformAction`.
- A note ends on the roll it began on, and a clip never ends a note held by hand (or the other way round).
- Recorded notes are placed by the audio thread, less the sound delay, never by when the UI sees them. A note goes into the clip only after its step has gone by, so it can't sound twice.

### Scales
- A scale is always 7 notes of the tuning, and the first is always the root. It's saved in the project.
- It never changes or removes notes in a clip. The roll dims rows outside it, and they still work.

### Euclidean patterns
- `euclid(k, n, r) -> Vec<bool>` is a pure function: canonical Bjorklund, matching Toussaint (2005). Its tests are the contract and must keep passing. For example, E(5,7) = `x.xx.xx`, E(7,12) = `x.xx.x.xx.x.`, E(3,8) = `x..x..x.`, and E(3,8) with r=1 = `..x..x.x`.
- The piano rolls have no Euclidean controls. Don't add any back without asking.
 
### Chords
- A chord clip stores chords, never notes. `chord::voice` arranges a sequence and `chord::pitch` tunes it, both pure functions with tests.
- The person's own sequences (`sequences.ron` in the app's settings folder) belong to the app, not a project. A clip keeps its own copy of the chords.
- A chord track can play a sample. With Hold on, part of it repeats until the chord ends. Where to repeat is worked out on the UI thread by `analyse` and never saved in the project.
- Write sharps and flats as `#` and `b`: the app's fonts have no ♯ or ♭.
 
### Projects and files
- A project is a `.mononym` folder containing `project.ron`, `samples/` and `recordings/`. Paths inside it are always relative.
- `project.ron` carries a `version`. Change the format only by bumping the version and adding a migration. Missing fields get defaults, and unknown fields are ignored.
- Every write is atomic: write to a temp file, flush, then rename.
- Used samples are copied into `samples/`, with duplicates removed by content hash.
- Recordings are 32-bit float stereo WAV at the device rate, written by a separate thread, as `.wav.part` until finished.
 
## Design
 
- One dark theme. The Euclidean tracks spec's design section describes an earlier card layout; the "Rhythm view design (v2)" section has not been written yet, so until it is, the current app (rings, track table, lanes) and its palette in `crates/app/src/main.rs` are the reference. Ask before introducing new colours or fonts.
- Numbers use egui's monospace font (tabular figures).
- Track colours in order: `#5AA9E6`, `#5CC99A`, `#F2B84B`, `#E879A6`, `#A78BFA`, `#4FD1C5`, `#F2836B`, `#B5D86A`.
- Labels are plain words in sentence case ("Steps", "Hits", "Rotate", "Offset"), not abbreviations.
- Numbers use tabular figures, so they don't shift as they change.
- Nothing may clip or wrap at a 1280 × 760 window size.
- Keyboard shortcuts:
  - Space: play/stop
  - R: record
  - Cmd+N, Cmd+O, Cmd+S and Cmd+Shift+S: new, open, save and save as (Ctrl on Windows)
  - In the Perform view only: 1–8 launch scenes 1 to 8, and 0 stops all clips
  - None of these fire while a text or number field has focus.
- Messages say what happened and what to do next, in plain language. The app never crashes on bad input or a failed write, and never loses the open project.
 
## How to work here
 
- **Plan before building anything non-trivial.** Write the plan, get Peet's OK, then build.
- Before saying something is done, run `cargo fmt`, then `cargo clippy --all-targets` with no new warnings, then `cargo test`.
- New behaviour needs tests where it can be tested without audio hardware: pattern maths, alignment, project round-trips, migrations, sample deduplication.
- Keep the engine, which has no egui dependency, separate from the UI so it can be tested on its own.
- When you change behaviour that a spec describes, update the spec in the same change.
- When you find a bug, report it with the steps to reproduce it before fixing it, unless it's trivial.
- Peet is technical (a former CTO). Be direct, give reasons, and push back when a request would make things worse.
 
