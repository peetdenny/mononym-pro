# Mononym backlog
 
Ideas gathered from the "future versions" sections of the three specs, roughly in priority order. Each one gets a plan before it's built.
 
## Check first: may be partly built
 
These were optional or "if cheap" in the specs. Check the code before treating them as new work.
 
- **Performance log:** a `take N.events.ron` file next to each recording, holding the project state at the start of the take plus every change made during it, each with its tick. (Recording spec, optional section.)
- **`.mononym` as a macOS document package,** so Finder shows each project as a single file. (Save and open spec.)
- **Drag a take out of the takes list** into Finder or another app.
 
## Next

- **Find a roll sample's root** the way chord tracks do.
- **Glass and Strings sounds** for chord tracks. Approved; waiting until Peet has heard Warm. See the chord pads spec.
- **Master reverb,** which would help the pads most: the output is mono and dry today.
- **Undo** for clip, scene and track edits, so a stray delete during a jam is one keypress away from fixed.
- **"Leave it playing"** as a scene choice, so a scene can change the drums without touching the bass. Wait until the kids ask for it.
- **Notes on the Launchpad:** play the current tuning, such as 19-EDO, on the pads. Also mute and solo from the pads. See the Launchpad spec.
 
- **Export for sharing:** convert a take to 16-bit WAV or MP3 so it's easy to send to family.
- **Pulsing pads:** gate a chord with a k-of-n pattern.
- **Shift a by-hand pattern** a step left or right, by scrolling its ring. See the by-hand clips spec.
- **Tap hits in live** into a by-hand clip.
- **Accents:** a second k-of-n layer per Rhythm track that raises the level of matching hits.
- **Render to piano roll:** copy a Euclidean pattern, or a full LCM cycle of several, into a piano roll as ordinary notes for hand editing.
- **Polyrhythm mode:** a step length per track (×2, ×3/2, or fit n steps into one bar), on the same master clock.
 
## Later
 
- **Offline rendering:** render a take from its performance log faster than real time, re-render it with different samples or tuning, and edit a take's changes after recording.
- **Stems:** one WAV per track per take.
- **Microtonal link:** let a Rhythm track's pitch come from the tuning system, such as a scale degree per track or per hit.
- **MIDI export** of the piano rolls.
- **Count-in** before recording starts.
- **"Reopen last project on launch"** setting.
- **Project thumbnails** in Open Recent, showing the rings.
- **Signed Mac releases:** sign with an Apple Developer ID ($99 a year) and notarise in the release workflow, so the app opens with a double-click. Worth it once someone outside the family downloads it.
- **Windows, after a test on a real PC:** decide on ASIO for a shorter delay, an installer and signing.
- **Linux downloads.**
- **CI on pull requests:** run `cargo fmt --check`, `cargo clippy` and `cargo test` on every PR, not only locally. The Windows build runs the tests; formatting and clippy are still local.
