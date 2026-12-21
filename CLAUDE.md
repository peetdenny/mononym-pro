# Mononym
 
Mononym is a desktop sequencer written in Rust with egui, for exploring two things:
 
- **Euclidean rhythms:** up to 8 tracks, each a k-of-n pattern that triggers a sample, running together in polymeter so you can hear how the patterns interact.
- **Microtonality:** piano rolls in tunings such as 19-EDO.
 
The users are Peet and his son (8). It's an instrument for playing around, not a commercial product. Clarity and fun come before feature count. Pieces are *performed* live by changing settings while the music plays, so anything that sounds wrong while playing is a bug.
 
## Where things are
 
- `docs/`: feature specs for Euclidean rhythm tracks, save and open, and recording. They were written before or while the features were built by another agent, so **the code may differ from them**. When they disagree, check with Peet before changing behaviour. Then update the spec so it describes what was actually built.
- `docs/backlog.md`: future ideas, roughly in priority order.
 
## Rules that must not break
 
### Audio thread
- The audio callback never touches the disk, allocates memory, takes a lock, logs or blocks. It communicates through lock-free structures only (atomics, `rtrb` ring buffers).
- Playback runs from the audio clock, not the UI. Hiding a view, switching tabs, opening a dialog or the UI stalling must never change what is heard.
- Mute, solo, deleting a track and changing level ramp the gain over a few milliseconds (around 5 ms for mute and solo, 10 ms for level). Never hard-cut a signal.
 
### Timing
- There is one master clock at **PPQ = 96** ticks per quarter note.
- Piano rolls step in 16ths (24 ticks).
- Rhythm tracks share one step length: 8th = 48 ticks, 16th = 24, 32nd = 12, 16th triplet = 16. This applies to Rhythm tracks only.
- Rhythm tracks are in **polymeter**: each moves forward one step per Rhythm step, and patterns realign every LCM of their step counts.
- `step = (globalStep - offset) mod n`. The track is silent while `globalStep < offset`. Rotation is applied as `pattern[i] = base[(i + r) mod n]`.
- Changes to steps, hits, rotation or offset take effect at **that track's next step 0**. Sample, level, pitch, mute and solo take effect immediately.
 
### Euclidean patterns
- `euclid(k, n, r) -> Vec<bool>` is a pure function: canonical Bjorklund, matching Toussaint (2005). Its tests are the contract and must keep passing. For example, E(5,7) = `x.xx.xx`, E(7,12) = `x.xx.x.xx.x.`, E(3,8) = `x..x..x.`, and E(3,8) with r=1 = `..x..x.x`.
- The piano rolls have no Euclidean controls. Don't add any back without asking.
 
### Projects and files
- A project is a `.mononym` folder containing `project.ron`, `samples/` and `recordings/`. Paths inside it are always relative.
- `project.ron` carries a `version`. Change the format only by bumping the version and adding a migration. Missing fields get defaults, and unknown fields are ignored.
- Every write is atomic: write to a temp file, flush, then rename.
- Used samples are copied into `samples/`, with duplicates removed by content hash.
- Recordings are 32-bit float stereo WAV at the device rate, written by a separate thread, as `.wav.part` until finished.
 
## Design
 
- One dark theme. The colours, fonts, layout and egui structure are specified in the Euclidean tracks spec, under "Rhythm view design (v2)". Follow it, and ask before introducing new colours or fonts.
- Track colours in order: `#5AA9E6`, `#5CC99A`, `#F2B84B`, `#E879A6`, `#A78BFA`, `#4FD1C5`, `#F2836B`, `#B5D86A`.
- Labels are plain words in sentence case ("Steps", "Hits", "Rotate", "Offset"), not abbreviations.
- Numbers use tabular figures, so they don't shift as they change.
- Nothing may clip or wrap at a 1280 × 760 window size.
- Keyboard shortcuts:
  - Space: play/stop
  - R: record
  - Cmd+N, Cmd+O, Cmd+S and Cmd+Shift+S: new, open, save and save as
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
 
