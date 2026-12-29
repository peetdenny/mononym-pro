# Mononym: Rhythm clips and quantised launch spec

Approved by Peet on 21 December 2026, and updated to describe what was built. This is step 1 of the clip grid plan: clips for Rhythm tracks, launched on the bar. Scenes and the Perform grid come in step 2, roll clips in step 3.

## Change to the plan: foundations

Writing this spec showed that neither foundation is needed yet:

- **Lane ids.** Clips are stored inside their lane in `project.ron`, and the engine already gives each track a slot it keeps for life. So nothing needs to refer to a lane from outside it yet. Ids are moved to the performance log, which really does need them.
- **Roll buses.** A stopped roll clip ends with the note release that's already there (50 ms for samples, 180 ms for the synth), so it doesn't hard-cut, which was wrong in the first plan. Rolls still need a level and mute once lanes own their mixer settings, but that belongs with roll clips (step 3), not before Rhythm clips.

So this step goes straight to Rhythm clips.

## Model

- A **Rhythm lane** is today's Rhythm track minus its pattern. It owns name, colour, sample, level, pitch, mute and solo.
- A **clip** is a pattern: steps, hits, rotate and offset, or hits placed by hand (see the by-hand clips spec). Each lane has **8 clip slots**, numbered 1 to 8. In the Perform grid they are the cells down the lane's column (scenes pick from them; see the scenes pick any clip spec). That's 8 because a Launchpad Mini is 8 × 8, and 8 rows fit at 1280 × 760.
- Each lane plays at most one clip. A lane with no clip playing is silent but keeps its place in the mix (mute, solo and level still work).

## Launching

- **Launching a clip** queues it. It starts on the **next bar**: 4 beats, 384 ticks, counted from Play or Reset. On that bar the lane starts the clip at its step 0, then waits `offset` steps as usual. So `step = (globalStep − launchStep − offset) mod n`.
- **Launching again before the bar** replaces the queued clip. Launching the playing clip restarts it from step 0 on the next bar.
- **Stop lane** (■ on the lane) queues silence for the next bar. Hits already sounding ring out. Nothing is cut.
- **Stop all clips** queues silence on every lane for the next bar. Transport keeps running, so a scene can come back in on the beat.
- **While stopped**, a launch just chooses the clip, and Play starts every chosen clip together from tick 0.
- **Reset** applies every queued launch on the Reset boundary, then restarts every playing clip at step 0, as today.
- **Mute, solo, level, sample and pitch** stay instant, whatever is queued.

### Change to a must-not-break rule

CLAUDE.md says a track added while playing "joins in step with the master clock, as if it had been there from the start". That becomes: **a clip launched while playing starts at its step 0 on the next bar**. A new lane is empty until a clip is launched on it. I'll update CLAUDE.md and the Euclidean tracks spec in the same change.

### Step length and the bar

Every step length divides 384, so a bar is always a Rhythm step, as long as the step length never changes mid-bar. So a **step-length change now lands on the next bar** instead of the next step (Peet's decision, 21 December 2026). Before this, switching from 16ths to 16th triplets on an odd step moved the Rhythm grid 8 ticks off the bar, and off the piano rolls, for good.

## Editing clips

- Selecting a slot shows that clip in the existing ring and track table controls.
- **Editing the playing clip** follows today's live-edit rules: Steps on the next step, Hits, Rotate and Offset at the lane's next step 0. A step clicked in a by-hand clip is heard the next time it comes round.
- **Editing any other clip** makes no sound until it's launched.
- **Empty slot:** clicking it selects it, and the step strip offers a copy of the lane's playing clip (a new 3 of 8 if none is playing) or a blank by-hand clip. Neither is launched.
- **Rename** (right-click a clip): gives it a name for the Perform grid (see the scenes and Perform view spec). A copied clip takes the name it copies with " 2" added.
- **Delete clip** (right-click a clip): if it's playing, the lane stops on the next bar. The editor shows the empty slot, with dashes in place of the numbers, until another clip is picked.
- **Rings:** each ring draws what its lane is playing. The selected clip, when it differs from that (an edit still to land, or another clip), shows as faint dots just outside the ring. A silent lane draws its selected clip dimmed. Scrolling a ring rotates the selected clip.
- **Lanes and alignment readout:** they show the playing clips and their edits. Silent lanes are left out. A launch queued for the next bar isn't drawn ahead of time yet.

## UI in this step

The name column of each Rhythm track row has a strip of 8 slots under the name, in the lane's colour, then ▶ and ■:

- Bright: playing. Dim: holds a clip. Outline: empty (hover shows +). White outline: selected.
- The playing clip has a thin bar along its bottom, showing how far it is through its cycle.
- Queued: blinks on the beat until the bar. A lane stopping on the next bar blinks its playing clip.
- Click: select it for editing. Double-click, or ▶ (plays the selected clip): launch it. Click-to-launch is avoided so that selecting never changes what's heard, the same choice we made for the sample browser.
- ■ stops the lane on the next bar.
- **+ Add track** makes a lane with clip 1 (3 of 8) and launches it, so it starts on the next bar.

**Stop all clips** sits next to Reset under the rings. The table is 10 px wider than before, and the step, sample and name columns were narrowed a little to fit the strip at 1280 × 760 with the sample browser open.

## Engine

- The engine holds every clip in a preallocated bank: `[[Option<Clip>; 8]; MAX_RHYTHM]`, with `Clip { steps, pulses, rotation, offset }`. `RhythmTrackParams` splits into lane parameters and a clip.
- `Rhythm::set_clip`, `launch`, `stop_lane` and `stop_all` handle them. Queued launches are applied by `Rhythm::restart` too, so Play, Stop and Reset all pick them up.
- New heap-free commands: `SetClip { lane, slot, clip: Option<Clip> }`, `LaunchClip { lane, slot }`, `StopLane { lane }`, `StopAllClips`. Step 2 adds `LaunchScene { scene }`. The lane parameters still travel as today's `RhythmUpdate`, without the pattern fields.
- The bar countdown runs in the audio thread from the master tick, so launch timing never depends on the UI.
- `RhythmShared` also publishes each lane's playing slot, its queued slot and the ticks to the next bar. The slot buttons, and later the Launchpad's LEDs, draw only from that.

## Launchpad Mini, later

The orientation we chose matches it exactly: 8 columns are lanes, 8 rows are scenes, and the round buttons down the side launch scenes. To keep the door open now:

- Mouse, keyboard and MIDI all go through one app-level action type (`LaunchClip`, `LaunchScene`, `StopLane`, `StopAll`). Nothing launches from inside a widget handler.
- LED feedback reads the same published engine state as the screen.
- MIDI input would use the `midir` crate on its own thread, sending actions to the UI loop and waking it. Launches are quantised to the bar, so a frame of latency only matters within 16 ms of the bar. If that turns out to be audible, the MIDI thread can get its own lock-free queue straight to the engine.

## File format (v3)

```
rhythm_tracks: [(
    name: "Kick", colour: 0, sample: Some("Kick"), level: 0.8, pitch: 0.0,
    muted: false, soloed: false,
    clips: [Some((steps: 8, hits: 3, rotation: 0, offset: 0)), None, None, None, None, None, None, None],
    playing: Some(0),
)]
```

- **Migration from v2:** each track's pattern becomes clip 1, playing. A v2 project opens and sounds exactly as before.
- A track missing `clips` gets clip 1 (3 of 8), playing. Fewer than 8 slots are padded with empty ones, and `playing` pointing at an empty slot reads as `None`.
- The old `steps`, `hits`, `rotation` and `offset` fields are read for the migration but not written.

## Tests (no audio hardware)

- A launch lands on the next bar and not before, from any step length and any tick in the bar.
- Clips launched on several lanes in the same bar start on the same tick.
- Relaunching before the bar replaces the queued clip. Relaunching the playing clip restarts it on the bar.
- Stop lane and Stop all go silent on the bar, and hits already sounding aren't killed.
- Editing an idle clip changes nothing that's heard. Editing the playing clip follows the existing live-edit tests.
- Reset applies queued launches. Launches while stopped start together from tick 0.
- Mute, solo and level apply at once while a launch is queued.
- No allocations in the callback with launches (extends the existing allocation guard).
- v2 → v3 migration round-trips, and the existing Euclid contract tests still pass.

## Out of scope

Scenes and the Perform view (step 2), roll clips and roll buses (step 3), lane ids and the performance log, keyboard launch shortcuts (they need your OK under the shortcut rules), launch modes, follow actions, and launch quantise settings other than one bar.
