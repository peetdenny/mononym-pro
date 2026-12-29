# Mononym: record what you hear spec

Dec 20, 2026 · @Peet Denny

## Summary and scope

A Record button captures Mononym’s final stereo output to a WAV file while you play, including every live change: mutes, solos, pattern edits, tempo. Each recording is a take, stored in the project folder and listed in the app.

**In scope**

- Arm, record and stop, with a short tail so the last notes ring out
- One stereo WAV per take, saved in the project’s `recordings/` folder
- A takes list: play back, rename, reveal in Finder, delete
- Click-free mute and solo, so live switching sounds clean
- An output level meter with a clipping warning

**Out of scope**

- Separate files per track (stems)
- Rendering faster than real time, and editing a performance after recording
- MP3 or other compressed formats
- Recording a microphone or any other input

## Recording flow and controls

**Top bar**

- A round **Record** button sits right after Play: a hollow red circle when off, solid red when armed or recording. Shortcut: **R** (not while a text or number field has focus).
- While recording, the button pulses slowly and an elapsed time shows beside it, e.g. “0:42”. While armed but not yet recording, it shows “Armed”.

**States**

| State | How you get there | What happens |
| --- | --- | --- |
| Off | Default | Nothing is captured |
| Armed | Press Record while stopped | Nothing captured yet; recording starts the moment you press Play |
| Recording | Press Play while armed, or press Record while playing | Output is written to the take, from the exact sample playback starts (or from the next audio block, if already playing) |
| Finishing | Press Stop, or press Record again | Playback stops (on Stop) or carries on (on Record), and capture continues for the tail, then the take closes |

- **Tail:** after stopping, keep capturing until the output has been below -60 dBFS for 250 ms, or 3 seconds have passed, whichever comes first. This lets sample decays ring out without leaving long silence.
- **Pressing Record while playing** starts capture immediately, mid-pattern. That’s useful for catching something good as it happens.
- **Reset while recording** keeps recording: it’s part of the performance.
- **Switching between the Rhythm and Rolls views, or saving the project,** must not interrupt recording.
- **Opening another project, New, or quitting while recording** first stops and closes the take cleanly, then follows the usual unsaved-changes prompt.

## Audio pipeline

Capture the final mix in the audio callback, hand it to a writer thread through a lock-free buffer, and write the WAV there. The audio thread never touches the disk, allocates memory or takes a lock.

1. **Capture point:** in the output callback, after the master mix is complete and just before it’s handed to the device. Whatever comes out of the speakers is exactly what gets recorded, with two exceptions: sample auditions (▶ in a sample menu) and the metronome are heard and metered but left out of the take, so picking a sound mid-performance doesn't end up in the recording.
2. **Hand-off:** push the interleaved stereo `f32` samples into a single-producer, single-consumer ring buffer (`rtrb` crate), created when recording starts. Size it for 2 seconds of audio (about 192,000 samples at 48 kHz stereo).
3. **Writer thread:** a dedicated thread drains the buffer every 20 ms or so and writes with the `hound` crate. It also measures the output level for the tail detection and the meter.
4. **Overflow:** if the buffer is ever full, the callback drops that block rather than waiting, and increments an atomic counter. A take with any dropped blocks is marked “may have gaps” in the takes list. This should never happen in normal use.
5. **Closing:** when capture ends, the writer drains what’s left, finalises the WAV header and renames the file from `.wav.part` to `.wav`. A crash mid-take leaves a `.part` file, which the app tries to recover on the next open (see Errors).

**WAV format**

| Setting | Value |
| --- | --- |
| Channels | 2 (stereo; if the engine is mono, write the same signal to both channels) |
| Sample rate | The output device’s rate, unchanged (usually 44.1 or 48 kHz) |
| Sample format | 32-bit float |
| Size | About 23 MB a minute at 48 kHz |

Use 32-bit float because nothing gets clipped or lost in the file, even if the mix peaks above full scale. Any audio app can open it, and converting to 16-bit or MP3 can happen later.

## Takes in the project

Takes live in the project folder, next to the settings and samples:

```
Robot Funk.mononym/
  project.ron
  samples/
  recordings/
    Robot Funk - take 1.wav
    Robot Funk - take 2.wav
```

- **Naming:** “\<project name> - take N.wav”, where N is one more than the highest existing take number. Numbers are never reused, even after a take is deleted.
- **Untitled projects:** recording is allowed. Takes go in a temporary folder in the app’s data folder, and are moved into `recordings/` when the project is first saved. If the person chooses “Don’t save”, ask a second time: “Also delete 2 recordings?” **Delete** moves them to the Trash; **Keep** moves them out of the shared Untitled folder into a dated folder beside it (and says where), so the next Untitled project doesn’t adopt them. The highest take number used is stored in a `.take-counter` file in the recordings folder, so numbers aren’t reused.
- **Not in project.ron:** takes are found by listing `recordings/`, so adding or deleting a take doesn’t count as an unsaved change. Store only display names in `project.ron` if a take has been renamed.

**Takes list**

A **Takes** button in the top bar, beside Record, shows a count (e.g. “Takes 3”) and opens a popover listing them, newest first:

| Column | Content |
| --- | --- |
| Name | “Take 3” or the name you gave it; double-click to rename (the file is renamed too) |
| Length | e.g. 2:14 |
| Recorded | Time and date |
| Actions | ▶ play / stop, Show in Finder, Delete (asks first, moves the file to the Trash) |

- Playing a take stops Mononym’s own playback, and pressing Play in Mononym stops the take. Take playback goes through the same output device.
- Dragging a take out of the list onto the desktop or into another app copies the file, if egui’s drag-out support allows it; otherwise Show in Finder covers it.

## Clean recordings

Live switching has to sound smooth, because a recording makes every click obvious.

**Click-free mute and solo**

- Muting, unmuting, soloing or deleting a track fades its output over 5 ms rather than cutting it, using a per-track gain that ramps sample by sample in the audio thread.
- A muted track’s playing voices fade out and stop. Unmuting doesn’t restart a sample mid-way; the track is heard again from its next hit.
- Changing a track’s sample while it’s playing lets the current voice finish, and the new sample plays from the next hit.
- Level changes ramp over 10 ms so dragging the level bar doesn’t produce zipper noise.
- Piano roll voices get the same treatment when a roll is muted or a note is deleted while sounding.

**Output level meter**

- A small stereo meter in the top bar, next to Record: two thin horizontal bars showing peak level with a 1.5 s peak hold. It’s visible all the time, not only while recording.
- Colour: light grey up to -6 dBFS, amber from -6 to 0 dBFS, red above 0 dBFS.
- If the output goes above 0 dBFS, a red “clip” dot stays lit until clicked. The WAV keeps the true value because it’s float, but the speakers will distort.
- Add a master volume `DragValue` (dB, default 0, range -24 to +6) beside the meter, so a hot mix can be turned down before recording.

## Errors

| Situation | What happens |
| --- | --- |
| Can’t create the WAV (disk full, no permission) when recording starts | Recording doesn’t start; message: “Couldn’t start recording: the disk is full.” Playback carries on. |
| Disk fills up mid-take | The writer stops and finalises what it has; message: “Recording stopped at 3:12: the disk is full. The take so far is saved.” |
| Crash mid-take leaves a `.wav.part` | On the next open, repair its header from the file length and rename it “take N (recovered).wav”. If it can’t be repaired, leave it and say so. |
| Output device changes or disconnects mid-take | Stop and close the take; message says why. |

## Acceptance criteria

- [ ] A 5-minute take at 48 kHz has no gaps or clicks, and the dropped-block counter stays at 0, while the Rhythm view animates and patterns are being edited.
- [ ] The take matches what was heard: muting a track at 0:30 is silent from 0:30 in the WAV, with no click.
- [ ] Armed, then Play: the first sample of the WAV is the first sample of playback (check with a single hit on step 0).
- [ ] Stop: the take ends once the last sample decays below -60 dBFS, and never more than 3 s after Stop.
- [ ] Takes appear in `recordings/` with increasing numbers, and play, rename, reveal and delete from the takes list.
- [ ] Recording in an Untitled project, then saving, moves the takes into the new project folder.
- [ ] Force-quitting mid-take recovers the take on the next open.
- [ ] Pressing R while typing in a number field doesn’t start recording.
- [ ] The master volume is saved with the project.

## Optional: performance log

Only if it’s cheap; skip it if it complicates the work. Alongside each take, write “take N.events.ron”: the project state at the start of the take, plus every change made during it, each with its global tick (“tick 3072: track Rim muted = true”). Nothing reads it yet. It means today’s performances could later be rendered again or edited once offline rendering exists.

## Future versions

- Stems: one file per track per take
- Offline rendering from the performance log, and editing a take’s changes after the fact
- Export to 16-bit WAV or MP3 for sharing
- Count-in before recording starts
