# Mononym: roll clips (clip grid step 3)

Status: approved by Peet on 2026-12-21 (shared solo: yes; migrated rolls play in every scene: yes; one grid: yes) and built. Where this spec and the app differ, the app is right and this spec should be updated.

## Goal

Piano rolls join the Perform grid. A roll gets 8 clips like a Rhythm track, scenes can pick a roll clip, and launching a scene switches rolls and Rhythm tracks on the same bar. So one scene can be "kick 1.1, hats 2.3, bass line 9.2, melody 10.1".

## The model (same as Rhythm)

- **A roll (lane) owns its sound and its mix:** name, colour, voice (waveform, or sample with root note), the editor's note length, and new for rolls: **level, mute and solo**.
- **A roll clip is the notes:** Steps (1–64), up to 2048 notes (a note in every cell of a 64-step roll 32 rows tall), and an optional name. Clicking to add a note to a full clip leaves it unchanged and says so in the status bar. A roll has 8 clip slots and plays at most one.
- **One copy of each clip.** Scenes point at clips, so editing roll clip 9.2 changes it in every scene that uses it, just as for Rhythm.

## The roll bus (new)

Today rolls go straight to the master at a fixed gain of 0.5, with no level, mute or solo. Each roll gets the same bus a Rhythm track has: a level slider (ramped over 10 ms) and M and S buttons (ramped over 5 ms). They go in each roll's header in the Rolls view and in the Perform view column headers.

**Solo becomes one shared group across rolls and Rhythm tracks.** Soloing the bass line silences everything else that isn't soloed, drums included. Today solo only covers Rhythm tracks. A shared group is what you'd expect from a mixer, and it's the only version that's useful when a roll is in the mix.

## Timing

- **A roll clip launches on the next bar** (384 ticks, which is 16 roll steps) and starts at its step 0, the same rule as Rhythm clips.
- **Stopping a roll** lands on the next bar too. Held notes get their normal release (the 50 ms sampler release, or the synth's release), so nothing clicks. A note still sounding when a new clip launches is released the same way.
- **A roll clip loops on its own length,** so a 12-step clip against a 16-step bar drifts in polymeter, just like rolls do today. It only realigns when it's relaunched or the clock is reset.
- **Editing the playing clip** follows today's rule. Note edits are heard from the next time those steps come round. A note that's already sounding keeps the end it had at onset. Changing Steps carries on from the same step, or restarts at step 0 if that step no longer exists (the Rhythm rule).
- **Editing a clip that isn't playing** changes nothing you hear.
- **Reset** restarts every roll's playing clip at step 0, together with the clock and the Rhythm tracks (as today).
- **Play from stopped** starts each roll's last launched clip at step 0. A new roll starts with clip 1.

## Perform view

- **Roll columns come after the Rhythm columns,** with a thin gap between the two groups. A cell shows a tiny note thumbnail (the notes as short bars, in the roll's colour), the clip label (its name, or "16 steps" if it has none) and its address. Rolls are numbered after the Rhythm tracks, so with 8 Rhythm tracks the first roll is 9 and its clips are 9.1 to 9.8.
- **Everything else behaves like a Rhythm column:** click a cell to launch that clip on its own, right-click for Play clip ▸ / New clip / Remove from scene / Rename clip / Edit clip (Edit opens the Rolls view on that clip), ■ under the column to stop it, and the hover outline when you point at a scene.
- **Width:** 8 Rhythm tracks plus 8 rolls is 16 columns. At 1280 × 760 that's about 62 px each, which fits the icon and address but not a name, so names show on hover only at that size. Fewer tracks get wider columns, as now. I'll check that nothing clips with 16 columns.

## Rolls view

Each roll header gets the same clip strip a Rhythm track has under its name: 8 small squares (click to select and edit, double-click to launch), then ▶ and ■, and right-click for Rename and Delete clip. The roll's Steps control and the editor show the selected clip. If the selected slot is empty, the editor shows "+ New" instead of the grid. Deleting a clip that scenes use asks first, naming them (the Rhythm rule). Clearer roll headers have been on the wish list since PR 2, and the strip makes each roll's Steps sit clearly with its own clip.

## Scenes

- A roll stores its own choice for each scene (a clip, or stop), like a Rhythm track.
- **Save what's playing** includes rolls.
- **Launching a scene** sends one engine command covering Rhythm tracks and rolls, so they all switch on the same bar.
- **A new roll:** scene 1 plays its clip 1 and every other scene stops it (the Rhythm rule).

## Engine

- A preallocated roll clip bank, `[[Option<TrackNotes>; 8]; MAX_TRACKS]`, which is about 25 KB, allocated once at start-up. Roll commands mirror the Rhythm ones: `SetRollClip`, `LaunchRollClip`, `StopRoll`. `LaunchScene` gains a second picks array for rolls, and `StopAllClips` covers rolls.
- The sequencer keeps a playing slot and a queued launch or stop for each roll, applied at `bar_tick == 0`, in the same place as Rhythm launches.
- The roll bus reuses the Rhythm `Ramp` gate and level, so nothing new runs on the audio thread. No allocations, locks or logging.
- The engine publishes each roll's playing slot, queued launch and step, the same way `RhythmShared` does, and the UI lights cells from that.

## File format (v6)

- `Roll` gains `clips: [Option<RollClip>; 8]` (`RollClip` holds name, steps and notes), `playing`, `scene_clips`, `level`, `muted` and `soloed`.
- **Migration from v5:** each roll's notes and steps become its clip 1, and it gets level 1.0 with mute and solo off. For scenes, **every scene plays clip 1**, so old projects sound the same as before: today rolls play whatever scene you launch. This differs from a new roll, which is only in scene 1.

## Tests (no audio hardware)

- Roll launch lands on the bar for each roll length. A scene switches rolls and Rhythm on the same tick. Stop releases held notes. An edit to a clip that isn't playing is silent. Reset restarts rolls.
- Solo across groups: a soloed roll silences Rhythm tracks and the other way round.
- Migration v5 to v6, round-trips, and validation (clip count, note and step limits, scene choices that point at empty slots).
- The allocation-guard test also covers the new roll commands.

## Out of scope

The Launchpad (next step), a different voice for each clip, Euclidean controls on rolls, "Leave it playing", and undo.

## Built differently from the draft

- Rolls can't be added or deleted in the app yet (a project has a fixed set, two by default), so there's no roll deletion path.
- The Rolls view header is two rows: name, clip strip, Level, M, S; then Voice, sample, Steps, New note length.
- An empty selected roll slot shows "Clip n is empty. + New clip" in place of the grid; Steps shows a dash.
- Grid columns narrow to 48 px. Below about 90 px a cell shows its picture and address only; hovering shows the label.
- A roll clip's picture is a tiny piano roll (time across, pitch up); an empty clip shows an empty box.
