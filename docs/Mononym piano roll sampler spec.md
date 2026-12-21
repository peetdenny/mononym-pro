# Mononym: piano roll sampler and sample audition spec

Written after the feature was built, to describe what it does.

## Sampled rolls

A roll can play a sample instead of a synth waveform.

- **Voice menu:** the six waveforms, then a separator and **Sample**. Choosing Sample shows a sample menu (the same one the Rhythm tracks use; see the sample browser spec) and a **Root** note beside it. Switching back to a waveform keeps the roll's sample and root, and switching to Sample again keeps its waveform.
- **Root:** the pitch the sample was recorded at, as a note name from C1 to C8, default C4. Drag it, or type a name (`C4`, `F#3`, `Bb2`, `C♯4`) or a MIDI number. Degree 0 of every built-in tuning is C4, so a C4 sample plays at its own speed on degree 0.
- **Pitch:** each note plays the sample at rate 2^((note pitch − root) / 1200), with both pitches in cents. Any tuning works, because a pitch is just cents. The rate is capped at four octaves either way. Big shifts sound chipmunky or muddy; mapping several samples across the range is a later feature.
- **Note length:** a note plays the sample until the note ends or the sample runs out, whichever comes first, then fades out over 50 ms so it never clicks off. A short drum hit on a long note just plays once.
- **Chords:** one voice per degree, like the synth. Retriggering a degree that is still sounding fades the old voice and starts a new one.
- **Level:** roll sample voices play at half gain, for headroom when several sound at once. Rolls have no level, mute or solo yet.
- **No sample chosen, or the sample is missing:** the roll is silent (not a sine), and a missing sample shows "(missing)" in the menu and counts in the missing-samples banner, like a Rhythm track's.
- **Stop, tuning change and Reset** fade every sounding roll sample, like the synth's release.
- **Voice changes while a note sounds:** the note finishes on the voice it started on.
- **Dropping a sample on a roll** from the browser turns it into a sampled roll.
- **Saving:** the roll's sample is copied into the project like a Rhythm track's (see the save and open spec).

## Audition

- **In the sample browser:** clicking a file plays it from the start, replacing whatever was auditioning. The file playing shows ♪, and ■ at the top of the browser stops it.
- **In a track's sample menu:** each sample already in the project has a ▶ that plays it without closing the menu (■ stops it). Clicking the name chooses it.
- Auditions play at their own pitch, at a Rhythm track's default level (0.8), through the master volume. Only one plays at a time: a new one fades out the last over 5 ms.
- Closing every sample menu and the browser stops the audition the same way.
- An audition plays over the music without stopping or changing it.
- Auditions are heard and metered but **not recorded** (Peet's choice; see the recording spec).

## Engine

- The sampler has one pool of 64 voices shared by Rhythm hits, roll notes and auditions. When it is full, a new note takes the oldest voice that is already fading, or else the oldest voice. Each voice knows what started it: Rhythm voices are scaled by their track's bus, roll voices are released by track and degree, and audition voices are summed separately so the recorder can leave them out.
- When every voice is busy, a new sound takes a free voice, else the oldest voice that is already fading, else the oldest.
- `Command::SetTrackVoice` carries a `TrackVoice`: `Synth(Waveform)` or `Sample { id, root }`. `Command::Preview` and `Command::StopPreview` drive auditions. None of them allocate in the callback; replaced sample data goes back to the UI thread to be dropped.
